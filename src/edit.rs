//! Editing a project by (parameter, value) pairs: the one place where the assistant's app
//! actions and the typed commands of the app change a project (jouleon/jouleon#380).
//!
//! [`editable_parameters`] lists what can be changed in a project, with the current value, SI
//! unit and range; [`apply_edits`] applies a list of [`Edit`]s to a copy of the project and
//! reports every value that changed, including side effects (giving the inductance of a buck
//! clears its ripple current). Nothing is calculated here: ranges are those of the template
//! registry ([`crate::registry`]), and `jouleon-core` checks the physics when the project is
//! evaluated.
//!
//! # Parameter keys
//!
//! | Key | Meaning |
//! |---|---|
//! | `v_in`, `f_sw`, `direction`, … | operating-point field of the template ([`crate::TemplateParameter::key`]) |
//! | `t_ambient` | ambient temperature in °C |
//! | `r_case_ambient`, `r_case_ambient.<part>` | case to ambient in K/W, of every device or of one placement (own thermal paths) |
//! | `r_sink_ambient` | heat sink to ambient in K/W (shared heat sink) |
//! | `r_case_sink`, `r_case_sink.<part>` | case to heat sink in K/W (shared heat sink) |
//! | `high_side`, `primary`, `primary.a_upper`, … | library id of the part of a role, or of one position of it |
//! | `turns`, `gap` | turns and air gap in m of the filter inductor (the gap needs its design inputs) |
//! | `mode`, `c_out`, `f_out` | simulation mode, and the inputs that modes 2 and 3 need |
//! | `esr` | series resistance of the output capacitor in Ω, its loss counts in every mode |
//! | `name` | project name |
//! | `R1.r`, `V1.value`, `Q1.part`, … | parameter of a symbol of an own circuit ([`crate::schematic::symbol_parameters`]), library id of its part |
//! | `C1.esr`, `C1.esl`, `L1.c_par`, `Q1.c_case` | parasitic of a symbol for the EMC analysis ([`crate::schematic::parasitic_parameters`]), 0: none |
//! | `t_j` | fixed junction temperature in °C of an own circuit |
//! | `mode`, `t_stop`, `h_max`, `period` | analysis of an own circuit, its times in s |
//! | `junction_over_time` | transient of an own circuit with junction temperatures over time: `none`, or their start `ambient`, `steady_state` or `temperature` |
//! | `t_j_start`, `t_j_update_interval`, `c_sink` | its start temperature in °C, update interval of the on-state values in s and heat capacity of the shared heat sink in J/K; each switches it on; all of them select the transient |
//! | `controller` | controller of an own circuit: `none`, `on`, `off`; `pi` and `pid` put in a ready-made one ([`crate::new_controller`]); `tune_pi` and `tune_pid` make sure that there is one for new gains ([`crate::tunable_controller`]) |
//! | `controller.script` | its Rhai script ([`crate::CircuitController`]) |
//! | `controller.inputs`, `controller.outputs` | its connections as text: `v_out = v(out), i_l = i(L1)` and `duty = S1 + S2` |
//! | `controller.t_sample`, `controller.t_offset`, `controller.t_delay` | its sampling period, first sample and delay in s |
//! | `controller.<name>` | a parameter of the script; a new name adds one |
//!
//! `controller` acts before the other edits of a call, so one call can put in a controller and
//! set its values. Switching it on also selects the transient analysis, the only one it runs in.
//!
//! A name is matched first exactly, then without regard to case, underscores and other
//! punctuation, also against the formula symbol (`V_in`, `ΔI_L`) and the parameter names of
//! sweeps and optimizer (`switching_frequency`). A name that fits several parameters is refused.

use serde::{Deserialize, Serialize};

use jouleon_core::circuit::ComparatorEdge;
use jouleon_library::datasheet::LibraryRecord;
use jouleon_library::Library;

use crate::schematic::{
    parasitic_parameter, parasitic_parameter_unit, parasitic_parameters, set_parasitic_parameter,
    set_symbol_parameter, symbol_parameter, symbol_parameter_unit, symbol_parameters, Schematic,
    Severity,
};
use crate::workspace::format_quantity;
use crate::{
    controller_gates, new_controller, set_parameter, set_template_choice, set_template_value,
    template_choice, template_default_project, template_parts, template_value, tunable_controller,
    CircuitAnalysis, CircuitAnalysisMode, CircuitController, ControllerComparator, ControllerInput,
    ControllerOutput, ControllerParameter, ControllerTemplate, IoError, JunctionCase,
    JunctionStart, OutputKind, PartKind, Project, ProjectDocument, ProjectParameter, Simulation,
    SimulationMode, Study, TemplateTopology, ThermalSetup, Threshold, UnitSystem,
};

/// Largest number of edits of one [`apply_edits`] call (count).
pub const MAX_EDITS: usize = 64;

/// Values of the parameter `junction_over_time`.
const JUNCTION_STARTS: [&str; 4] = ["none", "ambient", "steady_state", "temperature"];

/// Absolute zero in °C, the lower bound of every temperature.
const ABSOLUTE_ZERO_C: f64 = -273.15;

/// A value of a project parameter: a number in the parameter's SI unit, or a text (library id,
/// choice, name).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EditValue {
    /// Number in the unit of the parameter ([`EditableParameter::unit`]).
    Number(f64),
    /// Text: a library id, one of [`EditableParameter::choices`], or a free text.
    Text(String),
}

impl EditValue {
    /// The value for display: a number with SI prefix and `unit` (`"400 kHz"`), a dimensionless
    /// one (`"1"`) as it is, a text unchanged, a text of several lines (a script) as its number
    /// of lines.
    pub fn display(&self, unit: &str) -> String {
        match self {
            EditValue::Number(x) if unit == "1" => x.to_string(),
            EditValue::Number(x) => format_quantity(*x, unit),
            EditValue::Text(s) if s.trim_end().contains('\n') => {
                format!("{} lines", s.trim_end().lines().count())
            }
            EditValue::Text(s) => s.clone(),
        }
    }
}

impl From<f64> for EditValue {
    fn from(x: f64) -> Self {
        EditValue::Number(x)
    }
}

impl From<&str> for EditValue {
    fn from(s: &str) -> Self {
        EditValue::Text(s.into())
    }
}

/// One wanted change: `parameter` gets `value`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edit {
    /// Parameter key or another name of the parameter (see the module documentation).
    pub parameter: String,
    /// New value.
    pub value: EditValue,
}

impl Edit {
    /// The change of `parameter` to `value`.
    pub fn new(parameter: impl Into<String>, value: impl Into<EditValue>) -> Self {
        Edit {
            parameter: parameter.into(),
            value: value.into(),
        }
    }
}

/// A parameter of a project that [`apply_edits`] can change.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EditableParameter {
    /// Key (see the module documentation).
    pub key: String,
    /// Formula symbol, language neutral (`"V_in"`); the key where there is none.
    pub symbol: String,
    /// SI unit symbol; `"1"` for a dimensionless number, empty for a text.
    pub unit: &'static str,
    /// Current value; `None` for an optional value that is not set.
    pub value: Option<EditValue>,
    /// Lower bound of the valid range in [`Self::unit`]; `None` for none or a text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// Upper bound of the valid range in [`Self::unit`]; `None` for none or a text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// `true` for a value that is a library id.
    pub is_part: bool,
    /// The allowed texts; empty for a number, a library id or a free text.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<&'static str>,
}

/// One value that [`apply_edits`] changed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppliedEdit {
    /// Key of the parameter ([`EditableParameter::key`]).
    pub parameter: String,
    /// Formula symbol ([`EditableParameter::symbol`]).
    pub symbol: String,
    /// SI unit symbol ([`EditableParameter::unit`]).
    pub unit: &'static str,
    /// Value before; `None`: it was not set.
    pub old: Option<EditValue>,
    /// Value after; `None`: it is not set any more.
    pub new: Option<EditValue>,
}

