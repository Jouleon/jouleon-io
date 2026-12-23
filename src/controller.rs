//! Controller as a script (since format version 14): the `controller` object of an own-circuit
//! study closes the control loop of a transient run.
//!
//! The control law is a [Rhai](https://rhai.rs) script. This module compiles it, connects its
//! names to the signals and gates of the schematic and calls it at every sampling instant of
//! `jouleon_core::circuit::Circuit::switching_transient_controlled`, which defines sampling,
//! delay and PWM ([`jouleon_core::circuit::control`]). The script is the user's code, not
//! physics: nothing here computes a circuit quantity.
//!
//! # The script
//!
//! ```rhai
//! fn init(p) {                 // optional: the state at the start (default: an empty map)
//!     #{ integral: 0.0 }
//! }
//! fn control(m, p) {           // once per sample
//!     let e = p.v_ref - m.v_out;
//!     this.integral = clamp(this.integral + p.ki * p.t_s * e, 0.0, 0.9);
//!     #{ duty: clamp(this.integral + p.kp * e, 0.0, 0.9), error: e }
//! }
//! ```
//!
//! - `m`: the measured values, one entry per [`ControllerInput`] (V or A), and `m.t` (s).
//! - `p`: the [`ControllerParameter`]s, and `p.t_s`, the sampling period (s).
//! - `this`: the state, any map, kept from sample to sample.
//! - Result: a map with one number per [`ControllerOutput`] (duty cycle, limited to 0 … 1), or
//!   the bare number if there is one output. Every other number in the map is recorded as a
//!   signal of the controller, to be plotted.
//! - `clamp(x, lo, hi)` is added to Rhai's own functions (`abs`, `min`, `max`, `sqrt`, `sin`, …).
//!
//! # A script from somebody else
//!
//! A project file can come from anywhere, so its script is not trusted. It reads and writes
//! nothing outside its arguments: no files, no network, no clock, no waiting, no other modules.
//! It gets only the functions for numbers, logic, text, arrays and maps ([`engine`]), and no
//! function values. One call is limited in operations ([`MAX_OPERATIONS`]), in the size of every
//! value and in nesting, which bounds its time (order of a second at worst, a normal one takes
//! microseconds), memory (order of 100 MB at worst) and stack; what `this` keeps is limited to [`MAX_STATE`] values. Between
//! two calls the observer of the run can stop it.

use std::cell::RefCell;

use jouleon_core::circuit::{
    Circuit, Control, ControlTrace, NodeId, Progress, SwitchingOptions, SwitchingResult,
};
use jouleon_core::circuit::{ControlLoop, ControlSample, ControlSignal, Controller, DutyOutput};
use rhai::packages::{
    ArithmeticPackage, BasicArrayPackage, BasicIteratorPackage, BasicMapPackage, BasicMathPackage,
    BasicStringPackage, LogicPackage, Package,
};
use rhai::{
    Array, CallFnOptions, Dynamic, Engine, EvalAltResult, ImmutableString, Map, Position, Scope,
    AST, INT,
};
use serde::{Deserialize, Serialize};

use crate::circuit::CircuitRunError;
use crate::schematic::{Schematic, SchematicNetlist, Symbol, SymbolData};

/// Largest number of Rhai operations of one call of `init` or `control` (count).
pub const MAX_OPERATIONS: u64 = 100_000;

/// Largest length of a script in bytes.
pub const MAX_SCRIPT_BYTES: usize = 65_536;

/// Largest number of values in the state `this` after a call (count, nested ones included; 64
/// bytes of text count as one).
pub const MAX_STATE: usize = 4_000;

/// Deepest nesting of arrays and maps in the state (levels).
const MAX_STATE_DEPTH: usize = 16;

/// Largest number of inputs, of outputs and of parameters (count, each).
pub const MAX_CONTROLLER_ENTRIES: usize = 32;

/// Largest number of extra signals a script may record (count).
const MAX_SIGNALS: usize = 32;

/// Name of the function that the simulation calls once per sample.
const CONTROL: &str = "control";

/// Name of the optional function that gives the state at the start.
const INIT: &str = "init";

/// A measured signal of the controller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControllerInput {
    /// Name in the script (`m.<name>`).
    pub name: String,
    /// The signal: `v(out)` (node against ground), `v(a, b)` (between two nodes) in V, or
    /// `i(L1)` (element current from its first to its second pin) in A. A node is named by a net
    /// label or a probe on it; `0` and `gnd` are ground.
    pub signal: String,
}

