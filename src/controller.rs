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
//! - `m`: the measured values, one entry per [`ControllerInput`] (V, A or °C), `m.t` (s) and `m.event`: the
//!   name of the [`ControllerComparator`] that calls, an empty text at a sample. Without comparators an input
//!   may have the name `event`, and `m.event` is its value.
//! - `p`: the [`ControllerParameter`]s, and `p.t_s`, the sampling period (s).
//! - `this`: the state, named values kept from sample to sample (`this.integral = 0.0`).
//! - Result: a map with one number per [`ControllerOutput`] (a duty cycle, limited to 0 … 1, or what its
//!   [`OutputKind`] says), or the bare number if there is one output. Every other number in the map is recorded as a
//!   signal of the controller, to be plotted.
//! - Rhai's functions for numbers and texts (`abs`, `min`, `max`, `sqrt`, `sin`, …), and
//!   `clamp(x, lo, hi)`. Arrays have `zeros(n)`, `len`, `push`, `pop`, `shift`, `insert`, `remove`
//!   and `clear`.
//!
//! # A script from somebody else
//!
//! A project file can come from anywhere, so its script is not trusted. It reads and writes
//! nothing outside its arguments: no files, no network, no clock, no waiting, no other modules,
//! no function values.
//!
//! Time, memory and stack of a call are bounded, because three limits hold together:
//!
//! - One call has at most [`MAX_OPERATIONS`] operations.
//! - One operation handles values of limited size and nesting. The size limits of Rhai alone do
//!   not give that: it checks a value that is put into an array, not the array. So every use of
//!   a variable checks the whole variable ([`check_value`]), and `this` checks what is stored in
//!   it ([`State`]).
//! - Only functions whose work is of the order of the size of their arguments are available. The
//!   array package of Rhai is not among them (`pad` with an array multiplies sizes), the few
//!   functions of [`register_arrays`] are.
//!
//! The worst scripts found take one to two seconds for a call on a desktop and some ten MB;
//! a normal call takes microseconds. Between two calls the observer of the run can stop it.

use std::cell::RefCell;
use std::rc::Rc;

use jouleon_core::circuit::{
    step_response, Circuit, Control, ControlTrace, NodeId, Progress, StepFigures, StepWindow,
    SwitchingOptions, SwitchingResult, Waveform,
};
use jouleon_core::circuit::{
    Comparator, ComparatorEdge, ComparatorLevel, ControlLoop, ControlSample, ControlSignal,
    Controller, DriveKind, DriveOutput, DutyOutput, Pwm, MAX_PERIODS_PER_SAMPLE,
};
use rhai::packages::{
    ArithmeticPackage, BasicIteratorPackage, BasicMathPackage, BasicStringPackage, LogicPackage,
    Package,
};
use rhai::{
    Array, CallFnOptions, Dynamic, Engine, EvalAltResult, FuncRegistration, ImmutableString, Map,
    ParseErrorType, Position, Scope, AST, INT,
};
use serde::{Deserialize, Serialize};

use crate::circuit::CircuitRunError;
use crate::schematic::{resolved_firing, Schematic, SchematicNetlist, Symbol, SymbolData};

/// Largest number of Rhai operations of one call of `init` or `control` (count).
pub const MAX_OPERATIONS: u64 = 50_000;

/// Largest size of one value of a script: the count of its numbers, texts, arrays and maps, nested
/// ones included. 16 bytes of text or of a key in a map count as one more, and an array or map
/// inside another one counts as 8, because a copy allocates memory for each.
pub const MAX_VALUES: usize = 1_000;

/// Largest length of a script in bytes.
pub const MAX_SCRIPT_BYTES: usize = 65_536;

/// Largest size of everything in the state `this` together, counted as for [`MAX_VALUES`].
pub const MAX_STATE: usize = 4_000;

/// Deepest nesting of arrays and maps (levels). Rhai copies, prints and frees them by recursion.
const MAX_DEPTH: usize = 8;

/// Largest number of inputs, of outputs and of parameters (count, each).
pub const MAX_CONTROLLER_ENTRIES: usize = 32;

/// Largest number of extra signals a script may record (count).
const MAX_SIGNALS: usize = 32;

/// Largest number of operations of code outside the functions, which should not be there.
const MAX_OPERATIONS_OUTSIDE: u64 = 100;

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
    /// label or a probe on it; `0` and `gnd` are ground. `t(Q1)` is the junction temperature in °C of a
    /// semiconductor with a library part (`t(Q1.diode)`: of the diode of an IGBT), in a run with
    /// [`crate::JunctionOverTime`] (since format version 21).
    pub signal: String,
}

/// What an output of the controller sets (since format version 21); before, every output was a duty
/// cycle. The core defines how each one acts ([`jouleon_core::circuit::control`]).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutputKind {
    /// Duty cycle (1), limited to 0 … 1.
    #[default]
    Duty,
    /// Switching frequency in Hz, limited to `min` … `max` (0 < min ≤ max).
    Frequency {
        /// Lowest frequency in Hz.
        min: f64,
        /// Highest frequency in Hz.
        max: f64,
    },
    /// Phase shift in periods (1), added to the phase drawn at the switches and limited to `min` … `max`
    /// (−1 ≤ min ≤ max ≤ 1). At a thyristor it is added to the drawn firing angle: Δα/2π.
    Phase {
        /// Smallest shift in periods.
        min: f64,
        /// Largest shift in periods.
        max: f64,
    },
    /// State of the switches: above 0.5 on, else off (1). The frequency drawn at the switch sets the
    /// resolution of the switching instants, so draw the expected one.
    State,
    /// Threshold of a [`ControllerComparator`] in the unit of its signal; it has no switches.
    Level,
}

impl OutputKind {
    fn is_duty(&self) -> bool {
        *self == OutputKind::Duty
    }

    fn drive(self) -> Option<DriveKind> {
        Some(match self {
            OutputKind::Duty => return None,
            OutputKind::Frequency { min, max } => DriveKind::Frequency { min, max },
            OutputKind::Phase { min, max } => DriveKind::Phase { min, max },
            OutputKind::State => DriveKind::State,
            OutputKind::Level => DriveKind::Level,
        })
    }
}

/// Threshold of a [`ControllerComparator`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Threshold {
    /// Fixed value in the unit of the signal (V, A or °C; finite).
    Value(f64),
    /// Name of a [`ControllerOutput`] of the kind [`OutputKind::Level`].
    Output(String),
}

/// A comparator that calls the script between the samples, at the instant at which its signal crosses the
/// threshold (since format version 21): for hysteresis control, a peak current or a current zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControllerComparator {
    /// Name in `m.event`.
    pub name: String,
    /// The signal, as [`ControllerInput::signal`].
    pub signal: String,
    /// Threshold right after a sample.
    pub level: Threshold,
    /// Slope of the threshold from each sample on, in the unit of the signal per s (finite), as for the
    /// slope compensation of a peak current control.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub slope: f64,
    /// Which crossings call.
    pub edge: ComparatorEdge,
}

fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

/// A value that the controller sets: a duty cycle, or what `kind` says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControllerOutput {
    /// Name in the map that the script returns.
    pub name: String,
    /// What it sets.
    #[serde(default, skip_serializing_if = "OutputKind::is_duty")]
    pub kind: OutputKind,
    /// Names of the switch, MOSFET, IGBT or thyristor symbols that follow it: one switch or
    /// the whole phase leg (a complementary gate is on for the rest of the period). Empty for a level.
    #[serde(default)]
    pub gates: Vec<String>,
    /// Value until the first result of the controller acts; `None` takes the duty cycle or frequency
    /// drawn at the symbol, and 0 for a phase shift, a state (off) and a level.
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
    /// What the controller sets.
    pub outputs: Vec<ControllerOutput>,
    /// Comparators that call the script between the samples (since format version 21).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comparators: Vec<ControllerComparator>,
    /// Time in s (≥ 0) from the change of a comparator until the result of the script acts: comparator
    /// and gate driver (since format version 21).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub t_comparator: f64,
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
    /// SI unit: `V`, `A` or `°C` of an input and of a threshold, `Hz` of a frequency, `1` of a duty
    /// cycle, a phase shift and a state, empty for a recorded signal of the script.
    pub unit: String,
    /// Values at [`ControllerTrace::times`].
    pub values: Vec<f64>,
}

/// What the controller measured and set in a run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ControllerTrace {
    /// Instants in s of the calls of the script: the samples and the changes of comparators.
    pub times: Vec<f64>,
    /// What called at each of `times`: the index in [`CircuitController::comparators`], `None` for a
    /// sample.
    pub events: Vec<Option<usize>>,
    /// Measured signals.
    pub inputs: Vec<ControllerSeries>,
    /// Values of the outputs from each call (they act after the delay).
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
    /// Hysteresis control of the inductor current with a voltage controller around it (since format
    /// version 21).
    Hysteresis,
    /// PI controller of the output voltage that sets the switching frequency (since format version 21).
    Frequency,
    /// PI controller of the output voltage that sets a phase shift (since format version 21).
    Phase,
}

const PI_SCRIPT: &str = include_str!("controller/pi.rhai");
const PID_SCRIPT: &str = include_str!("controller/pid.rhai");
const HYSTERESIS_SCRIPT: &str = include_str!("controller/hysteresis.rhai");
const FREQUENCY_SCRIPT: &str = include_str!("controller/frequency.rhai");
const PHASE_SCRIPT: &str = include_str!("controller/phase.rhai");

impl ControllerTemplate {
    /// All templates.
    pub const ALL: [ControllerTemplate; 5] = [
        ControllerTemplate::Pi,
        ControllerTemplate::Pid,
        ControllerTemplate::Hysteresis,
        ControllerTemplate::Frequency,
        ControllerTemplate::Phase,
    ];

    /// The templates whose gains [`jouleon_core::circuit::control_design`] finds: they set a duty cycle.
    pub const TUNABLE: [ControllerTemplate; 2] = [ControllerTemplate::Pi, ControllerTemplate::Pid];

    /// Key of the template: `pi`, `pid`, `hysteresis`, `frequency` or `phase`.
    pub fn key(self) -> &'static str {
        match self {
            ControllerTemplate::Pi => "pi",
            ControllerTemplate::Pid => "pid",
            ControllerTemplate::Hysteresis => "hysteresis",
            ControllerTemplate::Frequency => "frequency",
            ControllerTemplate::Phase => "phase",
        }
    }

    /// The template with this key.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == key)
    }

    /// Value `tune_pi` or `tune_pid` of the editable parameter `controller`
    /// ([`tunable_controller`]); `None` for a template that is not [`Self::TUNABLE`].
    pub fn tune_key(self) -> Option<&'static str> {
        match self {
            ControllerTemplate::Pi => Some("tune_pi"),
            ControllerTemplate::Pid => Some("tune_pid"),
            _ => None,
        }
    }

    /// The script.
    pub fn script(self) -> &'static str {
        match self {
            ControllerTemplate::Pi => PI_SCRIPT,
            ControllerTemplate::Pid => PID_SCRIPT,
            ControllerTemplate::Hysteresis => HYSTERESIS_SCRIPT,
            ControllerTemplate::Frequency => FREQUENCY_SCRIPT,
            ControllerTemplate::Phase => PHASE_SCRIPT,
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
            // The same buck: a band of 10 A gives about 190 kHz, the voltage loop crosses 0 dB at 4 kHz.
            ControllerTemplate::Hysteresis => &[
                ("v_ref", 12.0),
                ("kp", 5.0),
                ("ki", 2e4),
                ("i_lim", 40.0),
                ("band", 10.0),
            ],
            // `new_controller` takes the limits from the drawn frequency.
            ControllerTemplate::Frequency => &[
                ("v_ref", 12.0),
                ("kp", 0.0),
                ("ki", 1e7),
                ("f_min", 50e3),
                ("f_max", 200e3),
            ],
            ControllerTemplate::Phase => &[
                ("v_ref", 400.0),
                ("kp", 0.0),
                ("ki", 5.0),
                ("ph_min", 0.0),
                ("ph_max", 0.25),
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

/// The gate signal of symbol `k` if the controller can set it: a switch, IGBT, thyristor or MOSFET that is
/// not an ideal synchronous rectifier and has no sine modulation.
fn free_gate(schematic: &Schematic, k: usize) -> Option<Pwm> {
    let s = &schematic.symbols[k];
    let gate = match &s.data {
        SymbolData::Switch { gate, .. }
        | SymbolData::Igbt { gate, .. }
        | SymbolData::Mosfet {
            gate,
            synchronous_rectifier: false,
            ..
        } => gate.clone(),
        SymbolData::Thyristor { .. } => resolved_firing(schematic, k).ok()??.gate(),
        _ => return None,
    };
    (gate.sine.is_none() && !s.name.is_empty()).then_some(gate)
}

/// Names and gate signals of the symbols whose gate a controller can set, in symbol order.
fn free_gates(schematic: &Schematic) -> Vec<(String, Pwm)> {
    (schematic.symbols.iter().enumerate())
        .filter_map(|(k, s)| Some((s.name.clone(), free_gate(schematic, k)?)))
        .collect()
}

/// Names of the symbols whose gate a controller can set, in symbol order.
pub fn controller_gates(schematic: &Schematic) -> Vec<String> {
    free_gates(schematic).into_iter().map(|g| g.0).collect()
}

/// The signals that can be named in [`ControllerInput::signal`] without knowing the netlist: the
/// voltages of labelled and probed nets, the element currents, then the junction temperatures of the
/// semiconductors with a library part. Empty names are left out, and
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
        let single = !matches!(s.data, SymbolData::OpAmp { .. } | SymbolData::Lisn(_));
        if s.kind().is_element() && single && !s.name.is_empty() {
            add(format!("i({})", s.name));
        }
    }
    for name in measured_devices(schematic) {
        add(format!("t({name})"));
    }
    out
}