impl std::fmt::Display for AppliedEdit {
    /// `f_sw: 200 kHz → 400 kHz`; a value that is not set is shown as `–`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let show = |v: &Option<EditValue>| {
            v.as_ref()
                .map_or_else(|| "–".to_string(), |v| v.display(self.unit))
        };
        let (mut old, mut new) = (show(&self.old), show(&self.new));
        if old == new && self.old != self.new {
            // The difference is below the digits of the short form.
            let exact = |v: &Option<EditValue>, short: String| match v {
                Some(EditValue::Number(x)) => format!("{x} {}", self.unit),
                _ => short,
            };
            old = exact(&self.old, old);
            new = exact(&self.new, new);
        }
        write!(f, "{}: {old} → {new}", self.parameter)
    }
}

/// Result of [`apply_edits`].
#[derive(Debug, Clone, PartialEq)]
pub struct EditOutcome {
    /// The changed project.
    pub document: ProjectDocument,
    /// Every value that differs from before, in the order of [`editable_parameters`]; empty if
    /// the project already had the wanted values. A new library part for a device whose
    /// junction-to-case resistance was given in the project ends with `r_th_jc` (K/W) of that
    /// device going to "not set": from then on the part's own Z_th,jc counts.
    pub changes: Vec<AppliedEdit>,
}

