//! Simulation mode 4 of a project (since format version 8): the `load_profile` section, its
//! CSV import and [`evaluate_mission`].
//!
//! A [`ProjectLoadProfile`] is a time series of [`ProjectParameter`] values (operating-point
//! values of the project's topology and, optionally, the ambient temperature). It maps to
//! `jouleon_core::mission::LoadProfile`; [`evaluate_mission`] runs
//! `jouleon_core::mission::simulate_mission` on a `ThermalTransient` model of the project's
//! thermal setup, with a loss function that writes the profile values into the project
//! ([`set_parameter`]) and calls the core's mode-1 loss function of the study's topology at
//! the current junction temperatures (`BuckOperatingPoint::losses`,
//! `HalfBridgeOperatingPoint::losses`, `B6OperatingPoint::igbt_losses` / `diode_losses`).
//! Every formula lives in `jouleon-core`; this module only maps data.
//!
//! The mission covers the semiconductors and the filter inductor (buck since v2.10.0, half
//! bridge, boost, full bridge and push-pull since v5.0.0), but not the ESR loss of the output
//! capacitor, which has no thermal model. The inductor is a
//! one-node model attached to the network (`jouleon_core::mission::AttachedThermal`, R_th and
//! the heat capacity `thermal.c_th` to ambient or to the heat-sink node, one-way as in mode 1)
//! whose loss is `BuckOperatingPoint::inductor_losses` (the other topologies:
//! `InductorWaveform::losses`) at its temperature. With
//! `load_profile.lifetime` the semiconductors' rainflow cycles give a Miner damage
//! (`jouleon_core::mission::mission_lifetime`).
//!
//! **Own circuits** (since format version 20): the channels are parameters of symbols
//! ([`CircuitChannel`]) and, optionally, the ambient temperature. The losses of an operating point come
//! from a simulation of the circuit with the analysis settings of the study and are reused while the
//! junction temperatures stay close (`jouleon_core::circuit::operating_points`). The thermal network is
//! that of [`crate::simulate_circuit_project`], drawn parts included, with its heat capacities.

use std::cell::{Cell, RefCell};

use jouleon_core::circuit::electro_thermal::apply_junction_temperatures;
use jouleon_core::circuit::losses::DeviceSpec;
use jouleon_core::circuit::operating_points::{OperatingPointLosses, OperatingPointRun};
use jouleon_core::circuit::Control;
use jouleon_core::losses::InductorParams;
use jouleon_core::losses::{DiodeParams, IgbtParams, Losses, MosfetParams};
use jouleon_core::mission::{
    mission_lifetime, simulate_mission_attached, Ambient, AttachedReference, AttachedThermal,
    Interpolation, LifetimeModel, LifetimeResult, LoadProfile, MissionOptions, MissionProgress,
    MissionResult,
};
use jouleon_core::thermal::{Foster, ThermalNetwork, ThermalScheme, ThermalTransient};
use jouleon_core::topology::BoostRectifier;
use serde::{Deserialize, Serialize};

use crate::circuit::{CircuitRunError, Plan};
use crate::circuit_project::{check_circuit_target, devices, set_circuit_target};
use crate::circuit_thermal::device_network;
use crate::evaluate::boost::parts as boost_parts;
use crate::evaluate::{
    b6_setup, full_bridge_parts, full_bridge_thermal, junction_case, mosfet_pair,
    two_device_thermal, FullBridgeParts, FullBridgeThermal, MosfetThermal,
};
use crate::schematic::symbol_parameter_unit;
use crate::{
    set_parameter, IoError, Project, ProjectDocument, ProjectParameter, Study, ThermalReference,
    ThermalSetup,
};

/// How a [`ProjectLoadProfile`] is evaluated between its rows
/// (`jouleon_core::mission::Interpolation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileInterpolation {
    /// Piecewise constant: row i holds on [t_i, t_{i+1}).
    #[default]
    Step,
    /// Piecewise linear between consecutive rows.
    Linear,
}

impl From<ProfileInterpolation> for Interpolation {
    fn from(i: ProfileInterpolation) -> Self {
        match i {
            ProfileInterpolation::Step => Interpolation::Step,
            ProfileInterpolation::Linear => Interpolation::Linear,
        }
    }
}

fn one() -> u32 {
    1
}

/// A channel of the load profile of an own circuit: a parameter of a symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CircuitChannel {
    /// Name of the symbol.
    pub symbol: String,
    /// Parameter key ([`crate::schematic::symbol_parameters`]), e.g. `value` of a source or `duty`.
    pub parameter: String,
}

impl std::fmt::Display for CircuitChannel {
    /// `<symbol>.<parameter>`, as in the header of the CSV format.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.symbol, self.parameter)
    }
}

impl CircuitChannel {
    /// SI unit of the parameter in the schematic of `project`.
    ///
    /// Errors: [`IoError::Invalid`] for an unknown symbol or parameter or a project without own circuit.
    pub fn unit(&self, project: &Project) -> Result<&'static str, IoError> {
        check_circuit_target(project, &self.symbol, &self.parameter)
            .map_err(|m| IoError::Invalid(format!("load profile: {m}")))?;
        let Study::Circuit { schematic, .. } = &project.study else {
            return Err(crate::evaluate::circuit_unsupported());
        };
        let s = schematic.symbols.iter().find(|s| s.name == self.symbol);
        Ok(s.map_or("1", |s| symbol_parameter_unit(s, &self.parameter)))
    }
}