/// Names of the devices whose temperature a controller can read: those with a library part and the resistors that
/// heat the drawn thermal network.
fn measured_devices(s: &Schematic) -> Vec<String> {
    let resistors = s.heating_resistors().into_iter();
    let resistors = resistors.map(|(k, _)| s.symbols[k].name.clone());
    (s.symbols.iter().flat_map(devices_of))
        .chain(resistors)
        .collect()
}

/// Names of the devices of a symbol with a library part: it, and the diode of an IGBT.
fn devices_of(s: &Symbol) -> Vec<String> {
    let known = matches!(
        s.data,
        SymbolData::Mosfet { .. }
            | SymbolData::Igbt { .. }
            | SymbolData::Diode { .. }
            | SymbolData::Thyristor { .. }
    );
    if !known || s.part.is_none() || s.name.is_empty() {
        return Vec::new();
    }
    let diode = matches!(s.data, SymbolData::Igbt { diode: Some(_), .. });
    let own = std::iter::once(s.name.clone());
    own.chain(diode.then(|| format!("{}.diode", s.name)))
        .collect()
}

fn is_ground(name: &str) -> bool {
    let n = name.trim();
    n == "0" || n.eq_ignore_ascii_case("gnd")
}

/// A controller for `schematic` from a template, connected as well as the drawing tells: the
/// measured voltage is a probe or net called like an output (`out`, `v_out`, …), else the first
/// one, the current that of the first inductor. A duty cycle or a state drives every gate with the
/// PWM frequency and phase of the first one, a frequency every gate with that frequency, from half to
/// twice the drawn one, and a phase shift the gates that are not in phase or opposite phase with the first
/// one. What does not fit is for the user to change.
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
        .find(|s| matches!(s.data, SymbolData::Inductor { .. }) && !s.name.is_empty())
        .map(|l| format!("i({})", l.name));
    let gates = free_gates(schematic);
    let first = gates.first().map(|g| g.1.clone());
    let chosen = |fits: &dyn Fn(&Pwm, &Pwm) -> bool| -> Vec<String> {
        (gates.iter())
            .filter(|(_, g)| {
                first
                    .as_ref()
                    .is_some_and(|f| g.f_sw == f.f_sw && fits(g, f))
            })
            .map(|g| g.0.clone())
            .collect()
    };
    let output = |name: &str, kind, gates, initial| ControllerOutput {
        name: name.into(),
        kind,
        gates,
        initial,
    };
    let in_phase = || chosen(&|g, f| g.phase == f.phase);
    let mut c = CircuitController {
        enabled: true,
        t_sample: None,
        t_offset: 0.0,
        t_delay: None,
        inputs: vec![ControllerInput {
            name: "v_out".into(),
            signal: voltage.cloned().unwrap_or_else(|| "v(out)".into()),
        }],
        outputs: Vec::new(),
        comparators: Vec::new(),
        t_comparator: 0.0,
        parameters: template.parameters(),
        script: template.script().into(),
    };
    let needs_current = template == ControllerTemplate::Hysteresis;
    let sets_duty = ControllerTemplate::TUNABLE.contains(&template);
    let current = inductor.or_else(|| needs_current.then(|| "i(L1)".to_string()));
    if let Some(signal) = current.clone().filter(|_| needs_current || sets_duty) {
        c.inputs.push(ControllerInput {
            name: "i_l".into(),
            signal,
        });
    }
    match template {
        ControllerTemplate::Pi | ControllerTemplate::Pid => {
            (c.outputs).push(output("duty", OutputKind::Duty, in_phase(), Some(0.0)));
        }
        ControllerTemplate::Hysteresis => {
            // The thresholds act at once, and a result of a sample is never older than one of a
            // comparator.
            c.t_delay = Some(0.0);
            c.outputs = vec![
                output("on", OutputKind::State, in_phase(), None),
                output("i_max", OutputKind::Level, Vec::new(), None),
                output("i_min", OutputKind::Level, Vec::new(), None),
            ];
            let comparator = |name: &str, level: &str, edge| ControllerComparator {
                name: name.into(),
                signal: current.clone().unwrap_or_default(),
                level: Threshold::Output(level.into()),
                slope: 0.0,
                edge,
            };
            c.comparators = vec![
                comparator("upper", "i_max", ComparatorEdge::Rising),
                comparator("lower", "i_min", ComparatorEdge::Falling),
            ];
        }
        ControllerTemplate::Frequency => {
            if let Some(f) = &first {
                for p in &mut c.parameters {
                    match p.name.as_str() {
                        "f_min" => p.value = 0.5 * f.f_sw,
                        "f_max" => p.value = 2.0 * f.f_sw,
                        _ => {}
                    }
                }
            }
            let value = |name: &str| {
                let p = c.parameters.iter().find(|p| p.name == name);
                p.map_or(1.0, |p| p.value)
            };
            let (min, max) = (value("f_min"), value("f_max"));
            let kind = OutputKind::Frequency { min, max };
            c.outputs = vec![output("f_sw", kind, chosen(&|_, _| true), Some(max))];
        }
        ControllerTemplate::Phase => {
            let other = |g: &Pwm, f: &Pwm| {
                let half = 2.0 * (g.phase - f.phase);
                (half - half.round()).abs() > 1e-6
            };
            let mut shifted = chosen(&other);
            if shifted.is_empty() {
                // Nothing tells the bridges apart: the second half of the switches.
                shifted = chosen(&|_, _| true);
                shifted.drain(..shifted.len() / 2);
            }
            let kind = OutputKind::Phase {
                min: -0.25,
                max: 0.25,
            };
            c.outputs = vec![output("shift", kind, shifted, None)];
        }
    }
    c
}

