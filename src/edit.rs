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
//! | `turns`, `gap` | turns and air gap in m of a buck inductor (the gap needs its design inputs) |
//! | `mode`, `c_out`, `f_out` | simulation mode, and the inputs that modes 2 and 3 need |
//! | `name` | project name |
//! | `R1.r`, `V1.value`, `Q1.part`, … | parameter of a symbol of an own circuit ([`crate::schematic::symbol_parameters`]), library id of its part |
//! | `t_j` | fixed junction temperature in °C of an own circuit |
//!
//! A name is matched first exactly, then without regard to case, underscores and other
//! punctuation, also against the formula symbol (`V_in`, `ΔI_L`) and the parameter names of
//! sweeps and optimizer (`switching_frequency`). A name that fits several parameters is refused.

use serde::{Deserialize, Serialize};

use jouleon_library::datasheet::LibraryRecord;
use jouleon_library::Library;

use crate::schematic::{
    set_symbol_parameter, symbol_parameter, symbol_parameter_unit, symbol_parameters, Schematic,
    Severity,
};
use crate::workspace::format_quantity;
use crate::{
    set_parameter, set_template_choice, set_template_value, template_choice,
    template_default_project, template_parts, template_value, CircuitAnalysis, IoError,
    JunctionCase, PartKind, Project, ProjectDocument, ProjectParameter, Simulation, SimulationMode,
    Study, TemplateTopology, ThermalSetup, UnitSystem,
};

/// Largest number of edits of one [`apply_edits`] call (count).
pub const MAX_EDITS: usize = 64;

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
    /// one (`"1"`) as it is, a text unchanged.
    pub fn display(&self, unit: &str) -> String {
        match self {
            EditValue::Number(x) if unit == "1" => x.to_string(),
            EditValue::Number(x) => format_quantity(*x, unit),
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
    FOut,
    /// Symbol index and parameter key of an own circuit.
    Symbol(usize, &'static str),
    FixedJunction,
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
        ..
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
    }
    thermal_atoms(&project.thermal, &mut out);
    out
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
    if let Study::Buck {
        inductor: Some(l), ..
    } = study
    {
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
        TemplateTopology::Buck | TemplateTopology::HalfBridge | TemplateTopology::Boost => {
            out.push(Atom::number(
                "c_out",
                "F",
                POSITIVE,
                project.simulation.c_out,
                Target::COut,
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
/// them (e.g. what an undo took back). Empty if the two do not have the same parameters, so for
/// two different projects.
pub fn changed_parameters(before: &Project, after: &Project) -> Vec<AppliedEdit> {
    let (a, b) = (atoms(before), atoms(after));
    if a.len() != b.len() || a.iter().zip(&b).any(|(x, y)| x.key != y.key) {
        return Vec::new();
    }
    let mut out = changes(&a, &b);
    out.extend(junction_case_changes(before, after));
    out
}

/// Applies `edits` to a copy of `document`. `library` is the user's component library: a part
/// that is neither embedded in the project nor built in is taken from there and embedded, so
/// that the project file stays self-contained (pass `&Library::default()` for none).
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
    let before = atoms(&document.project);
    let mut doc = document.clone();
    let mut seen = vec![false; before.len()];
    for edit in edits {
        for i in resolve(&before, &edit.parameter)? {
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
    check_symbols(
        &document.project,
        &doc.project,
        before
            .iter()
            .zip(&seen)
            .filter(|(_, s)| **s)
            .map(|(a, _)| a),
    )?;
    let mut changes = changes(&before, &atoms(&doc.project));
    changes.extend(junction_case_changes(&document.project, &doc.project));
    Ok(EditOutcome {
        document: doc,
        changes,
    })
}

/// The differences between two lists of the same project: a group whose values all changed from
/// one common value to another is one entry.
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
    for g in groups(before) {
        // No edit adds or removes a value, so both lists have the same shape.
        let h = &after[at..at + g.len()];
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
    out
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
            Target::Symbol(i, _) => Some(i),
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
        Target::FOut => project.simulation.f_out = Some(x),
        Target::Symbol(i, k) => {
            if let Study::Circuit { schematic, .. } = &mut project.study {
                set_symbol_parameter(&mut schematic.symbols[*i], k, x).map_err(IoError::Invalid)?;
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
        Target::Name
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
    if doc.resolve_component(library_id).is_none() {
        match library.record(library_id) {
            Some(LibraryRecord::Mosfet(s)) => doc.components.parts.push(s),
            Some(LibraryRecord::Igbt(r)) => doc.components.igbts.push(r),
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
        match &mut doc.project.thermal {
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
    Ok(())
}