/// The `load_profile` section of a project file (since format version 8): simulation mode 4.
///
/// Column `c` of row `i` is `values[i][c]`, the value of parameter `channels[c]` in its SI unit
/// ([`ProjectParameter::unit`]) at time `time[i]` in s; the columns of `circuit_channels` follow.
/// Parameters that are not channels keep the project's value. A channel `ambient_temperature` makes the ambient temperature follow
/// the profile; otherwise it is the project's `thermal.t_ambient`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectLoadProfile {
    /// Parameters of the value columns, each at most once.
    pub channels: Vec<ProjectParameter>,
    /// Own circuit: parameters of symbols in the columns after `channels`, each at most once (since
    /// format version 20).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub circuit_channels: Vec<CircuitChannel>,
    /// Sample times in s (finite, strictly increasing, at least two).
    pub time: Vec<f64>,
    /// One row per sample time with one finite value per channel.
    pub values: Vec<Vec<f64>>,
    /// Interpolation between rows (default step).
    #[serde(default)]
    pub interpolation: ProfileInterpolation,
    /// Number of repetitions of the profile (≥ 1, default 1).
    #[serde(default = "one")]
    pub repeat: u32,
    /// Largest time step in s (finite, > 0); absent: the core default of
    /// `MissionOptions` (0.1 s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h_max: Option<f64>,
    /// Lumped heat capacity of the shared heat sink in J/K (finite, ≥ 0); absent: 0 (a
    /// massless heat sink). Used only with a `shared_heatsink` thermal setup; a drawn heat sink has its
    /// own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c_sink: Option<f64>,
    /// Record every n-th step (≥ 1); absent: every step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_every: Option<u32>,
    /// Range threshold of the rainflow hysteresis filter in K (finite, ≥ 0; since format
    /// version 12); absent: no filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rainflow_hysteresis: Option<f64>,
    /// Power-cycling lifetime model on the rainflow cycles of the semiconductors (since format
    /// version 12; `jouleon_core::mission::LifetimeModel`, SI units); absent: no lifetime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<LifetimeModel>,
}

impl ProjectLoadProfile {
    /// Structural checks (no physics): channels unique, one row per time with one value per
    /// channel, every number finite. Ordering of times, `repeat` and option ranges are
    /// checked by `jouleon-core` when the mission runs.
    pub fn validate(&self) -> Result<(), IoError> {
        let bad = |m: String| Err(IoError::Invalid(format!("load_profile.{m}")));
        for (k, c) in self.channels.iter().enumerate() {
            if self.channels[..k].contains(c) {
                return bad(format!("channels[{k}]: parameter {c} is listed twice"));
            }
        }
        for (k, c) in self.circuit_channels.iter().enumerate() {
            if c.symbol.trim().is_empty() {
                return bad(format!(
                    "circuit_channels[{k}]: the name of the symbol is blank"
                ));
            }
            if self.circuit_channels[..k].contains(c) {
                return bad(format!(
                    "circuit_channels[{k}]: parameter {c} is listed twice"
                ));
            }
        }
        if self.values.len() != self.time.len() {
            return bad(format!(
                "values has {} rows for {} sample times",
                self.values.len(),
                self.time.len()
            ));
        }
        for (i, t) in self.time.iter().enumerate() {
            if !t.is_finite() {
                return bad(format!("time[{i}] = {t} is not a finite number"));
            }
        }
        for (i, row) in self.values.iter().enumerate() {
            let channels = self.channels.len() + self.circuit_channels.len();
            if row.len() != channels {
                return bad(format!(
                    "values[{i}] has {} values for {channels} channels",
                    row.len(),
                ));
            }
            if let Some((c, v)) = row.iter().enumerate().find(|(_, v)| !v.is_finite()) {
                return bad(format!("values[{i}][{c}] = {v} is not a finite number"));
            }
        }
        for (name, x) in [
            ("h_max", self.h_max),
            ("c_sink", self.c_sink),
            ("rainflow_hysteresis", self.rainflow_hysteresis),
        ] {
            if let Some(x) = x {
                if !x.is_finite() {
                    return bad(format!("{name} = {x} is not a finite number"));
                }
            }
        }
        Ok(())
    }

    /// The core profile (channel names = [`ProjectParameter::name`], then `<symbol>.<parameter>`).
    ///
    /// # Errors
    ///
    /// [`IoError::Calculation`] when `jouleon_core::mission::LoadProfile::new` rejects it.
    pub fn to_core(&self) -> Result<LoadProfile, IoError> {
        LoadProfile::new(
            (self.channels.iter().map(|c| c.name().to_string()))
                .chain(self.circuit_channels.iter().map(|c| c.to_string()))
                .collect(),
            self.time.clone(),
            self.values.clone(),
            self.interpolation.into(),
            self.repeat as usize,
        )
        .map_err(IoError::Calculation)
    }

    /// Mission options: `h_max` and `record_every` as given (else the core defaults), the
    /// ambient from the `ambient_temperature` channel or else the constant `t_ambient` in °C.
    pub fn mission_options(&self, t_ambient: f64) -> MissionOptions {
        let d = MissionOptions::default();
        let ambient = self
            .channels
            .iter()
            .position(|&c| c == ProjectParameter::AmbientTemperature);
        MissionOptions {
            h_max: self.h_max.unwrap_or(d.h_max),
            t_ambient: ambient.map_or(Ambient::Constant(t_ambient), Ambient::Channel),
            record_every: self.record_every.map_or(d.record_every, |n| n as usize),
            rainflow_hysteresis: self.rainflow_hysteresis.unwrap_or(0.0),
            ..d
        }
    }
}

/// Error of the CSV import with its 1-based line and column.
fn csv_error(line: usize, column: usize, msg: impl std::fmt::Display) -> IoError {
    IoError::Invalid(format!(
        "load profile CSV, line {line}, column {column}: {msg}"
    ))
}

/// Splits `name [unit]` into name and unit (`None` without brackets).
fn split_header(field: &str) -> (&str, Option<&str>) {
    match (field.find('['), field.rfind(']')) {
        (Some(a), Some(b)) if a < b && field[b + 1..].trim().is_empty() => {
            (field[..a].trim(), Some(field[a + 1..b].trim()))
        }
        _ => (field.trim(), None),
    }
}

/// `true` if `unit` names the SI unit `si` (also `degC` for °C, `-` or empty for 1).
fn unit_matches(unit: &str, si: &str) -> bool {
    unit == si
        || (si == "°C" && unit.eq_ignore_ascii_case("degC"))
        || (si == "1" && (unit.is_empty() || unit == "-"))
}