/// A duty cycle that the controller sets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControllerOutput {
    /// Name in the map that the script returns.
    pub name: String,
    /// Names of the switch, MOSFET or IGBT symbols that follow this duty cycle: one switch or
    /// the whole phase leg (a complementary gate is on for the rest of the period).
    pub gates: Vec<String>,
    /// Duty cycle (1, 0 to 1) until the first result of the controller acts; `None` takes the
    /// duty cycle drawn at the symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<f64>,
}

/// A number that the script reads as `p.<name>`, so that it can be tuned without editing code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControllerParameter {
    /// Name in the script.
    pub name: String,
    /// Value (finite; the unit is the script's business, SI is recommended).
    pub value: f64,
}

fn yes() -> bool {
    true
}

/// The controller of an own-circuit study (`analysis.controller`, since format version 14). It
/// acts in the transient analysis only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CircuitController {
    /// `false`: the circuit runs with the duty cycles drawn at the symbols (open loop).
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Sampling period in s (finite, > 0); `None`: the PWM period of the first gate of the first
    /// output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_sample: Option<f64>,
    /// Time of the first sample in s (0 ≤ t_offset < t_sample).
    #[serde(default)]
    pub t_offset: f64,
    /// Time from a sample until its duty cycle can act, in s (≥ 0); it acts from the next start
    /// of a PWM period on. `None`: one sampling period, as in a microcontroller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_delay: Option<f64>,
    /// Measured signals.
    pub inputs: Vec<ControllerInput>,
    /// Duty cycles.
    pub outputs: Vec<ControllerOutput>,
    /// Parameters of the script.
    #[serde(default)]
    pub parameters: Vec<ControllerParameter>,
    /// The Rhai script (module docs). In the file it is an array of its lines, so that a Git
    /// diff shows the changed lines; one text is read as well.
    #[serde(with = "lines")]
    pub script: String,
}

/// A text as an array of its lines.
mod lines {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(text: &str, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(text.split('\n'))
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Text {
        One(String),
        Lines(Vec<String>),
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        Ok(match Text::deserialize(d)? {
            Text::One(s) => s,
            Text::Lines(l) => l.join("\n"),
        })
    }
}

/// What is wrong with a controller, for display at the script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerError {
    /// Message.
    pub message: String,
    /// Line in the script (from 1); `None` when the fault is not at a place in the script.
    pub line: Option<usize>,
    /// Column in that line (from 1).
    pub column: Option<usize>,
}

impl ControllerError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            line: None,
            column: None,
        }
    }

    fn at(message: impl Into<String>, p: Position) -> Self {
        Self {
            message: message.into(),
            line: p.line(),
            column: p.position(),
        }
    }
}

impl std::fmt::Display for ControllerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(l) => write!(f, "controller, line {l}: {}", self.message),
            None => write!(f, "controller: {}", self.message),
        }
    }
}

impl std::error::Error for ControllerError {}

/// A series of the controller, one value per sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControllerSeries {
    /// Name in the script.
    pub name: String,
    /// SI unit: `V` or `A` of an input, `1` of a duty cycle, empty for a recorded signal of the
    /// script.
    pub unit: String,
    /// Values at [`ControllerTrace::times`].
    pub values: Vec<f64>,
}

/// What the controller measured and set in a run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ControllerTrace {
    /// Sampling instants in s.
    pub times: Vec<f64>,
    /// Measured signals.
    pub inputs: Vec<ControllerSeries>,
    /// Duty cycles computed from each sample (they act after the delay).
    pub outputs: Vec<ControllerSeries>,
    /// Further numbers that the script returned.
    pub signals: Vec<ControllerSeries>,
}

/// The ready-made controllers of [`new_controller`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerTemplate {
    /// PI controller of the output voltage.
    Pi,
    /// PID controller of the output voltage with a filtered derivative.
    Pid,
}

const PI_SCRIPT: &str = include_str!("controller/pi.rhai");
const PID_SCRIPT: &str = include_str!("controller/pid.rhai");

impl ControllerTemplate {
    /// All templates.
    pub const ALL: [ControllerTemplate; 2] = [ControllerTemplate::Pi, ControllerTemplate::Pid];