/// A controller for `schematic` that takes the gains of `template` (`kp`, `ki` and for the PID
/// controller `kd`, `t_f`) and is switched on. An `old` one that has them stays as it is, with its
/// script, connections, timing and other parameters. One with the script of the other template gets the
/// script of `template` and its missing parameters and keeps the rest. Without an old one it is
/// [`new_controller`].
///
/// # Errors
///
/// [`ControllerError`] when `old` has a script without these parameters that is not one of the
/// [`ControllerTemplate::TUNABLE`] templates: it would be lost. Also for a `template` that is none of them.
pub fn tunable_controller(
    schematic: &Schematic,
    old: Option<CircuitController>,
    template: ControllerTemplate,
) -> Result<CircuitController, ControllerError> {
    if !ControllerTemplate::TUNABLE.contains(&template) {
        return Err(ControllerError::new(format!(
            "the gains of the template {} cannot be calculated: it does not set a duty cycle",
            template.key()
        )));
    }
    let Some(mut c) = old else {
        return Ok(new_controller(schematic, template));
    };
    let has = |c: &CircuitController, name: &str| c.parameters.iter().any(|p| p.name == name);
    let sets_duty = c.outputs.iter().any(|o| o.kind.is_duty());
    let fits = sets_duty
        && match template {
            // A derivative part would stay with its old gain.
            ControllerTemplate::Pi => {
                ["v_ref", "kp", "ki"].iter().all(|n| has(&c, n)) && !has(&c, "kd")
            }
            _ => ["v_ref", "kp", "ki", "kd", "t_f"]
                .iter()
                .all(|n| has(&c, n)),
        };
    if !fits {
        let ready_made = ControllerTemplate::TUNABLE
            .iter()
            .any(|t| t.script().trim() == c.script.trim());
        if !ready_made {
            return Err(ControllerError::new(format!(
                "its own script does not have the parameters of a {} controller; write the gains \
                 into the script, or replace it with controller = {}",
                template.key().to_uppercase(),
                template.key()
            )));
        }
        c.script = template.script().into();
        let wanted = template.parameters();
        for t in ControllerTemplate::TUNABLE {
            // Parameters that only the script before used.
            c.parameters.retain(|p| {
                wanted.iter().any(|w| w.name == p.name)
                    || !t.parameters().iter().any(|x| x.name == p.name)
            });
        }
        for p in wanted {
            if !has(&c, &p.name) {
                c.parameters.push(p);
            }
        }
    }
    c.enabled = true;
    Ok(c)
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
        if !(self.t_comparator.is_finite() && self.t_comparator >= 0.0) {
            return bad(format!(
                "t_comparator = {} s must be finite and at least 0",
                self.t_comparator
            ));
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
        // Files before version 21 may have an input `event`: only comparators need the name.
        let taken: &[&str] = match self.comparators.is_empty() {
            true => &["t"],
            false => &["t", "event"],
        };
        names(
            "input",
            self.inputs.iter().map(|x| x.name.as_str()).collect(),
            taken,
        )?;
        names(
            "output",
            self.outputs.iter().map(|x| x.name.as_str()).collect(),
            &[],
        )?;
        names(
            "comparator",
            self.comparators.iter().map(|x| x.name.as_str()).collect(),
            &[],
        )?;
        names(
            "parameter",
            self.parameters.iter().map(|x| x.name.as_str()).collect(),
            // `t_s` is in `p` anyway; the others are keys of `crate::edit`. Its keys `comparators` and
            // `t_comparator` are not here, since files before version 21 may have such a parameter.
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
            let n = &o.name;
            let (range, unit) = match o.kind {
                OutputKind::Duty => (Some((0.0, 1.0)), ""),
                OutputKind::Frequency { min, max } => {
                    if !(min > 0.0 && min <= max && max.is_finite()) {
                        return bad(format!(
                            "output {n}: the frequency limits {min} and {max} Hz need 0 < min <= max"
                        ));
                    }
                    if let Some(t) = self.t_sample.filter(|t| max * t > MAX_PERIODS_PER_SAMPLE) {
                        return bad(format!(
                            "output {n}: the upper frequency limit {max} Hz has more than \
                             {MAX_PERIODS_PER_SAMPLE} switching periods per sampling period of {t} s"
                        ));
                    }
                    (Some((min, max)), " Hz")
                }
                OutputKind::Phase { min, max } => {
                    if !(-1.0 <= min && min <= max && max <= 1.0) {
                        return bad(format!(
                            "output {n}: the limits {min} and {max} periods of the phase shift need \
                             -1 <= min <= max <= 1"
                        ));
                    }
                    (Some((min, max)), " periods")
                }
                OutputKind::State => (Some((0.0, 1.0)), ""),
                OutputKind::Level => (None, ""),
            };
            if let Some(x) = o.initial {
                let (lo, hi) = range.unwrap_or((f64::MIN, f64::MAX));
                if !(lo..=hi).contains(&x) {
                    return bad(match o.kind {
                        OutputKind::Duty => {
                            format!("output {n}: initial duty {x} is not in 0 to 1")
                        }
                        _ => format!(
                            "output {n}: the initial value {x}{unit} is not in {lo} to {hi}"
                        ),
                    });
                }
            }
        }
        for k in &self.comparators {
            let n = &k.name;
            if !k.slope.is_finite() {
                return bad(format!(
                    "comparator {n}: the slope {} is not finite",
                    k.slope
                ));
            }
            match &k.level {
                Threshold::Value(x) if !x.is_finite() => {
                    return bad(format!("comparator {n}: the threshold {x} is not finite"));
                }
                Threshold::Output(o)
                    if !(self.outputs.iter())
                        .any(|x| x.name == *o && x.kind == OutputKind::Level) =>
                {
                    return bad(format!(
                        "comparator {n}: there is no output \"{o}\" of the kind level"
                    ));
                }
                _ => {}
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

    /// Every fault that [`Self::check`] can find, not only the first one: those of the script
    /// first, then one per input and output. For an edit that must not add a fault.
    pub(crate) fn faults(&self, schematic: &Schematic) -> (Option<ControllerError>, Vec<String>) {
        let script = compile(&self.script).err();
        let mut others: Vec<String> = Vec::new();
        let mut add = |r: Result<(), ControllerError>| {
            if let Err(e) = r {
                if !others.contains(&e.message) {
                    others.push(e.message);
                }
            }
        };
        add(self.validate());
        if let Ok(n) = schematic.to_circuit() {
            // Each connection alone, so that one fault does not hide the others.
            for i in &self.inputs {
                add(input_signal(schematic, &n, i).map(|_| ()));
            }
            for c in &self.comparators {
                add(comparator_signal(schematic, &n, c).map(|_| ()));
            }
            let mut period = None;
            for o in &self.outputs {
                add(output_period(schematic, o).map(|t| period = period.or(t)));
            }
            // The same for the times of the loop and for a switch in two outputs.
            if let Some(t_sample) = self.t_sample.or(period) {
                let mut l = ControlLoop::new(t_sample);
                l.t_offset = self.t_offset;
                add(loop_times(&l, &n));
                l.t_offset = 0.0;
                l.t_delay = self.t_delay.unwrap_or(t_sample);
                add(loop_times(&l, &n));
            }
            let duties = self.outputs.iter().filter(|o| o.kind.is_duty());
            let gates: Vec<&String> = duties.flat_map(|o| &o.gates).collect();
            for (k, g) in gates.iter().enumerate() {
                if gates[..k].contains(g) {
                    add(Err(ControllerError::new(format!("{g} is set twice"))));
                }
            }
            add(self.connect(schematic, &n).map(|_| ()));
        }
        (script, others)
    }

    /// Whether an input or a comparator reads a junction temperature.
    pub(crate) fn reads_temperature(&self) -> bool {
        let inputs = self.inputs.iter().map(|i| &i.signal);
        inputs
            .chain(self.comparators.iter().map(|c| &c.signal))
            .any(|s| argument(s.trim(), "t").is_some())
    }

    /// Place of each output in the values of the core: the duty cycles come first.
    fn places(&self) -> Vec<usize> {
        let duties = self.outputs.iter().filter(|o| o.kind.is_duty()).count();
        let mut next = [0, duties];
        (self.outputs.iter())
            .map(|o| {
                let n = &mut next[usize::from(!o.kind.is_duty())];
                *n += 1;
                *n - 1
            })
            .collect()
    }

    /// Units of the outputs in `schematic`; a threshold has that of the signal it is compared with.
    fn output_units(&self) -> Vec<&'static str> {
        let level = |name: &str| {
            let c = (self.comparators.iter())
                .find(|c| matches!(&c.level, Threshold::Output(o) if o == name));
            c.map_or("", |c| {
                let s = c.signal.trim();
                [("v", "V"), ("i", "A"), ("t", "°C")]
                    .into_iter()
                    .find(|(head, _)| argument(s, head).is_some())
                    .map_or("", |x| x.1)
            })
        };
        (self.outputs.iter())
            .map(|o| match o.kind {
                OutputKind::Frequency { .. } => "Hz",
                OutputKind::Level => level(&o.name),
                _ => "1",
            })
            .collect()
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
            let (s, u) = input_signal(schematic, netlist, i)?;
            inputs.push(s);
            units.push(u);
        }
        let (mut outputs, mut drives) = (Vec::new(), Vec::new());
        let mut levels = Vec::new();
        let mut period = None;
        for o in &self.outputs {
            period = period.or(output_period(schematic, o)?);
            match o.kind.drive() {
                None => outputs.push(DutyOutput {
                    gates: o.gates.clone(),
                    initial: o.initial,
                }),
                Some(kind) => {
                    if kind == DriveKind::Level {
                        levels.push((o.name.as_str(), drives.len()));
                    }
                    let mut d = DriveOutput::new(kind, o.gates.clone());
                    d.initial = o.initial;
                    drives.push(d);
                }
            }
        }
        let Some(period) = period else {
            return Err(ControllerError::new(
                "no output: the controller has to set the duty cycle, frequency, phase or state of a switch",
            ));
        };
        let mut comparators = Vec::new();
        for c in &self.comparators {
            let level = match &c.level {
                Threshold::Value(x) => ComparatorLevel::Value(*x),
                Threshold::Output(name) => {
                    let k = levels.iter().find(|l| l.0 == name).ok_or_else(|| {
                        ControllerError::new(format!(
                            "comparator {}: there is no output \"{name}\" of the kind level",
                            c.name
                        ))
                    })?;
                    ComparatorLevel::Output(k.1)
                }
            };
            let signal = comparator_signal(schematic, netlist, c)?.0;
            let mut x = Comparator::new(signal, level, c.edge);
            x.slope = c.slope;
            comparators.push(x);
        }
        let t_sample = self.t_sample.unwrap_or(period);
        let mut l = ControlLoop::new(t_sample);
        l.t_offset = self.t_offset;
        l.t_delay = self.t_delay.unwrap_or(t_sample);
        l.inputs = inputs;
        l.outputs = outputs;
        l.drives = drives;
        l.comparators = comparators;
        l.t_comparator = self.t_comparator;
        l.validate(&netlist.circuit).map_err(loop_error)?;
        Ok((l, units))
    }
}

/// An error of the core about the loop, without its prefix.
fn loop_error(e: jouleon_core::Error) -> ControllerError {
    ControllerError::new(match e {
        jouleon_core::Error::InvalidParameter(m) => {
            m.trim_start_matches("control loop: ").to_string()
        }
        other => other.to_string(),
    })
}

/// Checks only the times of `l`, which has no outputs yet: the core checks them first, and that
/// an output is missing is not reported here.
fn loop_times(l: &ControlLoop, n: &SchematicNetlist) -> Result<(), ControllerError> {
    match l.validate(&n.circuit).map_err(loop_error) {
        Err(e) if !e.message.starts_with("no output") => Err(e),
        _ => Ok(()),
    }
}

/// The signal of an input, and its unit.
fn input_signal(
    s: &Schematic,
    n: &SchematicNetlist,
    i: &ControllerInput,
) -> Result<(ControlSignal, &'static str), ControllerError> {
    parse_signal(s, n, &i.signal)
        .map_err(|m| ControllerError::new(format!("input {}: {m}", i.name)))
}

/// The signal of a comparator, and its unit.
fn comparator_signal(
    s: &Schematic,
    n: &SchematicNetlist,
    c: &ControllerComparator,
) -> Result<(ControlSignal, &'static str), ControllerError> {
    parse_signal(s, n, &c.signal)
        .map_err(|m| ControllerError::new(format!("comparator {}: {m}", c.name)))
}

/// Checks the switches of an output; the PWM period of the first one in s, `None` for a threshold.
fn output_period(
    schematic: &Schematic,
    o: &ControllerOutput,
) -> Result<Option<f64>, ControllerError> {
    if o.kind == OutputKind::Level {
        return match o.gates.is_empty() {
            true => Ok(None),
            false => Err(ControllerError::new(format!(
                "output {}: a threshold sets no switch",
                o.name
            ))),
        };
    }
    let mut period = None;
    for g in &o.gates {
        let pwm = (schematic.symbols.iter())
            .position(|s| s.name == *g)
            .and_then(|k| free_gate(schematic, k))
            .ok_or_else(|| {
                ControllerError::new(format!(
                    "output {}: {g} is not a switch whose gate can be set (an ideal \
                     synchronous rectifier and a gate with sine modulation cannot)",
                    o.name
                ))
            })?;
        period = period.or(Some(pwm.period()));
    }
    if period.is_none() {
        return Err(ControllerError::new(format!(
            "output {}: choose at least one switch",
            o.name
        )));
    }
    Ok(period)
}

/// The text between the brackets of `head(…)`.
fn argument<'a>(t: &'a str, head: &str) -> Option<&'a str> {
    t.get(..head.len())
        .filter(|h| h.eq_ignore_ascii_case(head))
        .and_then(|_| t[head.len()..].trim_start().strip_prefix('('))
        .and_then(|r| r.strip_suffix(')'))
        .map(str::trim)
}