/// Parses a load profile from CSV text (`;`-separated, UTF-8).
///
/// The first line that is neither empty nor a comment (`#`) is the header:
/// `time [s];<parameter> [<unit>];…` with [`ProjectParameter`] names and their SI units
/// ([`ProjectParameter::unit`]; `°C` may be written `degC`, a dimensionless unit `1`, `-` or
/// empty). Every following non-empty, non-comment line is one row: the time in s and one
/// value per parameter, as decimal numbers with a point (`1.5e3`). The result has step
/// interpolation, `repeat` 1 and no options; set them on the returned value.
///
/// Pure function on text: the caller reads the file.
///
/// # Errors
///
/// [`IoError::Invalid`] naming the line and column (1-based) for a missing header, a missing
/// or wrong unit, an unknown or repeated parameter, a wrong number of fields or a value that
/// is not a finite number; the profile then also passes [`ProjectLoadProfile::validate`].
/// Never panics.
///
/// The parameters of an own circuit need its units: [`parse_load_profile_csv_for`].
pub fn parse_load_profile_csv(text: &str) -> Result<ProjectLoadProfile, IoError> {
    parse_csv(text, None)
}

/// [`parse_load_profile_csv`] for `project`: with an own circuit a column can also be a parameter of a
/// symbol, `<symbol>.<parameter> [<unit>]`, e.g. `Iload.value [A]` ([`CircuitChannel`]). The columns may
/// have any order.
///
/// # Errors
///
/// As [`parse_load_profile_csv`]; also for a symbol or parameter that the schematic does not have.
pub fn parse_load_profile_csv_for(
    text: &str,
    project: &Project,
) -> Result<ProjectLoadProfile, IoError> {
    parse_csv(text, Some(project))
}

/// A column of the CSV format.
#[derive(PartialEq)]
enum Column {
    Parameter(ProjectParameter),
    Circuit(CircuitChannel),
}

fn parse_csv(text: &str, project: Option<&Project>) -> Result<ProjectLoadProfile, IoError> {
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(k, l)| (k + 1, l.trim_start_matches('\u{feff}').trim()))
        .filter(|(_, l)| !l.is_empty() && !l.starts_with('#'));
    let (header_line, header) = lines
        .next()
        .ok_or_else(|| csv_error(1, 1, "no header line `time [s];<parameter> [<unit>];…`"))?;
    let fields: Vec<&str> = header.split(';').collect();
    let (name, unit) = split_header(fields[0]);
    if name != "time" {
        return Err(csv_error(
            header_line,
            1,
            format!("first column must be `time [s]`, got `{}`", fields[0]),
        ));
    }
    if unit != Some("s") {
        return Err(csv_error(
            header_line,
            1,
            "the time column needs the unit [s]",
        ));
    }
    let mut channels = Vec::with_capacity(fields.len() - 1);
    for (k, f) in fields.iter().enumerate().skip(1) {
        let col = k + 1;
        let (name, unit) = split_header(f);
        let unknown = || csv_error(header_line, col, format!("unknown parameter `{name}`"));
        // A symbol name may contain a point, a parameter key does not.
        let (p, si) = match (ProjectParameter::from_name(name), name.rsplit_once('.')) {
            (Some(p), _) => (Column::Parameter(p), p.unit()),
            (None, Some((symbol, parameter))) => {
                let c = CircuitChannel {
                    symbol: symbol.trim().to_string(),
                    parameter: parameter.trim().to_string(),
                };
                let unit = c.unit(project.ok_or_else(unknown)?);
                let unit = unit.map_err(|e| csv_error(header_line, col, e))?;
                (Column::Circuit(c), unit)
            }
            _ => return Err(unknown()),
        };
        match unit {
            Some(u) if unit_matches(u, si) => {}
            Some(u) => {
                return Err(csv_error(
                    header_line,
                    col,
                    format!("unit [{u}] of {name}: expected [{si}] (SI)"),
                ))
            }
            None => {
                return Err(csv_error(
                    header_line,
                    col,
                    format!("{name} needs its unit in the header: `{name} [{si}]`"),
                ))
            }
        }
        if channels.contains(&p) {
            return Err(csv_error(
                header_line,
                col,
                format!("parameter {name} is listed twice"),
            ));
        }
        channels.push(p);
    }
    let mut time = Vec::new();
    let mut values = Vec::new();
    for (line, l) in lines {
        let fields: Vec<&str> = l.split(';').collect();
        if fields.len() != channels.len() + 1 {
            return Err(csv_error(
                line,
                1,
                format!(
                    "{} fields, the header has {}",
                    fields.len(),
                    channels.len() + 1
                ),
            ));
        }
        let mut row = Vec::with_capacity(channels.len());
        for (k, f) in fields.iter().enumerate() {
            let x: f64 = f
                .trim()
                .parse()
                .map_err(|_| csv_error(line, k + 1, format!("`{}` is not a number", f.trim())))?;
            if !x.is_finite() {
                return Err(csv_error(
                    line,
                    k + 1,
                    format!("{x} is not a finite number"),
                ));
            }
            if k == 0 {
                time.push(x);
            } else {
                row.push(x);
            }
        }
        values.push(row);
    }
    // The project's parameters first, then those of the circuit, each in the order of the file.
    let place = |k: &usize| matches!(channels[*k], Column::Circuit(_));
    let mut order: Vec<usize> = (0..channels.len()).collect();
    order.sort_by_key(place);
    let values = (values.into_iter())
        .map(|row: Vec<f64>| order.iter().map(|&k| row[k]).collect())
        .collect();
    let (mut parameters, mut circuit_channels) = (Vec::new(), Vec::new());
    for c in channels {
        match c {
            Column::Parameter(p) => parameters.push(p),
            Column::Circuit(c) => circuit_channels.push(c),
        }
    }
    let p = ProjectLoadProfile {
        channels: parameters,
        circuit_channels,
        time,
        values,
        interpolation: ProfileInterpolation::Step,
        repeat: 1,
        h_max: None,
        c_sink: None,
        record_every: None,
        rainflow_hysteresis: None,
        lifetime: None,
    };
    p.validate()?;
    Ok(p)
}

/// Writes the time series of `profile` as CSV in the format of [`parse_load_profile_csv`]
/// (header with SI units, shortest round-trip number format); parsing the text gives the same
/// channels, times and values. Interpolation, `repeat` and the options are not written. The columns of
/// an own circuit have no unit here: [`load_profile_csv_for`].
pub fn load_profile_csv(profile: &ProjectLoadProfile) -> String {
    write_csv(profile, |_| None)
}