    /// Key of the template: `pi` or `pid`.
    pub fn key(self) -> &'static str {
        match self {
            ControllerTemplate::Pi => "pi",
            ControllerTemplate::Pid => "pid",
        }
    }

    /// The template with this key.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == key)
    }

    /// The script.
    pub fn script(self) -> &'static str {
        match self {
            ControllerTemplate::Pi => PI_SCRIPT,
            ControllerTemplate::Pid => PID_SCRIPT,
        }
    }

    /// The parameters of the script with starting values. They are examples: the gains have to be
    /// tuned to the circuit.
    pub fn parameters(self) -> Vec<ControllerParameter> {
        // A buck of 48 V to 12 V at 200 kHz with 4.7 µH and 200 µF: a PI controller has to stay
        // slow because of the resonance of the filter, the derivative part damps it.
        let values: &[(&str, f64)] = match self {
            ControllerTemplate::Pi => {
                &[("v_ref", 12.0), ("kp", 0.002), ("ki", 40.0), ("d_max", 0.9)]
            }
            ControllerTemplate::Pid => &[
                ("v_ref", 12.0),
                ("kp", 0.02),
                ("ki", 200.0),
                ("kd", 1e-6),
                ("t_f", 2e-6),
                ("d_max", 0.9),
            ],
        };
        values
            .iter()
            .map(|&(name, value)| ControllerParameter {
                name: name.into(),
                value,
            })
            .collect()
    }
}

/// Whether the controller can set the gate of this symbol: a switch, IGBT or MOSFET that is not
/// an ideal synchronous rectifier and has no sine modulation.
fn free_gate(s: &Symbol) -> Option<&jouleon_core::circuit::Pwm> {
    match &s.data {
        SymbolData::Switch { gate, .. }
        | SymbolData::Igbt { gate, .. }
        | SymbolData::Mosfet {
            gate,
            synchronous_rectifier: false,
            ..
        } => Some(gate).filter(|g| g.sine.is_none() && !s.name.is_empty()),
        _ => None,
    }
}

/// Names of the symbols whose gate a controller can set, in symbol order.
pub fn controller_gates(schematic: &Schematic) -> Vec<String> {
    schematic
        .symbols
        .iter()
        .filter(|s| free_gate(s).is_some())
        .map(|s| s.name.clone())
        .collect()
}

/// The signals that can be named in [`ControllerInput::signal`] without knowing the netlist: the
/// voltages of labelled and probed nets, then the element currents. Empty names are left out, and
/// nets with a comma, which separates the two nets of a differential voltage.
pub fn controller_signals(schematic: &Schematic) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    for s in &schematic.symbols {
        match &s.data {
            SymbolData::NetLabel { net }
                if !is_ground(net) && !net.trim().is_empty() && !net.contains(',') =>
            {
                add(format!("v({net})"));
            }
            SymbolData::Probe if !s.name.is_empty() && !s.name.contains(',') => {
                add(format!("v({})", s.name))
            }
            _ => {}
        }
    }
    for s in &schematic.symbols {
        let single = !matches!(s.data, SymbolData::OpAmp { .. });
        if s.kind().is_element() && single && !s.name.is_empty() {
            add(format!("i({})", s.name));
        }
    }
    out
}

fn is_ground(name: &str) -> bool {
    let n = name.trim();
    n == "0" || n.eq_ignore_ascii_case("gnd")
}

/// A controller for `schematic` from a template, connected as well as the drawing tells: the
/// measured voltage is a probe or net called like an output (`out`, `v_out`, …), else the first
/// one, the current that of the first inductor, and the duty cycle drives every gate with the
/// PWM frequency and phase of the first one. What does not fit is for the user to change.
pub fn new_controller(schematic: &Schematic, template: ControllerTemplate) -> CircuitController {
    let signals = controller_signals(schematic);
    let is_out = |s: &&String| {
        let n = s[2..s.len() - 1].to_ascii_lowercase().replace('_', "");
        s.starts_with("v(") && matches!(n.as_str(), "out" | "vout" | "uout" | "vo" | "ua")
    };
    let voltage = signals
        .iter()
        .find(is_out)
        .or_else(|| signals.iter().find(|s| s.starts_with("v(")));
    let inductor = schematic
        .symbols
        .iter()
        .find(|s| matches!(s.data, SymbolData::Inductor { .. }) && !s.name.is_empty());
    let mut inputs = vec![ControllerInput {
        name: "v_out".into(),
        signal: voltage.cloned().unwrap_or_else(|| "v(out)".into()),
    }];
    if let Some(l) = inductor {
        inputs.push(ControllerInput {
            name: "i_l".into(),
            signal: format!("i({})", l.name),
        });
    }
    let first = schematic.symbols.iter().find_map(free_gate);
    let gates = schematic
        .symbols
        .iter()
        .filter(|s| {
            free_gate(s)
                .zip(first)
                .is_some_and(|(g, f)| g.f_sw == f.f_sw && g.phase == f.phase)
        })
        .map(|s| s.name.clone())
        .collect();
    CircuitController {
        enabled: true,
        t_sample: None,
        t_offset: 0.0,
        t_delay: None,
        inputs,
        outputs: vec![ControllerOutput {
            name: "duty".into(),
            gates,
            initial: Some(0.0),
        }],
        parameters: template.parameters(),
        script: template.script().into(),
    }
}