/// What an [`Atom`] reads and writes.
#[derive(Debug, Clone, PartialEq)]
enum Target {
    Name,
    /// Operating-point field of a template (number), by registry key.
    Operating(&'static str),
    /// Enum operating-point field of a template, by registry key.
    Choice(&'static str),
    Parameter(ProjectParameter),
    /// Index into the thermal devices (either setup).
    Device(usize),
    /// Part role of a template and the position in it.
    Role(&'static str, usize),
    /// Placement of an own circuit, by [`crate::PartRef::id`].
    Placement(String),
    Mode,
    COut,
    /// `simulation.esr`.
    Esr,
    FOut,
    /// Symbol index and parameter key of an own circuit.
    Symbol(usize, &'static str),
    /// Symbol index and key of a parasitic.
    Parasitic(usize, &'static str),
    FixedJunction,
    /// Analysis of an own circuit: mode, or a time by its key.
    CircuitMode,
    CircuitTime(&'static str),
    /// Start of the temperatures over time, or one of its numbers by key.
    JunctionStart,
    JunctionNumber(&'static str),
    Controller(ControllerTarget),
}

/// A value of the controller of an own circuit.
#[derive(Debug, Clone, PartialEq)]
enum ControllerTarget {
    /// None, on, off, or a template.
    State,
    Script,
    Inputs,
    Outputs,
    Comparators,
    ComparatorDelay,
    Sample,
    Offset,
    Delay,
    /// Script parameter by name; it need not exist yet.
    Parameter(String),
}

/// One value of the project. Values that are usually set together (all devices of a role) share
/// a `group`.
#[derive(Debug, Clone)]
struct Atom {
    group: String,
    key: String,
    symbol: String,
    unit: &'static str,
    range: Range,
    choices: Vec<&'static str>,
    /// Other names (sweep parameter names).
    alias: Option<&'static str>,
    value: Option<EditValue>,
    target: Target,
}

/// Bounds with "bound itself is valid".
#[derive(Debug, Clone, Copy)]
struct Range {
    min: f64,
    min_inclusive: bool,
    max: f64,
    max_inclusive: bool,
}

const ANY: Range = Range {
    min: f64::NEG_INFINITY,
    min_inclusive: false,
    max: f64::INFINITY,
    max_inclusive: false,
};
const NON_NEGATIVE: Range = Range {
    min: 0.0,
    min_inclusive: true,
    ..ANY
};
const POSITIVE: Range = Range { min: 0.0, ..ANY };
/// Up to 1000 °C: above every semiconductor junction and coolant, so more is a typing error.
const TEMPERATURE: Range = Range {
    min: ABSOLUTE_ZERO_C,
    max: 1000.0,
    max_inclusive: true,
    ..ANY
};
/// Air gap of a core in m: up to 0.1 m, so that `gap 1` (meant in mm) is refused.
const AIR_GAP: Range = Range {
    max: 0.1,
    max_inclusive: true,
    ..NON_NEGATIVE
};

impl Range {
    fn check(&self, key: &str, unit: &str, x: f64) -> Result<(), IoError> {
        let unit = if unit == "1" { "" } else { unit };
        if !x.is_finite() {
            return Err(IoError::Invalid(format!("{key} = {x} is not finite")));
        }
        let bad = |rule: &str, bound: f64| {
            Err(IoError::Invalid(
                format!("{key} = {x} {unit} must be {rule} {bound} {unit}")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            ))
        };
        if self.min_inclusive && x < self.min {
            return bad("at least", self.min);
        }
        if !self.min_inclusive && x <= self.min {
            return bad("greater than", self.min);
        }
        if self.max_inclusive && x > self.max {
            return bad("at most", self.max);
        }
        if !self.max_inclusive && x >= self.max {
            return bad("less than", self.max);
        }
        Ok(())
    }
}

impl Atom {
    fn number(key: &str, unit: &'static str, range: Range, value: Option<f64>, t: Target) -> Self {
        Atom {
            group: key.into(),
            key: key.into(),
            symbol: key.into(),
            unit,
            range,
            choices: Vec::new(),
            alias: None,
            value: value.map(EditValue::Number),
            target: t,
        }
    }

    fn text(key: &str, value: Option<String>, t: Target) -> Self {
        Atom {
            value: value.map(EditValue::Text),
            ..Atom::number(key, "", ANY, None, t)
        }
    }

    fn is_text(&self) -> bool {
        self.unit.is_empty()
    }

    fn is_part(&self) -> bool {
        matches!(self.target, Target::Role(..) | Target::Placement(_))
    }
}

const MODES: [(SimulationMode, &str); 3] = [
    (SimulationMode::Analytic, "analytic"),
    (SimulationMode::Switching, "switching"),
    (SimulationMode::Shooting, "shooting"),
];

const CIRCUIT_MODES: [(CircuitAnalysisMode, &str); 3] = [
    (CircuitAnalysisMode::Transient, "transient"),
    (CircuitAnalysisMode::PeriodicShooting, "periodic_shooting"),
    (
        CircuitAnalysisMode::PeriodicBruteForce,
        "periodic_brute_force",
    ),
];

fn mode_name(mode: SimulationMode) -> &'static str {
    MODES
        .iter()
        .find(|(m, _)| *m == mode)
        .map_or("analytic", |(_, n)| n)
}

/// Every single value of the project, in the order of the project form.
fn atoms(project: &Project) -> Vec<Atom> {
    let mut out = vec![Atom::text("name", Some(project.name.clone()), Target::Name)];
    if let Some(t) = TemplateTopology::of(&project.study) {
        template_atoms(project, t, &mut out);
    }
    if let Study::Circuit {
        schematic,
        junction_temperature,
        analysis,
    } = &project.study
    {
        for (i, s) in schematic.symbols.iter().enumerate() {
            if s.name.is_empty() {
                continue;
            }
            for key in symbol_parameters(s) {
                out.push(Atom::number(
                    &format!("{}.{key}", s.name),
                    symbol_parameter_unit(s, key),
                    ANY,
                    symbol_parameter(s, key),
                    Target::Symbol(i, key),
                ));
            }
            for key in parasitic_parameters(s.kind()) {
                out.push(Atom::number(
                    &format!("{}.{key}", s.name),
                    parasitic_parameter_unit(key),
                    ANY,
                    Some(parasitic_parameter(s, key).unwrap_or(0.0)),
                    Target::Parasitic(i, key),
                ));
            }
            if let Some(part) = s.part.as_deref().and_then(|id| project.part(id)) {
                out.push(Atom::text(
                    &format!("{}.part", s.name),
                    Some(part.library_id.clone()),
                    Target::Placement(part.id.clone()),
                ));
            }
        }
        out.push(Atom::number(
            "t_j",
            "°C",
            TEMPERATURE,
            *junction_temperature,
            Target::FixedJunction,
        ));
        analysis_atoms(analysis, &mut out);
    }
    thermal_atoms(&project.thermal, &mut out);
    if let Study::Circuit { analysis, .. } = &project.study {
        // Last, because only these values come and go with an edit ([`changes`]).
        controller_atoms(analysis.controller.as_ref(), &mut out);
    }
    out
}

fn analysis_atoms(a: &CircuitAnalysis, out: &mut Vec<Atom>) {
    let mode = CIRCUIT_MODES
        .iter()
        .find(|(m, _)| *m == a.mode)
        .map(|(_, n)| n.to_string());
    out.push(Atom {
        choices: CIRCUIT_MODES.iter().map(|(_, n)| *n).collect(),
        ..Atom::text("mode", mode, Target::CircuitMode)
    });
    for (key, value) in [
        ("t_stop", Some(a.t_stop)),
        ("h_max", Some(a.h_max)),
        ("period", a.period),
    ] {
        out.push(Atom::number(
            key,
            "s",
            POSITIVE,
            value,
            Target::CircuitTime(key),
        ));
    }
    let j = a.junction_over_time;
    let start = match j.map(|j| j.start) {
        None => "none",
        Some(JunctionStart::Ambient) => "ambient",
        Some(JunctionStart::SteadyState) => "steady_state",
        Some(JunctionStart::Temperature { .. }) => "temperature",
    };
    out.push(Atom {
        choices: JUNCTION_STARTS.to_vec(),
        ..Atom::text(
            "junction_over_time",
            Some(start.into()),
            Target::JunctionStart,
        )
    });
    let t = match j.map(|j| j.start) {
        Some(JunctionStart::Temperature { t }) => Some(t),
        _ => None,
    };
    for (key, unit, range, value) in [
        ("t_j_start", "°C", TEMPERATURE, t),
        (
            "t_j_update_interval",
            "s",
            POSITIVE,
            j.and_then(|j| j.update_interval),
        ),
        ("c_sink", "J/K", NON_NEGATIVE, j.and_then(|j| j.c_sink)),
    ] {
        let target = Target::JunctionNumber(key);
        out.push(Atom::number(key, unit, range, value, target));
    }
}

fn controller_atoms(c: Option<&CircuitController>, out: &mut Vec<Atom>) {
    let state = match c {
        None => "none",
        Some(c) if c.enabled => "on",
        Some(_) => "off",
    };
    let mut choices = vec!["none"];
    if c.is_some() {
        choices.extend(["on", "off"]);
    }
    choices.extend(ControllerTemplate::ALL.map(ControllerTemplate::key));
    choices.extend(
        ControllerTemplate::ALL
            .into_iter()
            .filter_map(ControllerTemplate::tune_key),
    );
    let target = Target::Controller;
    out.push(Atom {
        choices,
        ..Atom::text(
            "controller",
            Some(state.into()),
            target(ControllerTarget::State),
        )
    });
    let Some(c) = c else { return };
    let join = |x: Vec<String>| Some(x.join(", "));
    let inputs = c
        .inputs
        .iter()
        .map(|i| format!("{} = {}", i.name, i.signal));
    let outputs = c
        .outputs
        .iter()
        .map(|o| format!("{} = {}", o.name, output_text(o)));
    let comparators = c.comparators.iter().map(comparator_text);
    out.push(Atom::text(
        "controller.inputs",
        join(inputs.collect()),
        target(ControllerTarget::Inputs),
    ));
    out.push(Atom::text(
        "controller.outputs",
        join(outputs.collect()),
        target(ControllerTarget::Outputs),
    ));
    out.push(Atom::text(
        "controller.comparators",
        join(comparators.collect()),
        target(ControllerTarget::Comparators),
    ));
    for (key, range, value, t) in [
        (
            "controller.t_sample",
            POSITIVE,
            c.t_sample,
            ControllerTarget::Sample,
        ),
        (
            "controller.t_offset",
            NON_NEGATIVE,
            Some(c.t_offset),
            ControllerTarget::Offset,
        ),
        (
            "controller.t_delay",
            NON_NEGATIVE,
            c.t_delay,
            ControllerTarget::Delay,
        ),
        (
            "controller.t_comparator",
            NON_NEGATIVE,
            Some(c.t_comparator),
            ControllerTarget::ComparatorDelay,
        ),
    ] {
        out.push(Atom::number(key, "s", range, value, target(t)));
    }
    // A parameter of an older file may have the name of one of the values above, which goes first.
    let own = |name: &str| !matches!(name, "comparators" | "t_comparator");
    for p in c.parameters.iter().filter(|p| own(&p.name)) {
        out.push(controller_parameter(&p.name, Some(p.value)));
    }
    out.push(Atom::text(
        "controller.script",
        Some(c.script.clone()),
        target(ControllerTarget::Script),
    ));
}

/// The unit of a script parameter is the script's business, so it has none here.
fn controller_parameter(name: &str, value: Option<f64>) -> Atom {
    Atom::number(
        &format!("controller.{name}"),
        "1",
        ANY,
        value,
        Target::Controller(ControllerTarget::Parameter(name.into())),
    )
}

fn template_atoms(project: &Project, t: TemplateTopology, out: &mut Vec<Atom>) {
    let study = &project.study;
    for p in t.info().parameters {
        if p.is_choice() {
            out.push(Atom {
                choices: p.choices.iter().map(|c| c.key).collect(),
                ..Atom::text(
                    p.key,
                    template_choice(study, p.key).map(Into::into),
                    Target::Choice(p.key),
                )
            });
            continue;
        }
        out.push(Atom {
            symbol: p.symbol.into(),
            alias: p.parameter.map(ProjectParameter::name),
            ..Atom::number(
                p.key,
                p.unit,
                Range {
                    min: p.min,
                    min_inclusive: p.min_inclusive,
                    max: p.max,
                    max_inclusive: p.max_inclusive,
                },
                template_value(study, p.key),
                // The linked parameters have side effects (ripple or inductance of a buck).
                p.parameter
                    .map_or(Target::Operating(p.key), Target::Parameter),
            )
        });
    }
    for (role, ids) in template_parts(study) {
        let positions = t.info().role(role).map_or(&[][..], |r| r.positions);
        for (i, id) in ids.iter().enumerate() {
            let library_id = project.part(id).map(|p| p.library_id.clone());
            let key = match positions.get(i) {
                Some(p) => format!("{role}.{p}"),
                None => role.to_string(),
            };
            out.push(Atom {
                group: role.into(),
                ..Atom::text(&key, library_id, Target::Role(role, i))
            });
        }
    }
    if let Some(l) = study.inductor() {
        let p = ProjectParameter::Turns;
        out.push(Atom {
            symbol: "N".into(),
            ..Atom::number(
                "turns",
                "1",
                Range {
                    min: 1.0,
                    min_inclusive: true,
                    ..ANY
                },
                Some(f64::from(l.turns)),
                Target::Parameter(p),
            )
        });
        if let Some(d) = &l.design {
            let p = ProjectParameter::AirGap;
            out.push(Atom {
                alias: Some(p.name()),
                ..Atom::number("gap", "m", AIR_GAP, Some(d.gap), Target::Parameter(p))
            });
        }
    }
    out.push(Atom {
        choices: t.info().modes.iter().map(|m| mode_name(*m)).collect(),
        ..Atom::text(
            "mode",
            Some(mode_name(project.simulation.mode).into()),
            Target::Mode,
        )
    });
    match t {
        TemplateTopology::Buck
        | TemplateTopology::HalfBridge
        | TemplateTopology::Boost
        | TemplateTopology::FullBridge
        | TemplateTopology::Flyback
        | TemplateTopology::PushPull => {
            out.push(Atom::number(
                "c_out",
                "F",
                POSITIVE,
                project.simulation.c_out,
                Target::COut,
            ));
            out.push(Atom::number(
                "esr",
                "Ω",
                NON_NEGATIVE,
                project.simulation.esr,
                Target::Esr,
            ));
        }
        TemplateTopology::B6 => out.push(Atom::number(
            "f_out",
            "Hz",
            POSITIVE,
            project.simulation.f_out,
            Target::FOut,
        )),
        _ => {}
    }
}

fn thermal_atoms(thermal: &ThermalSetup, out: &mut Vec<Atom>) {
    let ambient = |t: f64| Atom {
        symbol: "T_amb".into(),
        alias: Some(ProjectParameter::AmbientTemperature.name()),
        ..Atom::number(
            "t_ambient",
            "°C",
            TEMPERATURE,
            Some(t),
            Target::Parameter(ProjectParameter::AmbientTemperature),
        )
    };
    let device = |group: &str, i: usize, part: &str, r: f64| Atom {
        group: group.into(),
        ..Atom::number(
            &format!("{group}.{part}"),
            "K/W",
            NON_NEGATIVE,
            Some(r),
            Target::Device(i),
        )
    };
    match thermal {
        ThermalSetup::PerDevice { t_ambient, devices } => {
            out.push(ambient(*t_ambient));
            for (i, d) in devices.iter().enumerate() {
                out.push(device("r_case_ambient", i, &d.part, d.r_case_ambient));
            }
        }
        ThermalSetup::SharedHeatsink {
            t_ambient,
            r_sink_ambient,
            devices,
        } => {
            out.push(ambient(*t_ambient));
            let p = ProjectParameter::SinkResistance;
            out.push(Atom {
                alias: Some(p.name()),
                ..Atom::number(
                    "r_sink_ambient",
                    "K/W",
                    NON_NEGATIVE,
                    Some(*r_sink_ambient),
                    Target::Parameter(p),
                )
            });
            for (i, d) in devices.iter().enumerate() {
                out.push(device("r_case_sink", i, &d.part, d.r_case_sink));
            }
        }
    }
}

/// `atoms` as consecutive groups.
fn groups(atoms: &[Atom]) -> impl Iterator<Item = &[Atom]> {
    atoms.chunk_by(|a, b| a.group == b.group)
}

fn entry(a: &Atom, key: &str) -> EditableParameter {
    let bound = |x: f64| x.is_finite().then_some(x);
    EditableParameter {
        key: key.into(),
        symbol: if a.symbol == a.key {
            key.into()
        } else {
            a.symbol.clone()
        },
        unit: a.unit,
        value: a.value.clone(),
        min: bound(a.range.min),
        max: bound(a.range.max),
        is_part: a.is_part(),
        choices: a.choices.clone(),
    }
}

/// Every parameter of `project` that [`apply_edits`] can change, in form order. The values of a
/// group (all devices of a role, all case-to-ambient resistances) are one entry with the key of
/// the group while they are equal, else one entry each.
pub fn editable_parameters(project: &Project) -> Vec<EditableParameter> {
    let atoms = atoms(project);
    groups(&atoms)
        .flat_map(|g| {
            if g.iter().all(|a| a.value == g[0].value) {
                vec![entry(&g[0], &g[0].group)]
            } else {
                g.iter().map(|a| entry(a, &a.key)).collect()
            }
        })
        .collect()
}

/// `name` in lower case, with Greek and accented letters of the formula symbols in Latin,
/// without anything but letters and digits.
fn normalized(name: &str) -> String {
    name.chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| match c {
            'δ' | '∆' => Some('d'),
            'î' => Some('i'),
            'φ' | 'ϕ' => Some('p'),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

/// The atoms that `name` means (indices): one, or every atom of a group.
fn resolve(atoms: &[Atom], name: &str) -> Result<Vec<usize>, IoError> {
    let name = name.trim();
    let pick = |test: &dyn Fn(&Atom) -> bool| -> Vec<usize> {
        atoms
            .iter()
            .enumerate()
            .filter(|(_, a)| test(a))
            .map(|(i, _)| i)
            .collect()
    };
    let exact = pick(&|a| a.key == name);
    if !exact.is_empty() {
        return Ok(exact);
    }
    let group = pick(&|a| a.group == name);
    if !group.is_empty() {
        return Ok(group);
    }
    // A symbol of an own circuit stands for its first parameter: `R1` is `R1.r`.
    let first = atoms.iter().position(|a| {
        matches!(a.target, Target::Symbol(..))
            && a.key.rsplit_once('.').is_some_and(|(s, _)| s == name)
    });
    if let Some(i) = first {
        return Ok(vec![i]);
    }
    let n = normalized(name);
    if !n.is_empty() {
        for test in [
            &(|a: &Atom| normalized(&a.key) == n) as &dyn Fn(&Atom) -> bool,
            &|a| normalized(&a.group) == n,
            &|a| normalized(&a.symbol) == n || a.alias.is_some_and(|x| normalized(x) == n),
        ] {
            let hits = pick(test);
            let one_group = hits
                .windows(2)
                .all(|w| atoms[w[0]].group == atoms[w[1]].group);
            if !hits.is_empty() && one_group {
                return Ok(hits);
            }
            if hits.len() > 1 {
                let keys: Vec<&str> = hits.iter().map(|&i| atoms[i].key.as_str()).collect();
                return Err(IoError::Invalid(format!(
                    "\"{name}\" is ambiguous: {}",
                    keys.join(", ")
                )));
            }
        }
    }
    let keys: Vec<&str> = groups(atoms).map(|g| g[0].group.as_str()).collect();
    Err(IoError::Invalid(format!(
        "the project has no parameter \"{name}\"; it has: {}",
        keys.join(", ")
    )))
}

/// A new project from the template `topology` with `edits` applied to its defaults, e.g. for
/// "buck 48 V to 12 V, 20 A". `changes` lists the values that differ from the defaults.
///
/// # Errors
///
/// As [`apply_edits`].
pub fn new_project(
    topology: TemplateTopology,
    edits: &[Edit],
    library: &Library,
) -> Result<EditOutcome, IoError> {
    apply_edits(&template_default_project(topology).into(), edits, library)
}

/// A new own-circuit project from a SPICE netlist, placed automatically
/// ([`crate::schematic::Schematic::from_spice`]). A `.tran` card sets the end time, the largest
/// step and the start (from the operating point unless `UIC` is given); without one the
/// defaults of [`CircuitAnalysis`] stay. `name` (default: the title line of the netlist, else
/// `"Circuit"`) is the project name.
///
/// # Errors
///
/// [`IoError::Invalid`] with the message of the netlist parser or of the automatic placement.
pub fn new_circuit_project(netlist: &str, name: Option<&str>) -> Result<ProjectDocument, IoError> {
    let invalid = |e: &dyn std::fmt::Display| IoError::Invalid(format!("netlist: {e}"));
    let parsed = crate::spice::parse(netlist).map_err(|e| invalid(&e))?;
    let schematic =
        Schematic::from_circuit(&parsed.circuit, &parsed.title).map_err(|e| invalid(&e))?;
    let mut analysis = CircuitAnalysis::default();
    if let Some(tran) = parsed.tran {
        analysis.t_stop = tran.t_stop;
        // `.tran 0 1m`: no step given, so a thousand steps like the default settings.
        analysis.h_max = if tran.h() > 0.0 {
            tran.h()
        } else {
            tran.t_stop / 1000.0
        };
        analysis.dc_start = !tran.uic;
    }
    let name = [name.unwrap_or_default(), &parsed.title, "Circuit"]
        .into_iter()
        .map(str::trim)
        .find(|n| !n.is_empty())
        .unwrap_or_default()
        .to_string();
    let doc = ProjectDocument::from(Project {
        name,
        units: UnitSystem::Si,
        parts: Vec::new(),
        thermal: ThermalSetup::PerDevice {
            t_ambient: 25.0,
            devices: Vec::new(),
        },
        study: Study::Circuit {
            schematic,
            analysis,
            junction_temperature: None,
        },
        simulation: Simulation::default(),
        load_profile: None,
        optimizer: None,
        transformer: None,
        sweep: None,
    });
    doc.validate()?;
    Ok(doc)
}

/// The parameters of `project` that `name` means, with their keys in
/// [`EditableParameter::key`]: the entry that [`apply_edits`] would change for that name.
///
/// # Errors
///
/// [`IoError::Invalid`] for an unknown or ambiguous name.
pub fn find_parameter(project: &Project, name: &str) -> Result<EditableParameter, IoError> {
    let atoms = atoms(project);
    let hits = resolve(&atoms, name)?;
    let first = &atoms[hits[0]];
    let whole = hits.len() == atoms.iter().filter(|a| a.group == first.group).count();
    let key = if whole { &first.group } else { &first.key };
    let mut p = entry(first, key);
    if hits.iter().any(|&i| atoms[i].value != first.value) {
        p.value = None;
    }
    Ok(p)
}

/// The values that differ between two states of one project, as [`EditOutcome::changes`] lists
/// them (e.g. what an undo took back). Empty if the two do not have the same parameters (apart
/// from those of a controller, which come and go with it), so for two different projects.
pub fn changed_parameters(before: &Project, after: &Project) -> Vec<AppliedEdit> {
    let (a, b) = (atoms(before), atoms(after));
    let (x, y) = (without_controller(&a), without_controller(&b));
    if x.len() != y.len() || x.iter().zip(y).any(|(x, y)| x.key != y.key) {
        return Vec::new();
    }
    let mut out = changes(&a, &b);
    out.extend(junction_case_changes(before, after));
    out
}

/// Applies `edits` to a copy of `document`. `library` is the user's component library: a part
/// that is not embedded in the project yet is taken from there and embedded, so that the project
/// file stays self-contained (pass `&Library::default()` for none). Only then the built-in
/// library counts, except for the ids of its example parts and for a built-in part that a
/// placement already uses: these stay the built-in ones.
///
/// All or nothing: with an error no edit is applied. The order of the edits does not matter,
/// because a parameter may be named only once and values that exclude each other are refused. A
/// schematic stored with a template project is laid out again.
///
/// # Errors
///
/// [`IoError::Invalid`] for no edit or more than [`MAX_EDITS`], an unknown, ambiguous or
/// repeated parameter, ripple current and inductance of a buck together, a text where a number
/// is needed (and the other way round), a value outside the range, an unknown library id or one
/// of the wrong device class, and a project that [`ProjectDocument::validate`] refuses.
pub fn apply_edits(
    document: &ProjectDocument,
    edits: &[Edit],
    library: &Library,
) -> Result<EditOutcome, IoError> {
    if edits.is_empty() || edits.len() > MAX_EDITS {
        return Err(IoError::Invalid(format!(
            "give 1 to {MAX_EDITS} changes, got {}",
            edits.len()
        )));
    }
    let start = atoms(&document.project);
    let mut doc = document.clone();
    let mut before = start.clone();
    let mut state_given = false;
    // First the controller as such: it decides which other values there are.
    let is_state = |a: &Atom| a.target == Target::Controller(ControllerTarget::State);
    for edit in edits {
        let hit = resolve(&start, &edit.parameter)
            .ok()
            .and_then(|hits| hits.first().map(|&i| &start[i]))
            .filter(|a| is_state(a));
        if let Some(atom) = hit {
            if std::mem::replace(&mut state_given, true) {
                return Err(IoError::Invalid(format!("{} is given twice", atom.key)));
            }
            set(&mut doc, atom, &edit.value, library)?;
            before = atoms(&doc.project);
        }
    }
    // Then a place for every new parameter of the script.
    if circuit_controller(&mut doc.project).is_some() {
        for edit in edits {
            let name = edit.parameter.trim().strip_prefix("controller.");
            if let Some(name) = name.filter(|_| resolve(&before, &edit.parameter).is_err()) {
                before.push(controller_parameter(name, None));
            }
        }
    }
    let mut seen = vec![false; before.len()];
    for edit in edits {
        for i in resolve(&before, &edit.parameter)? {
            if is_state(&before[i]) {
                continue;
            }
            let atom = &before[i];
            if std::mem::replace(&mut seen[i], true) {
                return Err(IoError::Invalid(format!("{} is given twice", atom.key)));
            }
            set(&mut doc, atom, &edit.value, library)?;
        }
    }
    let given = |p: ProjectParameter| {
        before
            .iter()
            .zip(&seen)
            .any(|(a, s)| *s && a.target == Target::Parameter(p))
    };
    if given(ProjectParameter::RippleCurrent) && given(ProjectParameter::Inductance) {
        return Err(IoError::Invalid(
            "give either i_ripple or l, not both: one follows from the other".into(),
        ));
    }
    let has_schematic = doc.project.study.template_schematic().is_some();
    if has_schematic && doc.project != document.project {
        // Data only: an operating point that cannot be drawn keeps the old drawing, and the
        // calculation reports what is wrong with it.
        let _ = doc.refresh_template_schematic();
    }
    doc.validate()?;
    let edited = || {
        before
            .iter()
            .zip(&seen)
            .filter(|(a, s)| **s || (state_given && is_state(a)))
            .map(|(a, _)| a)
    };
    check_symbols(&document.project, &doc.project, edited())?;
    check_controller(&document.project, &doc.project, edited())?;
    let mut changes = changes(&start, &atoms(&doc.project));
    changes.extend(junction_case_changes(&document.project, &doc.project));
    Ok(EditOutcome {
        document: doc,
        changes,
    })
}

/// The values that every edit leaves in place: all but those of the controller, which are last.
fn without_controller(atoms: &[Atom]) -> &[Atom] {
    let n = atoms
        .iter()
        .position(|a| matches!(a.target, Target::Controller(_)))
        .unwrap_or(atoms.len());
    &atoms[..n]
}

/// The differences between two lists of the same project: a group whose values all changed from
/// one common value to another is one entry. The values of a controller are compared by key.
fn changes(before: &[Atom], after: &[Atom]) -> Vec<AppliedEdit> {
    let entry = |a: &Atom, b: &Atom, key: &str| AppliedEdit {
        parameter: key.into(),
        symbol: if a.symbol == a.key {
            key.into()
        } else {
            a.symbol.clone()
        },
        unit: a.unit,
        old: a.value.clone(),
        new: b.value.clone(),
    };
    let mut out = Vec::new();
    let mut at = 0;
    let (fixed_before, fixed_after) = (without_controller(before), without_controller(after));
    for g in groups(fixed_before) {
        // No edit adds or removes one of these values, so both lists have the same shape.
        let h = &fixed_after[at..at + g.len()];
        at += g.len();
        let uniform = |x: &[Atom]| x.iter().all(|a| a.value == x[0].value);
        if uniform(g) && uniform(h) {
            if g[0].value != h[0].value {
                out.push(entry(&g[0], &h[0], &g[0].group));
            }
            continue;
        }
        for (a, b) in g.iter().zip(h) {
            if a.value != b.value {
                out.push(entry(a, b, &a.key));
            }
        }
    }
    let (old, new) = (&before[fixed_before.len()..], &after[fixed_after.len()..]);
    let gone = |a: &Atom| Atom {
        value: None,
        ..a.clone()
    };
    for b in new {
        let a = old.iter().find(|a| a.key == b.key);
        if a.map_or(b.value.is_some(), |a| a.value != b.value) {
            out.push(entry(&a.cloned().unwrap_or_else(|| gone(b)), b, &b.key));
        }
    }
    for a in old {
        if a.value.is_some() && !new.iter().any(|b| b.key == a.key) {
            out.push(entry(a, &gone(a), &a.key));
        }
    }
    out
}

/// The controller of an own circuit.
fn circuit_controller(project: &mut Project) -> Option<&mut CircuitController> {
    match &mut project.study {
        Study::Circuit { analysis, .. } => analysis.controller.as_mut(),
        _ => None,
    }
}

/// `name = value` pairs, separated by commas outside parentheses (`v(a, b)` has one inside).
fn pairs<'a>(key: &str, text: &'a str) -> Result<Vec<(&'a str, &'a str)>, IoError> {
    let mut depth = 0i32;
    text.split(|c| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        c == ',' && depth <= 0
    })
    .map(str::trim)
    .filter(|p| !p.is_empty())
    .map(|p| {
        p.split_once('=')
            .map(|(a, b)| (a.trim(), b.trim()))
            .ok_or_else(|| IoError::Invalid(format!("{key}: \"{p}\" needs the form name = value")))
    })
    .collect()
}

/// An output as text: `S1 + S2` for a duty cycle, `frequency(S1 + S2, 5e4, 2e5)`,
/// `phase(S3 + S4, -0.25, 0.25)`, `state(S1)` or `level()`.
fn output_text(o: &ControllerOutput) -> String {
    let gates = o.gates.join(" + ");
    match o.kind {
        OutputKind::Duty => gates,
        OutputKind::Frequency { min, max } => format!("frequency({gates}, {min}, {max})"),
        OutputKind::Phase { min, max } => format!("phase({gates}, {min}, {max})"),
        OutputKind::State => format!("state({gates})"),
        OutputKind::Level => "level()".into(),
    }
}

/// Kind and switches of an output from its text ([`output_text`]).
fn parse_output<'a>(key: &str, text: &'a str) -> Result<(OutputKind, &'a str), IoError> {
    let inner = |head: &str| {
        let rest = text.strip_prefix(head)?.trim_start();
        rest.strip_prefix('(')?.strip_suffix(')').map(str::trim)
    };
    if inner("level") == Some("") {
        return Ok((OutputKind::Level, ""));
    }
    if let Some(gates) = inner("state") {
        return Ok((OutputKind::State, gates));
    }
    for (head, frequency) in [("frequency", true), ("phase", false)] {
        let Some(args) = inner(head) else { continue };
        // A name may contain a comma, the two limits are the last ones.
        let mut parts = args.rsplitn(3, ',').map(str::trim);
        let mut limit = || parts.next().and_then(|x| x.parse::<f64>().ok());
        let (max, min) = (limit(), limit());
        let (Some(min), Some(max), Some(gates)) = (min, max, parts.next()) else {
            return Err(IoError::Invalid(format!(
                "{key}: \"{text}\" needs the form {head}(S1 + S2, lowest, highest)"
            )));
        };
        return Ok(match frequency {
            true => (OutputKind::Frequency { min, max }, gates),
            false => (OutputKind::Phase { min, max }, gates),
        });
    }
    Ok((OutputKind::Duty, text))
}

/// A comparator as text: `upper = i(L1) > i_max`, `<` for a falling signal, `<>` for both, and
/// `slope -1e5` at the end for a threshold with a slope.
fn comparator_text(c: &ControllerComparator) -> String {
    let edge = match c.edge {
        ComparatorEdge::Rising => ">",
        ComparatorEdge::Falling => "<",
        ComparatorEdge::Both => "<>",
    };
    let level = match &c.level {
        Threshold::Value(x) => x.to_string(),
        Threshold::Output(name) => name.clone(),
    };
    let slope = match c.slope {
        0.0 => String::new(),
        s => format!(" slope {s}"),
    };
    format!("{} = {} {edge} {level}{slope}", c.name, c.signal)
}

/// A comparator from its text ([`comparator_text`]).
fn parse_comparator(key: &str, name: &str, text: &str) -> Result<ControllerComparator, IoError> {
    let bad = || {
        IoError::Invalid(format!(
            "{key}: \"{text}\" needs the form signal > threshold, e.g. i(L1) > i_max or v(out) < 5"
        ))
    };
    // The names of nets may contain the signs, the signal ends with a bracket.
    let end = text.rfind(')').ok_or_else(bad)? + 1;
    let (signal, rest) = (text[..end].trim(), text[end..].trim());
    let (edge, rest) = [
        ("<>", ComparatorEdge::Both),
        (">", ComparatorEdge::Rising),
        ("<", ComparatorEdge::Falling),
    ]
    .into_iter()
    .find_map(|(sign, edge)| Some((edge, rest.strip_prefix(sign)?.trim())))
    .ok_or_else(bad)?;
    let (level, slope) = match rest.split_once(" slope ") {
        Some((level, s)) => (level.trim(), s.trim().parse().map_err(|_| bad())?),
        None => (rest, 0.0),
    };
    if level.is_empty() {
        return Err(bad());
    }
    Ok(ControllerComparator {
        name: name.into(),
        signal: signal.into(),
        level: match level.parse() {
            Ok(x) => Threshold::Value(x),
            Err(_) => Threshold::Output(level.into()),
        },
        slope,
        edge,
    })
}

/// The switches of an output, joined by `+`. A name may contain a `+` itself (`P_a+`), so the
/// names of the drawing (`known`) decide where to split: at ` + ` with spaces, as the text is
/// written, unless only the split at every `+` gives names that exist.
fn gate_names(text: &str, known: &[String]) -> Vec<String> {
    let split = |at: &str| -> Vec<String> {
        text.split(at)
            .map(|g| g.trim().to_string())
            .filter(|g| !g.is_empty())
            .collect()
    };
    let exist = |names: &[String]| names.iter().all(|n| known.contains(n));
    let (spaced, tight) = (split(" + "), split("+"));
    if exist(&spaced) || !exist(&tight) {
        spaced
    } else {
        tight
    }
}

/// Sets a text value of the controller, or puts one in, switches it or takes it out.
fn set_controller_text(
    project: &mut Project,
    key: &str,
    target: &ControllerTarget,
    text: &str,
) -> Result<(), IoError> {
    let Study::Circuit {
        analysis,
        schematic,
        ..
    } = &mut project.study
    else {
        return Ok(());
    };
    if *target == ControllerTarget::State {
        match text {
            "none" => analysis.controller = None,
            "on" | "off" => {
                if let Some(c) = &mut analysis.controller {
                    c.enabled = text == "on";
                }
            }
            _ => {
                let tune = ControllerTemplate::ALL
                    .into_iter()
                    .find(|t| t.tune_key() == Some(text));
                if let Some(t) = ControllerTemplate::from_key(text) {
                    analysis.controller = Some(new_controller(schematic, t));
                } else if let Some(t) = tune {
                    let old = analysis.controller.take();
                    analysis.controller = Some(
                        tunable_controller(schematic, old, t)
                            .map_err(|e| IoError::Invalid(format!("controller: {e}")))?,
                    );
                }
            }
        }
        if analysis.controller.as_ref().is_some_and(|c| c.enabled) {
            analysis.mode = CircuitAnalysisMode::Transient;
        }
        return Ok(());
    }
    let Some(c) = &mut analysis.controller else {
        return Ok(());
    };
    match target {
        ControllerTarget::Script => c.script = format!("{text}\n"),
        ControllerTarget::Inputs => {
            c.inputs = pairs(key, text)?
                .into_iter()
                .map(|(name, signal)| ControllerInput {
                    name: name.into(),
                    signal: signal.into(),
                })
                .collect();
        }
        ControllerTarget::Outputs => {
            let known = controller_gates(schematic);
            // An output keeps its initial value.
            let old = std::mem::take(&mut c.outputs);
            c.outputs = pairs(key, text)?
                .into_iter()
                .map(|(name, text)| {
                    let (kind, gates) = parse_output(key, text)?;
                    let duty = kind == OutputKind::Duty;
                    let same = |o: &&ControllerOutput| {
                        o.name == name
                            && std::mem::discriminant(&o.kind) == std::mem::discriminant(&kind)
                    };
                    Ok(ControllerOutput {
                        name: name.into(),
                        kind,
                        gates: gate_names(gates, &known),
                        initial: (old.iter().find(same)).map_or(duty.then_some(0.0), |o| o.initial),
                    })
                })
                .collect::<Result<_, IoError>>()?;
        }
        ControllerTarget::Comparators => {
            c.comparators = pairs(key, text)?
                .into_iter()
                .map(|(name, text)| parse_comparator(key, name, text))
                .collect::<Result<_, _>>()?;
        }
        _ => unreachable!("number values of the controller are written by set"),
    }
    Ok(())
}

/// Refuses a controller that cannot run after an edit of it: a script that does not compile, a
/// signal or switch that does not exist. A fault that was there before is not of this edit, unless
/// the edit writes the script again.
fn check_controller<'a>(
    before: &Project,
    after: &Project,
    edited: impl Iterator<Item = &'a Atom>,
) -> Result<(), IoError> {
    let mut touched = false;
    let mut script_edited = false;
    for a in edited {
        if let Target::Controller(t) = &a.target {
            touched = true;
            script_edited |= *t == ControllerTarget::Script;
        }
    }
    if !touched {
        return Ok(());
    }
    let faults = |p: &Project| match &p.study {
        Study::Circuit {
            analysis,
            schematic,
            ..
        } => {
            let c = analysis.controller.as_ref();
            c.map(|c| c.faults(schematic)).unwrap_or_default()
        }
        _ => Default::default(),
    };
    let (old_script, old) = faults(before);
    let (script, new) = faults(after);
    if let Some(e) = script.filter(|e| script_edited || old_script.as_ref() != Some(e)) {
        return Err(IoError::Invalid(e.to_string()));
    }
    match new.into_iter().find(|e| !old.contains(e)) {
        Some(e) => Err(IoError::Invalid(format!("controller: {e}"))),
        None => Ok(()),
    }
}

/// Refuses a value of an own circuit that the solver would refuse (`R1.r = -5`): an error at an
/// `edited` symbol that was not there before. Faults of other symbols are not of this edit.
fn check_symbols<'a>(
    before: &Project,
    after: &Project,
    edited: impl Iterator<Item = &'a Atom>,
) -> Result<(), IoError> {
    let (Study::Circuit { schematic: old, .. }, Study::Circuit { schematic: new, .. }) =
        (&before.study, &after.study)
    else {
        return Ok(());
    };
    let symbols: Vec<usize> = edited
        .filter_map(|a| match a.target {
            Target::Symbol(i, _) | Target::Parasitic(i, _) => Some(i),
            _ => None,
        })
        .collect();
    if symbols.is_empty() {
        return Ok(());
    }
    let known = old.validate();
    let fault = new.validate().into_iter().find(|d| {
        d.severity == Severity::Error
            && d.symbol.is_some_and(|i| symbols.contains(&i))
            && !known.contains(d)
    });
    fault.map_or(Ok(()), |d| Err(IoError::Invalid(d.message)))
}

/// The devices whose junction-to-case resistance was given in the project before and is not any
/// more, because they got another library part ([`use_part`]): R_th,jc in K/W before, `None`
/// after. One entry `r_th_jc` if that holds for all devices with the same value.
fn junction_case_changes(before: &Project, after: &Project) -> Vec<AppliedEdit> {
    fn given(p: &Project) -> Vec<(&str, Option<f64>)> {
        let r = |jc: &Option<JunctionCase>| {
            jc.as_ref().map(|jc| match jc {
                JunctionCase::Foster(f) => f.r_th(),
                JunctionCase::Cauer(c) => c.r_th(),
            })
        };
        match &p.thermal {
            ThermalSetup::PerDevice { devices, .. } => devices
                .iter()
                .map(|d| (d.part.as_str(), r(&d.junction_case)))
                .collect(),
            ThermalSetup::SharedHeatsink { devices, .. } => devices
                .iter()
                .map(|d| (d.part.as_str(), r(&d.junction_case)))
                .collect(),
        }
    }
    let entry = |parameter: String, old: Option<f64>, new: Option<f64>| AppliedEdit {
        parameter,
        symbol: "R_th,jc".into(),
        unit: "K/W",
        old: old.map(EditValue::Number),
        new: new.map(EditValue::Number),
    };
    let (a, b) = (given(before), given(after));
    let changed: Vec<_> = a
        .iter()
        .zip(&b)
        .filter(|(x, y)| x.0 == y.0 && x.1 != y.1)
        .map(|(x, y)| (x.0, x.1, y.1))
        .collect();
    match changed.first() {
        Some(&(_, old, new))
            if changed.len() == a.len() && changed.iter().all(|c| (c.1, c.2) == (old, new)) =>
        {
            vec![entry("r_th_jc".into(), old, new)]
        }
        _ => changed
            .into_iter()
            .map(|(part, old, new)| entry(format!("r_th_jc.{part}"), old, new))
            .collect(),
    }
}

/// Writes `value` to the place of `atom`.
fn set(
    doc: &mut ProjectDocument,
    atom: &Atom,
    value: &EditValue,
    library: &Library,
) -> Result<(), IoError> {
    let key = &atom.key;
    let x = match (value, atom.is_text()) {
        (EditValue::Number(x), false) => {
            atom.range.check(key, atom.unit, *x)?;
            *x
        }
        (EditValue::Text(s), true) => return set_text(doc, atom, s.trim(), library),
        (EditValue::Text(s), false) => {
            let unit = match atom.unit {
                "1" => "without unit".to_string(),
                u => format!("in {u}"),
            };
            return Err(IoError::Invalid(format!(
                "{key} needs a number {unit}, got \"{s}\""
            )));
        }
        (EditValue::Number(x), true) => {
            return Err(IoError::Invalid(format!("{key} needs a text, got {x}")))
        }
    };
    let project = &mut doc.project;
    match &atom.target {
        Target::Operating(k) => set_template_value(&mut project.study, k, Some(x))?,
        Target::Parameter(p) => set_parameter(project, *p, x)?,
        Target::Device(i) => match &mut project.thermal {
            ThermalSetup::PerDevice { devices, .. } => devices[*i].r_case_ambient = x,
            ThermalSetup::SharedHeatsink { devices, .. } => devices[*i].r_case_sink = x,
        },
        Target::COut => project.simulation.c_out = Some(x),
        Target::Esr => project.simulation.esr = Some(x),
        Target::FOut => project.simulation.f_out = Some(x),
        Target::Symbol(i, k) => {
            if let Study::Circuit { schematic, .. } = &mut project.study {
                set_symbol_parameter(&mut schematic.symbols[*i], k, x).map_err(IoError::Invalid)?;
            }
        }
        Target::Parasitic(i, k) => {
            if let Study::Circuit { schematic, .. } = &mut project.study {
                set_parasitic_parameter(&mut schematic.symbols[*i], k, x)
                    .map_err(IoError::Invalid)?;
            }
        }
        Target::FixedJunction => {
            if let Study::Circuit {
                junction_temperature,
                ..
            } = &mut project.study
            {
                *junction_temperature = Some(x);
            }
        }
        Target::CircuitTime(k) => {
            if let Study::Circuit { analysis, .. } = &mut project.study {
                match *k {
                    "t_stop" => analysis.t_stop = x,
                    "h_max" => analysis.h_max = x,
                    _ => analysis.period = Some(x),
                }
            }
        }
        Target::JunctionNumber(k) => {
            if let Study::Circuit { analysis, .. } = &mut project.study {
                // The only analysis that calculates them while the circuit runs.
                analysis.mode = CircuitAnalysisMode::Transient;
                let j = analysis.junction_over_time.get_or_insert_default();
                match *k {
                    "t_j_start" => j.start = JunctionStart::Temperature { t: x },
                    "c_sink" => j.c_sink = Some(x),
                    _ => j.update_interval = Some(x),
                }
            }
        }
        Target::Controller(t) => {
            if let Some(c) = circuit_controller(project) {
                match t {
                    ControllerTarget::Sample => c.t_sample = Some(x),
                    ControllerTarget::Offset => c.t_offset = x,
                    ControllerTarget::Delay => c.t_delay = Some(x),
                    ControllerTarget::ComparatorDelay => c.t_comparator = x,
                    ControllerTarget::Parameter(name) => {
                        match c.parameters.iter_mut().find(|p| p.name == *name) {
                            Some(p) => p.value = x,
                            None => c.parameters.push(ControllerParameter {
                                name: name.clone(),
                                value: x,
                            }),
                        }
                    }
                    _ => unreachable!("text values of the controller are written by set_text"),
                }
            }
        }
        Target::CircuitMode
        | Target::JunctionStart
        | Target::Name
        | Target::Choice(_)
        | Target::Role(..)
        | Target::Placement(_)
        | Target::Mode => unreachable!("text parameters are written by set_text"),
    }
    Ok(())
}

fn set_text(
    doc: &mut ProjectDocument,
    atom: &Atom,
    text: &str,
    library: &Library,
) -> Result<(), IoError> {
    let key = &atom.key;
    if !atom.choices.is_empty() && !atom.choices.contains(&text) {
        return Err(IoError::Invalid(format!(
            "{key} = \"{text}\" is not one of {}",
            atom.choices.join(", ")
        )));
    }
    match &atom.target {
        Target::Name if text.is_empty() => {
            return Err(IoError::Invalid("the project name is empty".into()))
        }
        Target::Name => doc.project.name = text.into(),
        Target::Choice(k) => set_template_choice(&mut doc.project.study, k, text)?,
        Target::Mode => {
            if let Some((mode, _)) = MODES.iter().find(|(_, n)| *n == text) {
                doc.project.simulation.mode = *mode;
            }
        }
        Target::Role(role, i) => {
            let kinds = TemplateTopology::of(&doc.project.study)
                .and_then(|t| t.info().role(role))
                .map_or(&[][..], |r| r.kinds);
            let id = template_parts(&doc.project.study)
                .into_iter()
                .find(|(r, _)| r == role)
                .and_then(|(_, mut ids)| (*i < ids.len()).then(|| ids.swap_remove(*i)))
                .ok_or_else(|| IoError::Invalid(format!("{key}: the project has no such part")))?;
            use_part(doc, &id, key, text, kinds, library)?;
        }
        Target::Placement(id) => use_part(doc, id, key, text, &[], library)?,
        Target::CircuitMode => {
            if let Study::Circuit { analysis, .. } = &mut doc.project.study {
                if let Some((mode, _)) = CIRCUIT_MODES.iter().find(|(_, n)| *n == text) {
                    analysis.mode = *mode;
                }
            }
        }
        Target::JunctionStart => {
            if let Study::Circuit { analysis, .. } = &mut doc.project.study {
                let start =
                    match text {
                        "none" => None,
                        "ambient" => Some(JunctionStart::Ambient),
                        "steady_state" => Some(JunctionStart::SteadyState),
                        _ => match analysis.junction_over_time.map(|j| j.start) {
                            Some(start @ JunctionStart::Temperature { .. }) => Some(start),
                            _ => return Err(IoError::Invalid(
                                "a start at one temperature needs its value: set t_j_start in °C"
                                    .into(),
                            )),
                        },
                    };
                match start {
                    None => analysis.junction_over_time = None,
                    Some(start) => {
                        analysis.junction_over_time.get_or_insert_default().start = start;
                        // The only analysis that calculates them while the circuit runs.
                        analysis.mode = CircuitAnalysisMode::Transient;
                    }
                }
            }
        }
        Target::Controller(t) => set_controller_text(&mut doc.project, key, t, text)?,
        _ => unreachable!("number parameters are written by set"),
    }
    Ok(())
}

/// Gives placement `id` the library part `library_id`, embedding a record of `library`. The
/// device class stays if the part fits it, else it becomes the first of `kinds` that fits. A
/// junction-to-case model given in the project belonged to the part before, so another part
/// removes it and the library's own Z_th,jc counts.
fn use_part(
    doc: &mut ProjectDocument,
    id: &str,
    key: &str,
    library_id: &str,
    kinds: &[PartKind],
    library: &Library,
) -> Result<(), IoError> {
    let thyristor = jouleon_library::find_thyristor(library_id).is_some();
    let part = doc.project.parts.iter_mut().find(|p| p.id == id);
    if let Some(p) = part.filter(|p| p.kind == PartKind::Thyristor || thyristor) {
        if p.kind != PartKind::Thyristor || !thyristor {
            return Err(IoError::Invalid(format!(
                "{key}: \"{library_id}\" does not fit this position: a thyristor needs a thyristor of the \
                 built-in library, and no other part takes one"
            )));
        }
        let other = p.library_id != library_id;
        p.library_id = library_id.into();
        if other {
            drop_junction_case(&mut doc.project.thermal, id);
        }
        return Ok(());
    }
    let builtin = crate::resolve_component(&Library::default(), library_id).is_some();
    let stays_builtin = builtin
        && (jouleon_library::is_example_id(library_id)
            || doc.project.parts.iter().any(|p| p.library_id == library_id));
    if doc.components.record(library_id).is_none() && !stays_builtin {
        match library.record(library_id) {
            Some(LibraryRecord::Mosfet(s)) => doc.components.parts.push(s),
            Some(LibraryRecord::Igbt(r)) => doc.components.igbts.push(r),
            None if builtin => {}
            None => {
                return Err(IoError::Invalid(format!(
                    "{key}: the component library has no part \"{library_id}\""
                )))
            }
        }
    }
    let found = doc
        .resolve_component(library_id)
        .ok_or_else(|| IoError::Invalid(format!("{key}: no part \"{library_id}\"")))?;
    let part = doc
        .project
        .parts
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| IoError::Invalid(format!("{key}: the project has no placement \"{id}\"")))?;
    let kind = std::iter::once(part.kind)
        .chain(kinds.iter().copied())
        .find(|k| found.fits(*k))
        .ok_or_else(|| {
            IoError::Invalid(format!(
                "{key}: \"{library_id}\" is {}, which does not fit this position",
                match found.record {
                    LibraryRecord::Mosfet(_) => "a MOSFET",
                    LibraryRecord::Igbt(_) => "an IGBT with diode",
                }
            ))
        })?;
    let other = part.library_id != library_id;
    part.library_id = library_id.into();
    part.kind = kind;
    if other {
        drop_junction_case(&mut doc.project.thermal, id);
    }
    Ok(())
}

/// Removes the junction-to-case model of placement `id`: it belonged to the part before.
fn drop_junction_case(thermal: &mut ThermalSetup, id: &str) {
    match thermal {
        ThermalSetup::PerDevice { devices, .. } => {
            for d in devices.iter_mut().filter(|d| d.part == id) {
                d.junction_case = None;
            }
        }
        ThermalSetup::SharedHeatsink { devices, .. } => {
            for d in devices.iter_mut().filter(|d| d.part == id) {
                d.junction_case = None;
            }
        }
    }
}