/// [`load_profile_csv`] of a profile of `project`: the parameters of its own circuit have their units
/// too, as [`parse_load_profile_csv_for`] needs them.
pub fn load_profile_csv_for(profile: &ProjectLoadProfile, project: &Project) -> String {
    write_csv(profile, |c| c.unit(project).ok())
}

fn write_csv(
    profile: &ProjectLoadProfile,
    unit: impl Fn(&CircuitChannel) -> Option<&'static str>,
) -> String {
    let mut s = String::from("time [s]");
    for c in &profile.channels {
        s.push_str(&format!(";{c} [{}]", c.unit()));
    }
    for c in &profile.circuit_channels {
        s.push_str(&format!(";{c}"));
        if let Some(u) = unit(c) {
            s.push_str(&format!(" [{u}]"));
        }
    }
    s.push('\n');
    for (t, row) in profile.time.iter().zip(&profile.values) {
        s.push_str(&format!("{t:?}"));
        for v in row {
            s.push_str(&format!(";{v:?}"));
        }
        s.push('\n');
    }
    s
}

/// Result of [`evaluate_mission`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissionEvaluation {
    /// [`crate::PartRef::id`] of each heat source of the result, in study order (buck / half
    /// bridge and boost: high side, low side; B6: six IGBTs, then six diodes). Own circuit: the names of
    /// the devices as in [`crate::CircuitDeviceResult::name`].
    pub devices: Vec<String>,
    /// The core's mission result (junction temperatures in °C, losses in W, energies in J,
    /// rainflow cycles; series indexed like `devices`).
    pub result: MissionResult,
    /// Lifetime per entry of `devices` (Miner damage over the mission,
    /// `jouleon_core::mission::mission_lifetime`) when `load_profile.lifetime` is set: a result
    /// for every semiconductor, `None` for the inductor. Empty without a lifetime model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifetime: Vec<Option<LifetimeResult>>,
}

/// Device parameters of the loss function.
enum Devices {
    Mosfets(MosfetParams, MosfetParams),
    Boost(BoostRectifier, MosfetParams),
    B6(IgbtParams, DiodeParams),
    /// Flyback switch and rectifier (a MOSFET rectifier as its diode equivalent).
    Flyback(MosfetParams, DiodeParams),
    /// Push-pull switches a, b and rectifiers a, b.
    PushPull([MosfetParams; 2], [DiodeParams; 2]),
    /// Full bridge: primary switches and rectifiers (`evaluate::full_bridge_parts`).
    FullBridge(Box<FullBridgeParts>),
    /// The eight DAB switches in core position order.
    Dab(Vec<MosfetParams>),
    /// The eight resonant-converter switches in core position order.
    Resonant(Vec<MosfetParams>),
}

/// [`evaluate_mission_observed`] without an observer.
///
/// # Errors
///
/// As [`evaluate_mission_observed`].
pub fn evaluate_mission(doc: &ProjectDocument) -> Result<MissionEvaluation, IoError> {
    evaluate_mission_observed(doc, &mut |_| Control::Continue)
}