fn check_name(what: &str, name: &str, reserved: &[&str]) -> Result<(), ControllerError> {
    let mut c = name.chars();
    let ok = c
        .next()
        .is_some_and(|a| a.is_ascii_alphabetic() || a == '_')
        && c.all(|a| a.is_ascii_alphanumeric() || a == '_')
        && name.chars().any(|a| a.is_ascii_alphabetic());
    if !ok {
        return Err(ControllerError::new(format!(
            "{what} \"{name}\": a name has letters, digits and _ and starts with a letter"
        )));
    }
    if reserved.contains(&name) {
        return Err(ControllerError::new(format!(
            "{what} \"{name}\": this name is taken by Jouleon"
        )));
    }
    Ok(())
}

impl CircuitController {
    /// Structural check of the stored values, independent of the schematic and of the script's
    /// text: numbers finite and in range, names valid and used once, sizes within the limits.
    pub fn validate(&self) -> Result<(), ControllerError> {
        let bad = |m: String| Err(ControllerError::new(m));
        if let Some(t) = self.t_sample {
            if !(t.is_finite() && t > 0.0) {
                return bad(format!("t_sample = {t} s must be finite and > 0"));
            }
        }
        if !(self.t_offset.is_finite() && self.t_offset >= 0.0) {
            return bad(format!(
                "t_offset = {} s must be finite and at least 0",
                self.t_offset
            ));
        }
        if let Some(t) = self.t_delay {
            if !(t.is_finite() && t >= 0.0) {
                return bad(format!("t_delay = {t} s must be finite and at least 0"));
            }
        }
        if self.script.len() > MAX_SCRIPT_BYTES {
            return bad(format!(
                "the script has {} bytes, at most {MAX_SCRIPT_BYTES} are allowed",
                self.script.len()
            ));
        }
        let names = |what: &str, names: Vec<&str>, reserved: &[&str]| {
            if names.len() > MAX_CONTROLLER_ENTRIES {
                return Err(ControllerError::new(format!(
                    "more than {MAX_CONTROLLER_ENTRIES} entries of kind {what}"
                )));
            }
            for (k, n) in names.iter().enumerate() {
                check_name(what, n, reserved)?;
                if names[..k].contains(n) {
                    return Err(ControllerError::new(format!("{what} \"{n}\" exists twice")));
                }
            }
            Ok(())
        };
        names(
            "input",
            self.inputs.iter().map(|x| x.name.as_str()).collect(),
            &["t"],
        )?;
        names(
            "output",
            self.outputs.iter().map(|x| x.name.as_str()).collect(),
            &[],
        )?;
        names(
            "parameter",
            self.parameters.iter().map(|x| x.name.as_str()).collect(),
            // `t_s` is in `p` anyway; the others are keys of `crate::edit`.
            &[
                "t_s",
                "script",
                "inputs",
                "outputs",
                "t_sample",
                "t_delay",
                "t_offset",
                "enabled",
                "parameters",
                "initial",
            ],
        )?;
        for p in &self.parameters {
            if !p.value.is_finite() {
                return bad(format!("parameter {} = {} is not finite", p.name, p.value));
            }
        }
        for o in &self.outputs {
            if let Some(d) = o.initial {
                if !(0.0..=1.0).contains(&d) {
                    return bad(format!(
                        "output {}: initial duty {d} is not in 0 to 1",
                        o.name
                    ));
                }
            }
        }
        Ok(())
    }

    /// Full check before a run, for the editor: [`Self::validate`], the script compiles and has
    /// the function `control(m, p)`, and every signal and gate exists in `schematic`. `init`
    /// and `control` are not called. Errors of the schematic itself are not reported here.
    pub fn check(&self, schematic: &Schematic) -> Result<(), ControllerError> {
        self.validate()?;
        compile(&self.script)?;
        match schematic.to_circuit() {
            Ok(n) => self.connect(schematic, &n).map(|_| ()),
            Err(_) => Ok(()),
        }
    }