/// `v(a)`, `v(a, b)`, `i(name)` or `t(name)` as a signal of the core, and its unit.
pub(crate) fn parse_signal(
    s: &Schematic,
    n: &SchematicNetlist,
    text: &str,
) -> Result<(ControlSignal, &'static str), String> {
    let t = text.trim();
    let inner = |head: &str| argument(t, head);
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
    if let Some(name) = inner("t") {
        if !measured_devices(s).iter().any(|d| d == name) {
            return Err(format!(
                "there is no semiconductor \"{name}\" with a library part and no resistor of this name with a \
                 symbol for its heat, which a temperature needs"
            ));
        }
        return Ok((
            ControlSignal::JunctionTemperature {
                device: name.into(),
            },
            "°C",
        ));
    }
    Err(format!(
        "\"{t}\" is no signal; write v(net), v(net, net), i(element) or t(semiconductor)"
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
        .register_global_module(BasicIteratorPackage::new().as_shared_module());
    e.set_max_operations(MAX_OPERATIONS)
        .set_max_call_levels(5)
        .set_max_expr_depths(48, 32)
        .set_max_variables(64)
        .set_max_functions(64)
        .set_max_string_size(1_000)
        .set_max_array_size(MAX_VALUES)
        .set_max_map_size(200)
        .set_strict_variables(true)
        .set_fail_on_invalid_map_property(true)
        .set_allow_anonymous_fn(false)
        .disable_symbol("Fn")
        .disable_symbol("eval")
        .on_print(|_| {})
        .on_debug(|_, _, _| {});
    // Called whenever a variable is read, changed or indexed. Rhai marks it as an interface that
    // may change, hence the exact version in Cargo.lock and `a_hostile_script_is_stopped`.
    #[allow(deprecated)]
    e.on_var(|name, _, context| {
        if let Some(value) = context.scope().get(name) {
            check_value(value)?;
        }
        Ok(None)
    });
    register_arrays(&mut e);
    // Rhai writes an array or map as text by recursion. A script function called on an array has it
    // as its `this`, which the check of variables does not see, so it may be nested deeply there.
    for name in ["to_string", "to_debug", "print", "debug"] {
        const NO_TEXT: &str = "an array or map cannot be made a text; take its values";
        e.register_fn(name, |_: &mut Array| -> RhaiResult<ImmutableString> {
            Err(NO_TEXT.into())
        })
        .register_fn(name, |_: &mut Map| -> RhaiResult<ImmutableString> {
            Err(NO_TEXT.into())
        });
    }
    State::register(&mut e);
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

/// Takes the size of `x` from `left`; an error if it does not suffice, `x` is nested too deep or
/// holds something that is no data.
fn take_size(x: &Dynamic, depth: usize, left: &mut usize) -> Result<(), &'static str> {
    let mut take = |n: usize| {
        *left = left.checked_sub(n).ok_or("a value is too large")?;
        Ok(())
    };
    let inner = depth > 0 && (x.is_array() || x.is_map());
    take(if inner { 8 } else { 1 })?;
    if depth > MAX_DEPTH {
        return Err("arrays and maps are nested too deep");
    }
    if let Some(a) = x.read_lock::<Array>() {
        a.iter().try_for_each(|v| take_size(v, depth + 1, left))
    } else if let Some(m) = x.read_lock::<Map>() {
        m.iter().try_for_each(|(k, v)| {
            *left = left
                .checked_sub(k.len() / 16)
                .ok_or("a value is too large")?;
            take_size(v, depth + 1, left)
        })
    } else if let Some(s) = x.read_lock::<ImmutableString>() {
        take(s.len() / 16)
    } else if number(x).is_some()
        || x.is_unit()
        || x.is_char()
        || x.is::<std::ops::Range<INT>>()
        || x.is::<std::ops::RangeInclusive<INT>>()
    {
        Ok(())
    } else {
        Err("a variable can hold numbers, texts, arrays and maps only")
    }
}

/// Checks one value of a script against [`MAX_VALUES`] and the nesting limit.
fn check_value(x: &Dynamic) -> RhaiResult<()> {
    let mut left = MAX_VALUES;
    take_size(x, 0, &mut left).map_err(Into::into)
}

/// The array functions of a script; the work of each is at most of the order of the array.
fn register_arrays(e: &mut Engine) {
    fn at(a: &Array, i: INT, end: usize) -> RhaiResult<usize> {
        usize::try_from(i)
            .ok()
            .filter(|i| *i < end)
            .ok_or_else(|| format!("index {i} is not in an array of {} values", a.len()).into())
    }
    e.register_get("len", |a: &mut Array| a.len() as INT)
        .register_fn("len", |a: &mut Array| a.len() as INT)
        .register_fn("push", |a: &mut Array, x: Dynamic| a.push(x))
        .register_fn("pop", |a: &mut Array| a.pop().unwrap_or_default())
        .register_fn("shift", |a: &mut Array| {
            if a.is_empty() {
                Dynamic::UNIT
            } else {
                a.remove(0)
            }
        })
        .register_fn("clear", |a: &mut Array| a.clear())
        .register_fn(
            "insert",
            |a: &mut Array, i: INT, x: Dynamic| -> RhaiResult<()> {
                let i = at(a, i, a.len() + 1)?;
                a.insert(i, x);
                Ok(())
            },
        )
        .register_fn("remove", |a: &mut Array, i: INT| -> RhaiResult<Dynamic> {
            let i = at(a, i, a.len())?;
            Ok(a.remove(i))
        })
        .register_fn("zeros", |n: INT| -> RhaiResult<Array> {
            match usize::try_from(n) {
                Ok(n) if n < MAX_VALUES => Ok(vec![Dynamic::from_float(0.0); n]),
                _ => Err(format!("zeros needs a number from 0 to {}", MAX_VALUES - 1).into()),
            }
        });
}

/// What a script keeps from sample to sample, its `this`: named values.
///
/// A type of its own instead of a map, because Rhai does not report changes of `this`: here every
/// change ends in [`State::set`], which checks it. It is bound read-only, so that a script can
/// change the entries but not put something else in its place, and it is no data for
/// [`take_size`], so that there are no copies of it in variables. The entries are shared by
/// clones, because `[this, this, …]` would multiply them otherwise.
#[derive(Clone, Default)]
struct State(Rc<Map>);

impl State {
    fn register(e: &mut Engine) {
        e.register_type_with_name::<State>("state")
            .register_indexer_get(|s: &mut State, name: ImmutableString| s.get(&name))
            .register_fn("contains", |m: &mut Map, name: ImmutableString| {
                m.contains_key(name.as_str())
            })
            .register_fn("contains", |s: &mut State, name: ImmutableString| {
                s.0.contains_key(name.as_str())
            });
        FuncRegistration::new_index_setter()
            .with_purity(true)
            .register_into_engine(
                e,
                |s: &mut State, name: ImmutableString, x: Dynamic| -> RhaiResult<()> {
                    s.set(&name, x)
                },
            );
    }

    fn get(&self, name: &str) -> RhaiResult<Dynamic> {
        self.0.get(name).cloned().ok_or_else(|| {
            EvalAltResult::ErrorPropertyNotFound(name.to_string(), Position::NONE).into()
        })
    }

    fn set(&mut self, name: &str, x: Dynamic) -> RhaiResult<()> {
        check_value(&x)?;
        Rc::make_mut(&mut self.0).insert(name.into(), x);
        let mut left = MAX_STATE;
        for (k, x) in self.0.iter() {
            left = left.saturating_sub(k.len() / 16);
            take_size(x, 0, &mut left).map_err(|_| "the state (this) is too large")?;
        }
        Ok(())
    }

    /// The start state from the result of `init`.
    fn from_map(m: Map) -> RhaiResult<Self> {
        let mut s = State::default();
        for (k, x) in m {
            s.set(&k, x)?;
        }
        Ok(s)
    }
}

/// Compiles `script` and checks that it has the functions.
fn compile(script: &str) -> Result<(Engine, AST, bool), ControllerError> {
    let mut engine = engine();
    let ast = engine.compile(script).map_err(|e| {
        let message = match e.err_type() {
            ParseErrorType::ExprTooDeep => {
                "this expression is too long or nested too deep; split it up, and write a \
                     long chain of else if as a switch"
                    .to_string()
            }
            other => other.to_string(),
        };
        ControllerError::at(message, e.position())
    })?;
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
    // The editor checks after every key, so this has a small limit of its own.
    let outside = || {
        ControllerError::new(
            "a function does not see code outside it; put that into init(p) or control(m, p)",
        )
    };
    engine.set_max_operations(MAX_OPERATIONS_OUTSIDE);
    let mut scope = Scope::new();
    let rest = engine
        .eval_ast_with_scope::<Dynamic>(&mut scope, &ast)
        .map_err(|e| match *e {
            EvalAltResult::ErrorTooManyOperations(_) => outside(),
            _ => runtime_error(&e),
        })?;
    if !(scope.is_empty() && rest.is_unit()) {
        return Err(outside());
    }
    engine.set_max_operations(MAX_OPERATIONS);
    Ok((engine, ast, !init.is_empty()))
}

/// Message and place of a run-time error, at the innermost call.
fn runtime_error(e: &EvalAltResult) -> ControllerError {
    let mut inner = e;
    // Rhai reports the size limits without a place: then the innermost call around it counts.
    let mut place = Position::NONE;
    while let EvalAltResult::ErrorInFunctionCall(_, _, cause, at) = inner {
        if !at.is_none() {
            place = *at;
        }
        inner = cause;
    }
    if !inner.position().is_none() {
        place = inner.position();
    }
    let message = match inner {
        EvalAltResult::ErrorTooManyOperations(_) => {
            "the script runs too long (endless loop?)".to_string()
        }
        EvalAltResult::ErrorPropertyNotFound(name, _) => {
            format!("there is no value \"{name}\"")
        }
        EvalAltResult::ErrorRuntime(v, _) => v.to_string(),
        // Rhai counts everything inside an array or map that is built in one expression.
        EvalAltResult::ErrorDataTooLarge(..) => format!(
            "a value is too large (at most {MAX_VALUES} entries in one expression); \
             fill a large memory in several steps"
        ),
        other => {
            // The text of Rhai ends with the position, which is reported separately.
            let mut bare = other.to_string();
            if let Some(at) = bare.rfind(" (line ") {
                bare.truncate(at);
            }
            bare
        }
    };
    ControllerError::at(message, place)
}

/// The controller of one run, ready to be started (once per simulation, as the electro-thermal
/// coupling simulates several times).
pub(crate) struct ScriptController {
    control: ControlLoop,
    units: Vec<&'static str>,
    names_in: Vec<String>,
    names_out: Vec<String>,
    units_out: Vec<&'static str>,
    /// Place of each output in the values of the core.
    places: Vec<usize>,
    /// Names of the comparators.
    names_event: Vec<ImmutableString>,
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
    events: Vec<Option<usize>>,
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
            units_out: c.output_units(),
            places: c.places(),
            names_event: c
                .comparators
                .iter()
                .map(|k| k.name.as_str().into())
                .collect(),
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
        self.run_with(error, |(control, script)| {
            let r = circuit.switching_transient_controlled(opts, x0, control, script, observer)?;
            Ok((r.waveforms, r.trace))
        })
    }

    /// One simulation by `simulate` with a fresh state of the script, as [`Self::run`].
    pub(crate) fn run_with<T>(
        &self,
        error: &RefCell<Option<ControllerError>>,
        simulate: impl FnOnce(
            (&ControlLoop, &mut dyn Controller),
        ) -> jouleon_core::Result<(T, ControlTrace)>,
    ) -> jouleon_core::Result<(T, ControllerTrace)> {
        let mut run = self.start(error)?;
        let (r, trace) = simulate((&self.control, &mut run))?;
        Ok((r, run.trace(trace)))
    }

    /// The result of `simulate` with a fresh state of the script, without a record of it.
    pub(crate) fn measure<T>(
        &self,
        error: &RefCell<Option<ControllerError>>,
        simulate: impl FnOnce((&ControlLoop, &mut dyn Controller)) -> jouleon_core::Result<T>,
    ) -> jouleon_core::Result<T> {
        simulate((&self.control, &mut self.start(error)?))
    }

    /// Place of output `k` of the project in the values of the core.
    pub(crate) fn place(&self, k: usize) -> usize {
        self.places[k]
    }

    /// Starts a run: calls `init`.
    fn start<'a>(
        &'a self,
        error: &'a RefCell<Option<ControllerError>>,
    ) -> jouleon_core::Result<ScriptRun<'a>> {
        let mut state = State::default();
        if self.has_init {
            let r = self.engine.call_fn_with_options::<Dynamic>(
                CallFnOptions::new().eval_ast(false),
                &mut Scope::new(),
                &self.ast,
                INIT,
                (self.parameters.clone(),),
            );
            state = match r {
                Ok(s) => match s.try_cast::<Map>() {
                    Some(m) => State::from_map(m).map_err(|e| fail(error, runtime_error(&e)))?,
                    None => {
                        return Err(fail(
                            error,
                            ControllerError::new(
                                "init(p) must return a map, e.g. #{ integral: 0.0 }",
                            ),
                        ))
                    }
                },
                Err(e) => return Err(fail(error, runtime_error(&e))),
            };
        }
        Ok(ScriptRun {
            c: self,
            state: Dynamic::from(state).into_read_only(),
            signals: Vec::new(),
            events: Vec::new(),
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

/// Largest number of steps after the start that [`controller_steps`] evaluates (count).
const MAX_STEPS: usize = 16;

/// Shortest time between two steps that are evaluated separately, in sampling periods (count): too
/// few samples say nothing about overshoot and settling.
const SEPARATE_SAMPLES: f64 = 4.0;

/// A source or switch that repeats faster than this many sampling periods is part of the
/// operation of the circuit and not a step (count).
const SLOW_SAMPLES: f64 = 20.0;

/// Half the width of the band in which a controlled value counts as settled, relative to its set
/// point (dimensionless).
const SETTLING_BAND: f64 = 0.01;

/// How a controlled value answered one step in the circuit.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ControllerStep {
    /// Time of the step in s; 0 is the start of the run.
    pub t: f64,
    /// End of the evaluation in s: the next step or the end of the run.
    pub t_end: f64,
    /// What stepped: names of the symbols; empty for the start of the run.
    pub symbols: Vec<String>,
    /// Name of the controlled input.
    pub input: String,
    /// SI unit of the input, of `reference`, `band` and the values in `figures`.
    pub unit: String,
    /// Set point.
    pub reference: f64,
    /// Half the width of the band for the settling time: 1 % of the set point.
    pub band: f64,
    /// Overshoot, undershoot, settling time and remaining error, from the samples of the
    /// controller.
    pub figures: StepFigures,
}

/// Times in s after 0 and before `t_stop` at which the symbol changes the circuit abruptly, the
/// first ones: enough for [`MAX_STEPS`] and the end of the last one, also when both edges of a short
/// pulse count as one step; none for a symbol that switches or repeats faster than `slowest` (s).
fn step_times(data: &SymbolData, slowest: f64, t_stop: f64) -> Vec<f64> {
    let waveform = |w: &Waveform| match w {
        Waveform::Step { v0, v1, t0 } if v0 != v1 => vec![*t0],
        Waveform::Pulse {
            v_low,
            v_high,
            delay,
            width,
            period,
        } if v_low != v_high && *width >= *period => vec![*delay],
        Waveform::Pulse {
            v_low,
            v_high,
            delay,
            width,
            period,
        } if v_low != v_high && *width > 0.0 && *period >= slowest => (0..=MAX_STEPS)
            .flat_map(|k| {
                let start = delay + k as f64 * period;
                [start, start + width]
            })
            .collect(),
        // A jump is written as two points that are close together.
        Waveform::Pwl { points } => points
            .windows(2)
            .filter(|w| w[0].1 != w[1].1 && w[1].0 - w[0].0 < 0.05 * slowest)
            .map(|w| w[0].0)
            .collect(),
        _ => Vec::new(),
    };
    let mut times = match data {
        SymbolData::VoltageSource { waveform: w } | SymbolData::CurrentSource { waveform: w } => {
            waveform(w)
        }
        SymbolData::Switch { gate, .. }
        | SymbolData::Igbt { gate, .. }
        | SymbolData::Mosfet { gate, .. }
            if gate.sine.is_none() && gate.period() >= slowest =>
        {
            (0..=MAX_STEPS)
                .flat_map(|k| {
                    let start = (gate.phase + k as f64 - 1.0) * gate.period();
                    [start, start + gate.duty * gate.period()]
                })
                .collect()
        }
        _ => Vec::new(),
    };
    times.retain(|t| *t > 0.0 && *t < t_stop);
    times.sort_by(f64::total_cmp);
    times.truncate(2 * (MAX_STEPS + 1));
    times
}

/// The set point of an input: the parameter `<x>_ref` of the script for an input `<x>` or
/// `<x>_out`, as in the templates (`v_ref` for `v_out`).
fn set_point(controller: &CircuitController, input: &str) -> Option<f64> {
    let named = |n: &str| {
        let n = format!("{n}_ref");
        controller
            .parameters
            .iter()
            .find(|p| p.name == n)
            .map(|p| p.value)
    };
    named(input).or_else(|| named(input.strip_suffix("_out")?))
}

/// Overshoot, undershoot and settling time of the controlled values in a finished run `trace` of
/// `schematic` with `controller`, after the start and after every step of a source or of a slow
/// switch that the controller does not set (a load step), the first 16 steps. Steps that follow each
/// other within four sampling periods count as one, at the time of the first and with the names of
/// all; one so close to the start belongs to the start, without a name. Only inputs with a set
/// point count: a parameter `<x>_ref` of the script for the input `<x>` or `<x>_out`
/// (`v_ref` for `v_out`). The figures are those of [`jouleon_core::circuit::step_response`].
pub fn controller_steps(
    schematic: &Schematic,
    controller: &CircuitController,
    trace: &ControllerTrace,
) -> Vec<ControllerStep> {
    let Some(&last) = trace.times.last() else {
        return Vec::new();
    };
    let samples: Vec<f64> = (trace.times.iter().zip(&trace.events))
        .filter(|(_, e)| e.is_none())
        .map(|(t, _)| *t)
        .collect();
    let t_sample = match samples.as_slice() {
        [first, .., last] => (last - first) / (samples.len() - 1) as f64,
        _ => 0.0,
    };
    let mut changes: Vec<(f64, &str)> = Vec::new();
    for s in &schematic.symbols {
        if !controller.outputs.iter().any(|o| o.gates.contains(&s.name)) {
            let times = step_times(&s.data, SLOW_SAMPLES * t_sample, last);
            changes.extend(times.into_iter().map(|t| (t, s.name.as_str())));
        }
    }
    changes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut steps: Vec<(f64, Vec<String>)> = vec![(0.0, Vec::new())];
    for (t, name) in changes {
        match steps.last_mut() {
            Some((t_0, names)) if t - *t_0 < SEPARATE_SAMPLES * t_sample => {
                if *t_0 > 0.0 && !names.iter().any(|n| n == name) {
                    names.push(name.into());
                }
            }
            _ => steps.push((t, vec![name.into()])),
        }
    }
    // The step after the last evaluated one still ends it.
    let ends: Vec<f64> = steps.iter().skip(1).map(|s| s.0).chain([last]).collect();
    steps.truncate(MAX_STEPS + 1);
    let mut out = Vec::new();
    for input in &trace.inputs {
        let Some(reference) = set_point(controller, &input.name).filter(|r| *r != 0.0) else {
            continue;
        };
        let band = SETTLING_BAND * reference.abs();
        for ((t, symbols), &t_end) in steps.iter().zip(&ends) {
            let window = StepWindow {
                t_step: *t,
                t_end: Some(t_end),
                reference,
                band,
            };
            // Too few samples between two steps: nothing to say about this one.
            if let Ok(figures) = step_response(&trace.times, &input.values, &window) {
                out.push(ControllerStep {
                    t: *t,
                    t_end,
                    symbols: symbols.clone(),
                    input: input.name.clone(),
                    unit: input.unit.clone(),
                    reference,
                    band,
                    figures,
                });
            }
        }
    }
    out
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
        let event = s.event.map(|k| self.c.names_event[k].clone());
        // An input of this name, possible without comparators, keeps its value.
        m.entry("event".into())
            .or_insert_with(|| event.unwrap_or_default().into());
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
        for (&place, name) in self.c.places.iter().zip(names) {
            let x = map
                .get(name.as_str())
                .and_then(number)
                .ok_or_else(|| bad(format!("control(m, p) returned no number \"{name}\"")))?;
            duty[place] = finite(name, x).map_err(bad)?;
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
                &self.c.units_out,
                self.c.places.iter().map(|&k| t.duties[k].clone()).collect(),
            ),
            events: self.events,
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
        self.events.push(s.event);
        self.call(s, duty).map_err(|e| fail(self.error, e))
    }
}