/// Runs simulation mode 4 of a project: its `load_profile` over a transient thermal model of
/// its thermal setup (module docs).
///
/// Thermal model (`jouleon_core::thermal::ThermalTransient`, exact exponential scheme):
/// - `per_device`: each device's junction-to-case Foster model (project override or library)
///   converted to its Cauer ladder (`Foster::to_cauer`), the last stage connected through a
///   massless case node and `r_case_ambient` to ambient (no coupling between devices). Its
///   steady state is the mode-1 R_th,ja = Σ R_Foster + R_case-ambient.
/// - `shared_heatsink`: `ThermalTransient::shared_heatsink` with the heat-sink capacity
///   `load_profile.c_sink` (J/K, default 0).
///
/// `observer` gets the core's progress after every step; [`Control::Stop`] cancels
/// ([`IoError::Calculation`] with `Error::Cancelled`).
///
/// # Errors
///
/// [`IoError::Invalid`] for a project without `load_profile`, a channel that the project does
/// not have, or the errors of [`crate::evaluate`] when resolving parts and thermal entries;
/// [`IoError::Unsupported`] for combinations that `evaluate` does not support either (B6 with
/// per-device paths, a heat sink with other devices than the study's);
/// [`IoError::Calculation`] for the core's profile, option, loss and thermal errors (incl.
/// thermal runaway). Never panics.
pub fn evaluate_mission_observed(
    doc: &ProjectDocument,
    observer: &mut dyn FnMut(MissionProgress) -> Control,
) -> Result<MissionEvaluation, IoError> {
    doc.validate()?;
    let project = &doc.project;
    let spec = project.load_profile.as_ref().ok_or_else(|| {
        IoError::Invalid("the project has no load_profile (simulation mode 4)".into())
    })?;
    let profile = spec.to_core()?;
    if matches!(project.study, Study::Circuit { .. }) {
        return circuit_mission(doc, spec, &profile, observer);
    }
    // Every channel must exist for this project (fails early, before the first step).
    let mut work = project.clone();
    for (c, &ch) in spec.channels.iter().enumerate() {
        set_parameter(&mut work, ch, profile.values[0][c])?;
    }
    let t_ambient = match &project.thermal {
        ThermalSetup::PerDevice { t_ambient, .. }
        | ThermalSetup::SharedHeatsink { t_ambient, .. } => *t_ambient,
    };
    let c_sink = spec.c_sink.unwrap_or(0.0);
    let calc = IoError::Calculation;
    let (devices, ids, mut thermal) = match &project.study {
        Study::Buck {
            high_side,
            low_side,
            ..
        }
        | Study::HalfBridge {
            high_side,
            low_side,
            ..
        } => {
            let (hs, ls, setup, _) = mosfet_pair(project, &doc.components, high_side, low_side)?;
            let model = match setup {
                MosfetThermal::Shared(sink) => {
                    ThermalTransient::shared_heatsink(&sink, c_sink, ThermalScheme::Exponential)
                        .map_err(calc)?
                }
                MosfetThermal::PerDevice(_) => per_device_model(
                    project,
                    &[(high_side, &hs.z_th_jc), (low_side, &ls.z_th_jc)],
                )?,
            };
            (
                Devices::Mosfets(hs.electrical, ls.electrical),
                vec![high_side.clone(), low_side.clone()],
                model,
            )
        }
        Study::Boost {
            high_side,
            low_side,
            ..
        } => {
            let p = boost_parts(project, &doc.components, high_side, low_side)?;
            let (setup, _) = two_device_thermal(
                project,
                (high_side, &p.z_rectifier),
                (low_side, &p.z_low_side),
            )?;
            let model = match setup {
                MosfetThermal::Shared(sink) => {
                    ThermalTransient::shared_heatsink(&sink, c_sink, ThermalScheme::Exponential)
                        .map_err(calc)?
                }
                MosfetThermal::PerDevice(_) => per_device_model(
                    project,
                    &[(high_side, &p.z_rectifier), (low_side, &p.z_low_side)],
                )?,
            };
            (
                Devices::Boost(p.rectifier, p.low_side),
                vec![high_side.clone(), low_side.clone()],
                model,
            )
        }
        Study::B6 { igbts, diodes, .. } => {
            let (igbt, diode, sink, _) = b6_setup(project, &doc.components, igbts, diodes)?;
            let model =
                ThermalTransient::shared_heatsink(&sink, c_sink, ThermalScheme::Exponential)
                    .map_err(calc)?;
            let ids = igbts.iter().chain(diodes.iter()).cloned().collect();
            (Devices::B6(igbt, diode), ids, model)
        }
        Study::Flyback {
            switch, rectifier, ..
        } => {
            let (s, r, placed) =
                crate::isolated::flyback_parts(project, &doc.components, switch, rectifier)?;
            let model = placed_model(project, &placed, c_sink)?;
            let ids = placed.iter().map(|p| p.id.clone()).collect();
            (Devices::Flyback(s, r), ids, model)
        }
        Study::PushPull {
            switches,
            rectifier,
            ..
        } => {
            let (s, r, placed) =
                crate::isolated::push_pull_parts(project, &doc.components, switches, rectifier)?;
            let model = placed_model(project, &placed, c_sink)?;
            let ids = placed.iter().map(|p| p.id.clone()).collect();
            (Devices::PushPull(s, r), ids, model)
        }
        Study::FullBridge {
            primary, rectifier, ..
        } => {
            let parts = full_bridge_parts(project, &doc.components, primary, rectifier)?;
            let model = match full_bridge_thermal(project, &parts)?.0 {
                FullBridgeThermal::Shared(sink) => {
                    ThermalTransient::shared_heatsink(&sink, c_sink, ThermalScheme::Exponential)
                        .map_err(calc)?
                }
                FullBridgeThermal::PerDevice(_) => {
                    let list: Vec<(&String, &Foster)> = parts
                        .ids
                        .iter()
                        .map(|(id, _)| id)
                        .zip(&parts.z_th_jc)
                        .collect();
                    per_device_model(project, &list)?
                }
            };
            let ids = parts.ids.iter().map(|(id, _)| id.clone()).collect();
            (Devices::FullBridge(Box::new(parts)), ids, model)
        }
        Study::Dab {
            primary, secondary, ..
        } => {
            let ids = crate::dab::dab_ids(primary, secondary);
            let switches = crate::dab::dab_switches(project, &doc.components, &ids)?;
            let model = match crate::dab::dab_thermal(project, &ids, &switches)?.0 {
                crate::dab::DabThermal::Shared(sink) => {
                    ThermalTransient::shared_heatsink(&sink, c_sink, ThermalScheme::Exponential)
                        .map_err(calc)?
                }
                crate::dab::DabThermal::PerDevice(_) => {
                    let parts: Vec<(&String, &Foster)> = ids
                        .iter()
                        .zip(switches.iter().map(|s| &s.z_th_jc))
                        .collect();
                    per_device_model(project, &parts)?
                }
            };
            let params = switches.into_iter().map(|s| s.electrical).collect();
            (Devices::Dab(params), ids, model)
        }
        Study::Cllc { .. } | Study::BidirectionalCll { .. } => {
            let (_, ids) = crate::resonant::resonant_study(&project.study)
                .ok_or_else(|| IoError::Invalid("not a resonant study".into()))?;
            let switches = crate::resonant::resonant_switches(project, &doc.components, &ids)?;
            let model = match crate::resonant::resonant_thermal(project, &ids, &switches)?.0 {
                crate::resonant::ResonantThermal::Shared(sink) => {
                    ThermalTransient::shared_heatsink(&sink, c_sink, ThermalScheme::Exponential)
                        .map_err(calc)?
                }
                crate::resonant::ResonantThermal::PerDevice(_) => {
                    let parts: Vec<(&String, &Foster)> = ids
                        .iter()
                        .zip(switches.iter().map(|s| &s.z_th_jc))
                        .collect();
                    per_device_model(project, &parts)?
                }
            };
            let params = switches.into_iter().map(|s| s.electrical).collect();
            (Devices::Resonant(params), ids, model)
        }
        Study::Circuit { .. } => return Err(crate::evaluate::circuit_unsupported()),
    };
    // The filter inductor as an attached one-node model (one-way, as in mode 1).
    let n_main = ids.len();
    let mut ids = ids;
    let (inductor, attached) = match project.study.inductor() {
        Some(l) => {
            let reference = match (l.thermal.reference, &project.thermal) {
                (ThermalReference::Ambient, _) => AttachedReference::Ambient,
                // Node numbering of `SharedHeatsink::transient_network`: the sink is node 2n.
                (ThermalReference::Heatsink, ThermalSetup::SharedHeatsink { .. }) => {
                    AttachedReference::Node(2 * n_main)
                }
                (ThermalReference::Heatsink, ThermalSetup::PerDevice { .. }) => {
                    return Err(IoError::Invalid(
                        "study.inductor.thermal.reference = heatsink needs a shared_heatsink \
                         thermal setup"
                            .into(),
                    ))
                }
            };
            ids.push(INDUCTOR_DEVICE.to_string());
            (
                Some(crate::evaluate::inductor_params(l)?),
                vec![AttachedThermal {
                    r_th: l.thermal.r_th,
                    c_th: l.thermal.c_th.unwrap_or(0.0),
                    reference,
                }],
            )
        }
        None => (None, Vec::new()),
    };
    let channels = spec.channels.clone();
    let loss_fn = |_t: f64, op: &[f64], t_j: &[f64]| -> jouleon_core::Result<Vec<f64>> {
        for (&ch, &x) in channels.iter().zip(op) {
            set_parameter(&mut work, ch, x).map_err(to_core_error)?;
        }
        let mut p = step_losses(&work, &devices, &t_j[..n_main]).map_err(to_core_error)?;
        if let Some(params) = &inductor {
            p.push(inductor_step_loss(&work, params, t_j[n_main]).map_err(to_core_error)?);
        }
        Ok(p)
    };
    let options = spec.mission_options(t_ambient);
    let result = simulate_mission_attached(
        &profile,
        &mut thermal,
        &attached,
        loss_fn,
        &options,
        observer,
    )
    .map_err(calc)?;
    let lifetime = match &spec.lifetime {
        Some(model) => {
            let sources: Vec<usize> = (0..n_main).collect();
            let mut l: Vec<Option<LifetimeResult>> =
                mission_lifetime(model, &result, &sources, profile.duration())
                    .map_err(calc)?
                    .into_iter()
                    .map(Some)
                    .collect();
            l.resize(ids.len(), None);
            l
        }
        None => Vec::new(),
    };
    Ok(MissionEvaluation {
        devices: ids,
        result,
        lifetime,
    })
}