    /// The control loop of the core for `netlist`, and the unit of every input.
    fn connect(
        &self,
        schematic: &Schematic,
        netlist: &SchematicNetlist,
    ) -> Result<(ControlLoop, Vec<&'static str>), ControllerError> {
        let mut inputs = Vec::new();
        let mut units = Vec::new();
        for i in &self.inputs {
            let (s, u) = signal(netlist, &i.signal)
                .map_err(|m| ControllerError::new(format!("input {}: {m}", i.name)))?;
            inputs.push(s);
            units.push(u);
        }
        let mut outputs = Vec::new();
        let mut period = None;
        for o in &self.outputs {
            if o.gates.is_empty() {
                return Err(ControllerError::new(format!(
                    "output {}: choose at least one switch",
                    o.name
                )));
            }
            for g in &o.gates {
                let pwm = schematic
                    .symbols
                    .iter()
                    .find(|s| s.name == *g)
                    .and_then(free_gate)
                    .ok_or_else(|| {
                        ControllerError::new(format!(
                            "output {}: {g} is not a switch whose duty cycle can be set (an ideal \
                             synchronous rectifier and a gate with sine modulation cannot)",
                            o.name
                        ))
                    })?;
                period = period.or(Some(pwm.period()));
            }
            outputs.push(DutyOutput {
                gates: o.gates.clone(),
                initial: o.initial,
            });
        }
        let Some(period) = period else {
            return Err(ControllerError::new(
                "no output: the controller has to set the duty cycle of a switch",
            ));
        };
        let t_sample = self.t_sample.unwrap_or(period);
        let mut l = ControlLoop::new(t_sample);
        l.t_offset = self.t_offset;
        l.t_delay = self.t_delay.unwrap_or(t_sample);
        l.inputs = inputs;
        l.outputs = outputs;
        l.validate(&netlist.circuit).map_err(|e| {
            ControllerError::new(match e {
                jouleon_core::Error::InvalidParameter(m) => {
                    m.trim_start_matches("control loop: ").to_string()
                }
                other => other.to_string(),
            })
        })?;
        Ok((l, units))
    }
}

/// `v(a)`, `v(a, b)` or `i(name)` as a signal of the core, and its unit.
fn signal(n: &SchematicNetlist, text: &str) -> Result<(ControlSignal, &'static str), String> {
    let t = text.trim();
    let inner = |head: &str| {
        t.get(..head.len())
            .filter(|h| h.eq_ignore_ascii_case(head))
            .and_then(|_| t[head.len()..].trim_start().strip_prefix('('))
            .and_then(|r| r.strip_suffix(')'))
            .map(str::trim)
    };
    let node = |name: &str| {
        let name = name.trim();
        if is_ground(name) {
            return Ok(NodeId::GROUND);
        }
        n.circuit
            .node(name)
            .or_else(|| n.probes.iter().find(|p| p.name == name).map(|p| p.node))
            .ok_or_else(|| format!("there is no net label or probe \"{name}\""))
    };
    if let Some(args) = inner("v") {
        let (a, b) = match args.split_once(',') {
            Some((a, b)) => (node(a)?, node(b)?),
            None => (node(args)?, NodeId::GROUND),
        };
        return Ok((ControlSignal::Voltage { a, b }, "V"));
    }
    if let Some(name) = inner("i") {
        if !n.circuit.elements.iter().any(|e| e.name == name) {
            return Err(format!("there is no element \"{name}\""));
        }
        return Ok((
            ControlSignal::Current {
                element: name.into(),
            },
            "A",
        ));
    }
    Err(format!(
        "\"{t}\" is no signal; write v(net), v(net, net) or i(element)"
    ))
}

fn number(x: &Dynamic) -> Option<f64> {
    x.as_float()
        .ok()
        .or_else(|| x.as_int().ok().map(|i| i as f64))
        .or_else(|| x.as_bool().ok().map(|b| if b { 1.0 } else { 0.0 }))
}

type RhaiResult<T> = Result<T, Box<EvalAltResult>>;

/// The script engine: Rhai without access to anything outside the script, with limits.
///
/// It starts from the bare engine and takes the packages it needs, so that a function that Rhai
/// adds to its core package (`sleep` is one) does not appear here by itself.
fn engine() -> Engine {
    let mut e = Engine::new_raw();
    e.register_global_module(ArithmeticPackage::new().as_shared_module())
        .register_global_module(LogicPackage::new().as_shared_module())
        .register_global_module(BasicMathPackage::new().as_shared_module())
        .register_global_module(BasicStringPackage::new().as_shared_module())
        .register_global_module(BasicIteratorPackage::new().as_shared_module())
        .register_global_module(BasicArrayPackage::new().as_shared_module())
        .register_global_module(BasicMapPackage::new().as_shared_module());
    e.set_max_operations(MAX_OPERATIONS)
        .set_max_call_levels(5)
        .set_max_expr_depths(48, 32)
        .set_max_variables(64)
        .set_max_functions(64)
        .set_max_string_size(1_000)
        .set_max_array_size(1_000)
        .set_max_map_size(200)
        .set_strict_variables(true)
        .set_fail_on_invalid_map_property(true)
        .set_allow_anonymous_fn(false)
        .disable_symbol("Fn")
        .disable_symbol("eval")
        .on_print(|_| {})
        .on_debug(|_, _, _| {});
    e.register_fn(
        "clamp",
        |x: Dynamic, lo: Dynamic, hi: Dynamic| -> RhaiResult<f64> {
            match (number(&x), number(&lo), number(&hi)) {
                (Some(x), Some(lo), Some(hi)) if lo <= hi => Ok(x.max(lo).min(hi)),
                (Some(_), Some(lo), Some(hi)) => {
                    Err(format!("clamp: the lower limit {lo} is above the upper limit {hi}").into())
                }
                _ => Err("clamp needs three numbers".into()),
            }
        },
    );
    // Rhai has min, max and arithmetic of a whole number and a decimal, but `sqrt(2)` and the
    // like only for decimals.
    e.register_fn("sqrt", |x: INT| (x as f64).sqrt());
    e
}

/// Checks what the script keeps from sample to sample: only data, of limited size and nesting.
/// The limits of the engine hold for single values within one call, this one for all of them
/// over the whole run.
fn check_state(state: &Dynamic) -> Result<(), ControllerError> {
    fn count(x: &Dynamic, depth: usize, left: &mut usize) -> Result<(), &'static str> {
        const TOO_LARGE: &str = "the state (this) is too large";
        let mut take = |n: usize| {
            *left = left.checked_sub(n).ok_or(TOO_LARGE)?;
            Ok(())
        };
        if depth > MAX_STATE_DEPTH {
            return Err("the state (this) is nested too deep");
        }
        if let Some(m) = x.read_lock::<Map>() {
            take(1)?;
            m.values().try_for_each(|v| count(v, depth + 1, left))
        } else if let Some(a) = x.read_lock::<Array>() {
            take(1)?;
            a.iter().try_for_each(|v| count(v, depth + 1, left))
        } else if let Some(s) = x.read_lock::<ImmutableString>() {
            take(1 + s.len() / 64)
        } else if number(x).is_some() || x.is_unit() || x.is_char() {
            take(1)
        } else {
            Err("the state (this) can hold numbers, texts, arrays and maps only")
        }
    }
    let mut left = MAX_STATE;
    count(state, 0, &mut left).map_err(ControllerError::new)
}

/// Compiles `script` and checks that it has the functions.
fn compile(script: &str) -> Result<(Engine, AST, bool), ControllerError> {
    let engine = engine();
    let ast = engine
        .compile(script)
        .map_err(|e| ControllerError::at(e.err_type().to_string(), e.position()))?;
    let args = |name: &str| -> Vec<usize> {
        ast.iter_functions()
            .filter(|f| f.name == name)
            .map(|f| f.params.len())
            .collect()
    };
    if args(CONTROL) != [2] {
        return Err(ControllerError::new(
            "the script needs the function control(m, p): measured values, parameters",
        ));
    }
    let init = args(INIT);
    if !(init.is_empty() || init == [1]) {
        return Err(ControllerError::new(
            "the function init has one argument: init(p)",
        ));
    }
    // A function sees nothing of the code around it, so a variable there is a misunderstanding.
    // Running that code (normally none, same limits) finds what it leaves behind.
    let mut scope = Scope::new();
    let rest = engine
        .eval_ast_with_scope::<Dynamic>(&mut scope, &ast)
        .map_err(|e| runtime_error(&e))?;
    if !(scope.is_empty() && rest.is_unit()) {
        return Err(ControllerError::new(
            "a function does not see code outside it; put that into init(p) or control(m, p)",
        ));
    }
    Ok((engine, ast, !init.is_empty()))
}

/// Message and place of a run-time error, at the innermost call.
fn runtime_error(e: &EvalAltResult) -> ControllerError {
    let mut inner = e;
    while let EvalAltResult::ErrorInFunctionCall(_, _, cause, _) = inner {
        inner = cause;
    }
    let message = match inner {
        EvalAltResult::ErrorTooManyOperations(_) => {
            "the script runs too long (endless loop?)".to_string()
        }
        EvalAltResult::ErrorPropertyNotFound(name, _) => {
            format!("there is no value \"{name}\"")
        }
        EvalAltResult::ErrorRuntime(v, _) => v.to_string(),
        other => {
            // The text of Rhai ends with the position, which is reported separately.
            let mut bare = other.to_string();
            if let Some(at) = bare.rfind(" (line ") {
                bare.truncate(at);
            }
            bare
        }
    };
    ControllerError::at(message, inner.position())
}