/// Largest distance in K of a junction temperature from that of a simulation whose waveforms are used
/// for it. The device models always use the present temperature; the waveforms depend on it only through
/// the on-state voltages. A resistor with a temperature coefficient has its own, finer measure
/// ([`jouleon_core::circuit::operating_points`]).
const REFRESH: f64 = 20.0;

/// Largest number of simulations of a load profile of an own circuit.
pub const MAX_PROFILE_SIMULATIONS: usize = 200;

/// Simulation mode 4 of an own circuit (module docs).
fn circuit_mission(
    doc: &ProjectDocument,
    spec: &ProjectLoadProfile,
    profile: &LoadProfile,
    observer: &mut dyn FnMut(MissionProgress) -> Control,
) -> Result<MissionEvaluation, IoError> {
    let project = &doc.project;
    let calc = IoError::Calculation;
    let invalid = |m: String| IoError::Invalid(format!("load profile: {m}"));
    let run_error = |e: CircuitRunError| match e {
        CircuitRunError::Solver(e) => IoError::Calculation(e),
        e => IoError::Invalid(e.to_string()),
    };
    let Study::Circuit {
        schematic,
        junction_temperature,
        ..
    } = &project.study
    else {
        return Err(crate::evaluate::circuit_unsupported());
    };
    if junction_temperature.is_some() {
        return Err(invalid(
            "it calculates the junction temperatures: remove the fixed junction temperature of the \
             study"
                .into(),
        ));
    }
    if let Some(p) = (spec.channels.iter()).find(|p| **p != ProjectParameter::AmbientTemperature) {
        return Err(invalid(format!(
            "an own circuit has no parameter {p}: use the parameters of its symbols"
        )));
    }
    for (k, c) in spec.circuit_channels.iter().enumerate() {
        crate::circuit_project::check_circuit_target(project, &c.symbol, &c.parameter)
            .map_err(|m| IoError::Invalid(format!("load_profile.circuit_channels[{k}]: {m}")))?;
        if (schematic.symbols.iter()).any(|s| s.name == c.symbol && s.data.kind().is_thermal()) {
            return Err(invalid(format!(
                "{c}: the thermal network does not change with time"
            )));
        }
    }
    let devs = devices(project, &doc.components, schematic).map_err(run_error)?;
    if devs.is_empty() {
        return Err(invalid(
            "it needs a semiconductor with a library part or a resistor with a symbol for its heat"
                .into(),
        ));
    }
    let netlist = (schematic.to_circuit()).map_err(|e| IoError::Invalid(e.to_string()))?;
    let c_sink = Some(spec.c_sink.unwrap_or(0.0));
    let net = device_network(&project.thermal, schematic, &netlist.thermal, &devs, c_sink);
    let net = net.map_err(run_error)?.thermal;
    let mut thermal =
        ThermalTransient::network(&net.network, &net.device_nodes, ThermalScheme::Exponential)
            .map_err(calc)?;
    let specs: Vec<DeviceSpec> = devs.iter().map(|d| d.spec.clone()).collect();
    let observer = RefCell::new(observer);
    let last = Cell::new(MissionProgress::start(profile.duration()));
    let mut work = project.clone();
    // Last operating point and its periodic state, the start for the same point at other temperatures.
    let (mut point, mut warm) = (Vec::new(), None);
    let mut simulate = |op: &[f64], t_j: &[f64]| -> Result<OperatingPointRun, IoError> {
        if point != op {
            (point, warm) = (op.to_vec(), None);
        }
        for (c, &x) in spec.circuit_channels.iter().zip(op) {
            set_circuit_target(&mut work, &c.symbol, &c.parameter, x).map_err(invalid)?;
        }
        let Study::Circuit {
            schematic,
            analysis,
            ..
        } = &work.study
        else {
            return Err(crate::evaluate::circuit_unsupported());
        };
        let now = devices(&work, &doc.components, schematic).map_err(run_error)?;
        if now.iter().zip(&specs).any(|(d, s)| d.spec != *s) {
            return Err(invalid(
                "a channel cannot change the model of a semiconductor or of a resistor that heats the thermal \
                 network"
                    .into(),
            ));
        }
        let netlist = (schematic.to_circuit()).map_err(|e| IoError::Invalid(e.to_string()))?;
        let plan = Plan::new(analysis, schematic, &netlist).map_err(run_error)?;
        let mut circuit = netlist.circuit;
        apply_junction_temperatures(&mut circuit, &specs, t_j).map_err(calc)?;
        // The time stands still while the circuit runs; the observer can still stop it.
        let (waveforms, window, _) = plan
            .integrate(&circuit, &mut warm, &mut |_| {
                (observer.borrow_mut())(last.get())
            })
            .map_err(|e| run_error(plan.error(e)))?;
        Ok((circuit, waveforms, window))
    };
    let mut losses =
        OperatingPointLosses::new(&specs, REFRESH, MAX_PROFILE_SIMULATIONS, |op, t_j| {
            simulate(op, t_j).map_err(to_core_error)
        })
        .map_err(calc)?;
    let first = spec.channels.len();
    let result = simulate_mission_attached(
        profile,
        &mut thermal,
        &[],
        |_, op, t_j| {
            let l = losses.losses(&op[first..], t_j)?;
            Ok(l.devices.iter().map(|d| d.losses.total()).collect())
        },
        &spec.mission_options(net.t_ambient),
        &mut |p| {
            last.set(p);
            (observer.borrow_mut())(p)
        },
    )
    .map_err(calc)?;
    let sources: Vec<usize> = (0..specs.len()).collect();
    let lifetime = match &spec.lifetime {
        // The models are those of bond wires and solder: not for a resistor.
        Some(model) => mission_lifetime(model, &result, &sources, profile.duration())
            .map_err(calc)?
            .into_iter()
            .zip(&devs)
            .map(|(l, d)| (!d.is_resistor()).then_some(l))
            .collect(),
        None => Vec::new(),
    };
    Ok(MissionEvaluation {
        devices: specs.iter().map(|s| s.name.clone()).collect(),
        result,
        lifetime,
    })
}

/// Device name of the filter inductor in [`MissionEvaluation::devices`].
pub const INDUCTOR_DEVICE: &str = "inductor";

/// Inductor loss in W of the study of `project` at the winding temperature `t` in °C with the
/// step's operating point (`BuckOperatingPoint::inductor_losses` of the core, for the other
/// topologies `InductorWaveform::losses`).
fn inductor_step_loss(project: &Project, params: &InductorParams, t: f64) -> Result<f64, IoError> {
    let Study::Buck {
        operating_point, ..
    } = &project.study
    else {
        return Ok(crate::passives::study_inductor_waveform(project)?
            .losses(params, t, None)
            .map_err(IoError::Calculation)?
            .losses
            .total());
    };
    Ok(operating_point
        .operating_point()?
        .inductor_losses(params, t)
        .map_err(IoError::Calculation)?
        .total())
}

/// The core error inside an [`IoError`] (or an `InvalidParameter` with its text).
fn to_core_error(e: IoError) -> jouleon_core::Error {
    match e {
        IoError::Calculation(e) => e,
        other => jouleon_core::Error::InvalidParameter(other.to_string()),
    }
}

/// Mode-1 device losses in W of the study of `project` at the junction temperatures `t_j`
/// (°C, study order), from the core's loss functions of the topology.
fn step_losses(project: &Project, devices: &Devices, t_j: &[f64]) -> Result<Vec<f64>, IoError> {
    let calc = IoError::Calculation;
    match (&project.study, devices) {
        (
            Study::Buck {
                operating_point, ..
            },
            Devices::Mosfets(hs, ls),
        ) => {
            let l = operating_point
                .operating_point()?
                .losses(hs, ls, (t_j[0], t_j[1]))
                .map_err(calc)?;
            Ok(vec![l.high_side.total(), l.low_side.total()])
        }
        (
            Study::HalfBridge {
                operating_point, ..
            },
            Devices::Mosfets(hs, ls),
        ) => {
            let l = operating_point
                .losses(hs, ls, (t_j[0], t_j[1]))
                .map_err(calc)?;
            Ok(vec![l.high_side.losses.total(), l.low_side.losses.total()])
        }
        (
            Study::Boost {
                operating_point, ..
            },
            Devices::Boost(rectifier, low_side),
        ) => {
            let l = operating_point
                .losses(rectifier, low_side, (t_j[0], t_j[1]))
                .map_err(calc)?;
            Ok(vec![l.high_side.total(), l.low_side.total()])
        }
        (
            Study::B6 {
                operating_point, ..
            },
            Devices::B6(igbt, diode),
        ) => t_j
            .iter()
            .enumerate()
            .map(|(k, &t)| {
                let l = if k < 6 {
                    operating_point.igbt_losses(igbt, t)
                } else {
                    operating_point.diode_losses(diode, t)
                };
                l.map(|l| l.total()).map_err(calc)
            })
            .collect(),
        (
            Study::Flyback {
                operating_point, ..
            },
            Devices::Flyback(s, r),
        ) => {
            let l = operating_point
                .losses(s, r, (t_j[0], t_j[1]))
                .map_err(calc)?;
            // The clamp loss heats the clamp resistor, not a junction.
            Ok(vec![l.switch.total(), l.rectifier.total()])
        }
        (
            Study::PushPull {
                operating_point, ..
            },
            Devices::PushPull(s, r),
        ) => {
            let l = operating_point
                .losses(s, r, [t_j[0], t_j[1], t_j[2], t_j[3]])
                .map_err(calc)?;
            Ok(l.switches
                .iter()
                .chain(&l.rectifiers)
                .map(|x| x.total())
                .collect())
        }
        (
            Study::FullBridge {
                operating_point, ..
            },
            Devices::FullBridge(p),
        ) => {
            let t: [f64; 8] = t_j.try_into().map_err(|_| {
                IoError::Invalid("full bridge: eight junction temperatures expected".into())
            })?;
            let l = operating_point
                .losses(&p.primary, &p.rectifier, &t)
                .map_err(calc)?;
            Ok(l.devices().iter().map(Losses::total).collect())
        }
        (
            Study::Dab {
                operating_point, ..
            },
            Devices::Dab(switches),
        ) => Ok(operating_point
            .losses(switches, t_j)
            .map_err(calc)?
            .switch_totals()),
        (Study::Cllc { .. } | Study::BidirectionalCll { .. }, Devices::Resonant(switches)) => {
            let (op, _) = crate::resonant::resonant_study(&project.study)
                .ok_or_else(|| IoError::Invalid("not a resonant study".into()))?;
            Ok(op.losses(switches, t_j).map_err(calc)?.switch_totals())
        }
        _ => Err(IoError::Invalid(
            "the study changed its topology during the mission".into(),
        )),
    }
}