/// The controller of one run, ready to be started (once per simulation, as the electro-thermal
/// coupling simulates several times).
pub(crate) struct ScriptController {
    control: ControlLoop,
    units: Vec<&'static str>,
    names_in: Vec<String>,
    names_out: Vec<String>,
    engine: Engine,
    ast: AST,
    has_init: bool,
    parameters: Map,
}

/// One run of a [`ScriptController`].
struct ScriptRun<'a> {
    c: &'a ScriptController,
    state: Dynamic,
    signals: Vec<ControllerSeries>,
    error: &'a RefCell<Option<ControllerError>>,
}

impl ScriptController {
    /// Checks and compiles `c` for `netlist`.
    pub(crate) fn new(
        c: &CircuitController,
        schematic: &Schematic,
        netlist: &SchematicNetlist,
    ) -> Result<Self, CircuitRunError> {
        let err = CircuitRunError::Controller;
        c.validate().map_err(err)?;
        let (control, units) = c.connect(schematic, netlist).map_err(err)?;
        let (engine, ast, has_init) = compile(&c.script).map_err(err)?;
        let mut parameters: Map = c
            .parameters
            .iter()
            .map(|p| (p.name.as_str().into(), Dynamic::from_float(p.value)))
            .collect();
        parameters.insert("t_s".into(), Dynamic::from_float(control.t_sample));
        Ok(Self {
            control,
            units,
            names_in: c.inputs.iter().map(|i| i.name.clone()).collect(),
            names_out: c.outputs.iter().map(|o| o.name.clone()).collect(),
            engine,
            ast,
            has_init,
            parameters,
        })
    }

    /// One simulation of `circuit` with a fresh state of the script. A script error goes to
    /// `error` and ends the run, because the core only knows its own errors.
    pub(crate) fn run(
        &self,
        circuit: &Circuit,
        opts: &SwitchingOptions,
        x0: Option<&[f64]>,
        error: &RefCell<Option<ControllerError>>,
        observer: &mut dyn FnMut(Progress) -> Control,
    ) -> jouleon_core::Result<(SwitchingResult, ControllerTrace)> {
        let mut run = self.start(error)?;
        let r =
            circuit.switching_transient_controlled(opts, x0, &self.control, &mut run, observer)?;
        Ok((r.waveforms, run.trace(r.trace)))
    }

    /// Starts a run: calls `init`.
    fn start<'a>(
        &'a self,
        error: &'a RefCell<Option<ControllerError>>,
    ) -> jouleon_core::Result<ScriptRun<'a>> {
        let mut state = Dynamic::from_map(Map::new());
        if self.has_init {
            let r = self.engine.call_fn_with_options::<Dynamic>(
                CallFnOptions::new().eval_ast(false),
                &mut Scope::new(),
                &self.ast,
                INIT,
                (self.parameters.clone(),),
            );
            state = match r {
                Ok(s) if s.is_map() => s,
                Ok(_) => {
                    return Err(fail(
                        error,
                        ControllerError::new("init(p) must return a map, e.g. #{ integral: 0.0 }"),
                    ))
                }
                Err(e) => return Err(fail(error, runtime_error(&e))),
            };
            check_state(&state).map_err(|e| fail(error, e))?;
        }
        Ok(ScriptRun {
            c: self,
            state,
            signals: Vec::new(),
            error,
        })
    }
}