/// Transient model of the resolved devices of a flyback / push-pull study: a shared heat sink
/// with exactly these devices, or per-device paths ([`per_device_model`]).
fn placed_model(
    project: &Project,
    placed: &[crate::isolated::Placed],
    c_sink: f64,
) -> Result<ThermalTransient, IoError> {
    let calc = IoError::Calculation;
    match &project.thermal {
        ThermalSetup::SharedHeatsink {
            r_sink_ambient,
            devices: mounts,
            ..
        } => {
            if mounts.len() != placed.len() {
                return Err(IoError::Unsupported(format!(
                    "heat sink with {} devices: the study needs exactly its {} devices on it",
                    mounts.len(),
                    placed.len()
                )));
            }
            let devices = placed
                .iter()
                .map(|p| {
                    let m = mounts.iter().find(|m| m.part == p.id).ok_or_else(|| {
                        IoError::Invalid(format!("part \"{}\" has no thermal entry", p.id))
                    })?;
                    Ok(jouleon_core::thermal::HeatsinkDevice {
                        junction_case: junction_case(&m.junction_case, &p.z_th_jc)?,
                        r_case_sink: m.r_case_sink,
                    })
                })
                .collect::<Result<Vec<_>, IoError>>()?;
            let sink = jouleon_core::thermal::SharedHeatsink {
                devices,
                r_sink_ambient: *r_sink_ambient,
            };
            ThermalTransient::shared_heatsink(&sink, c_sink, ThermalScheme::Exponential)
                .map_err(calc)
        }
        ThermalSetup::PerDevice { .. } => {
            let parts: Vec<(&String, &Foster)> =
                placed.iter().map(|p| (&p.id, &p.z_th_jc)).collect();
            per_device_model(project, &parts)
        }
    }
}

/// Transient model of per-device thermal paths: for each `(placement id, library Z_th,jc)`
/// the Cauer ladder of its junction-to-case model, a massless case node and `r_case_ambient`
/// to ambient (directly to ambient when it is 0). Heat source k = junction of device k.
fn per_device_model(
    project: &Project,
    parts: &[(&String, &Foster)],
) -> Result<ThermalTransient, IoError> {
    let ThermalSetup::PerDevice { devices, .. } = &project.thermal else {
        return Err(IoError::Invalid(
            "expected a per_device thermal setup".into(),
        ));
    };
    let calc = IoError::Calculation;
    let mut paths = Vec::with_capacity(parts.len());
    for (id, lib) in parts {
        let d = devices
            .iter()
            .find(|d| &d.part == *id)
            .ok_or_else(|| IoError::Invalid(format!("part \"{id}\" has no thermal entry")))?;
        let ladder = junction_case(&d.junction_case, lib)?
            .to_cauer()
            .map_err(calc)?;
        if ladder.elements.is_empty() {
            return Err(IoError::Invalid(format!(
                "part \"{id}\": the junction-to-case model has no thermal resistance"
            )));
        }
        paths.push((ladder, d.r_case_ambient));
    }
    let nodes: usize = paths
        .iter()
        .map(|(l, r)| l.elements.len() + usize::from(*r > 0.0))
        .sum();
    let mut net = ThermalNetwork::new(nodes);
    let mut sources = Vec::with_capacity(paths.len());
    let mut next = 0;
    for (ladder, r_case) in &paths {
        sources.push(next);
        let n = ladder.elements.len();
        for (s, stage) in ladder.elements.iter().enumerate() {
            let node = next + s;
            net.add_capacitance(node, stage.c).map_err(calc)?;
            let to = if s + 1 < n {
                Some(node + 1)
            } else if *r_case > 0.0 {
                Some(next + n)
            } else {
                None
            };
            net.add_resistance(Some(node), to, stage.r).map_err(calc)?;
        }
        if *r_case > 0.0 {
            net.add_resistance(Some(next + n), None, *r_case)
                .map_err(calc)?;
            next += n + 1;
        } else {
            next += n;
        }
    }
    ThermalTransient::network(&net, &sources, ThermalScheme::Exponential).map_err(calc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_round_trip_and_errors() {
        let text = "# drive cycle\ntime [s];load_current [A];ambient_temperature [degC]\n\
                    0;10;25\n1.5;20.5;30\n\n3e1;0;35\n";
        let p = parse_load_profile_csv(text).unwrap();
        assert_eq!(
            p.channels,
            [
                ProjectParameter::LoadCurrent,
                ProjectParameter::AmbientTemperature
            ]
        );
        assert_eq!(p.time, [0.0, 1.5, 30.0]);
        assert_eq!(p.values[1], [20.5, 30.0]);
        let again = parse_load_profile_csv(&load_profile_csv(&p)).unwrap();
        assert_eq!(again, p);

        for (bad, line, col) in [
            ("", 1, 1),
            ("time;load_current [A]\n0;1\n", 1, 1),
            ("t [s];load_current [A]\n", 1, 1),
            ("time [s];load_current [mA]\n0;1\n", 1, 2),
            ("time [s];load_current\n0;1\n", 1, 2),
            ("time [s];i_out [A]\n0;1\n", 1, 2),
            ("time [s];turns [1];turns [-]\n", 1, 3),
            ("time [s];load_current [A]\n0;1\n1;2;3\n", 3, 1),
            ("time [s];load_current [A]\n0;1,5\n", 2, 2),
            ("time [s];load_current [A]\n0;NaN\n", 2, 2),
            ("time [s];load_current [A]\nx;1\n", 2, 1),
        ] {
            let e = parse_load_profile_csv(bad).unwrap_err().to_string();
            assert!(
                e.contains(&format!("line {line}, column {col}:")),
                "{bad:?}: {e}"
            );
        }
        // Truncated input never panics.
        for k in 0..text.len() {
            if text.is_char_boundary(k) {
                let _ = parse_load_profile_csv(&text[..k]);
            }
        }
    }
}