/// Runs the circuit of `netlist`, extracted from `schematic`, with `controller` (whether it is
/// enabled or not): `Circuit::switching_transient_controlled` with the solver options `opts` and
/// the start state `x0`. For callers with options of their own; [`crate::simulate_schematic`]
/// does the same with the settings of a project.
///
/// # Errors
///
/// [`CircuitRunError::Controller`] for a fault of the controller or its script,
/// [`CircuitRunError::Solver`] for one of the circuit or a run that `observer` stopped.
pub fn simulate_controlled(
    schematic: &Schematic,
    netlist: &SchematicNetlist,
    controller: &CircuitController,
    opts: &SwitchingOptions,
    x0: Option<&[f64]>,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<(SwitchingResult, ControllerTrace), CircuitRunError> {
    let script = ScriptController::new(controller, schematic, netlist)?;
    let failed = RefCell::new(None);
    script
        .run(&netlist.circuit, opts, x0, &failed, observer)
        .map_err(|e| {
            let script_error = failed.borrow_mut().take();
            script_error.map_or(CircuitRunError::Solver(e), CircuitRunError::Controller)
        })
}

/// Keeps `e` for the caller of the simulation and ends the run.
fn fail(slot: &RefCell<Option<ControllerError>>, e: ControllerError) -> jouleon_core::Error {
    *slot.borrow_mut() = Some(e);
    jouleon_core::Error::Cancelled
}

impl ScriptRun<'_> {
    /// Calls `control` for one sample.
    fn call(&mut self, s: &ControlSample<'_>, duty: &mut [f64]) -> Result<(), ControllerError> {
        let mut m: Map = self
            .c
            .names_in
            .iter()
            .zip(s.inputs)
            .map(|(n, v)| (n.as_str().into(), Dynamic::from_float(*v)))
            .collect();
        m.insert("t".into(), Dynamic::from_float(s.t));
        let r = self
            .c
            .engine
            .call_fn_with_options::<Dynamic>(
                CallFnOptions::new()
                    .eval_ast(false)
                    .bind_this_ptr(&mut self.state),
                &mut Scope::new(),
                &self.c.ast,
                CONTROL,
                (m, self.c.parameters.clone()),
            )
            .map_err(|e| {
                let mut e = runtime_error(&e);
                e.message = format!("{} (at t = {:.6e} s)", e.message, s.t);
                e
            })?;
        let names = &self.c.names_out;
        let bad = |m: String| ControllerError::new(format!("{m} (at t = {:.6e} s)", s.t));
        check_state(&self.state).map_err(|e| bad(e.message))?;
        if let (Some(x), [_]) = (number(&r), names.as_slice()) {
            duty[0] = finite(&names[0], x).map_err(bad)?;
            return self.record(&Map::new(), s.index).map_err(bad);
        }
        let map = r.read_lock::<Map>().ok_or_else(|| {
            bad(format!(
                "control(m, p) must return a map with {}, e.g. #{{ {}: 0.5 }}",
                names.join(", "),
                names[0]
            ))
        })?;
        for (d, name) in duty.iter_mut().zip(names) {
            let x = map
                .get(name.as_str())
                .and_then(number)
                .ok_or_else(|| bad(format!("control(m, p) returned no number \"{name}\"")))?;
            *d = finite(name, x).map_err(bad)?;
        }
        self.record(&map, s.index).map_err(bad)
    }

    /// Records the extra numbers of `map`, the same ones at every sample.
    fn record(&mut self, map: &Map, index: usize) -> Result<(), String> {
        let names = &self.c.names_out;
        let extra = map
            .iter()
            .filter(|(k, _)| !names.iter().any(|n| n.as_str() == k.as_str()));
        if index == 0 {
            for (k, v) in extra {
                if number(v).is_some() {
                    self.signals.push(ControllerSeries {
                        name: k.to_string(),
                        unit: String::new(),
                        values: Vec::new(),
                    });
                }
            }
            if self.signals.len() > MAX_SIGNALS {
                return Err(format!(
                    "control(m, p) returns more than {MAX_SIGNALS} extra signals"
                ));
            }
        } else if let Some((k, _)) = extra
            .filter(|(_, v)| number(v).is_some())
            .find(|(k, _)| !self.signals.iter().any(|s| s.name == k.as_str()))
        {
            return Err(format!(
                "control(m, p) must return \"{k}\" at every sample, not only at some"
            ));
        }
        for s in &mut self.signals {
            let x = map.get(s.name.as_str()).and_then(number).ok_or_else(|| {
                format!(
                    "control(m, p) must return \"{}\" at every sample, not only at some",
                    s.name
                )
            })?;
            s.values.push(finite(&s.name, x)?);
        }
        Ok(())
    }

    /// The recorded run with the names of the script.
    fn trace(self, t: ControlTrace) -> ControllerTrace {
        let series = |names: &[String], units: &[&str], values: Vec<Vec<f64>>| {
            names
                .iter()
                .zip(units)
                .zip(values)
                .map(|((n, u), v)| ControllerSeries {
                    name: n.clone(),
                    unit: u.to_string(),
                    values: v,
                })
                .collect()
        };
        ControllerTrace {
            inputs: series(&self.c.names_in, &self.c.units, t.inputs),
            outputs: series(
                &self.c.names_out,
                &vec!["1"; self.c.names_out.len()],
                t.duties,
            ),
            signals: self.signals,
            times: t.times,
        }
    }
}

fn finite(name: &str, x: f64) -> Result<f64, String> {
    if x.is_finite() {
        Ok(x)
    } else {
        Err(format!("\"{name}\" is not a finite number"))
    }
}

impl Controller for ScriptRun<'_> {
    fn sample(&mut self, s: &ControlSample<'_>, duty: &mut [f64]) -> jouleon_core::Result<()> {
        self.call(s, duty).map_err(|e| fail(self.error, e))
    }
}
