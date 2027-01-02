//! Own-circuit project runs with library parts, thermal setup and parameter sweep (since
//! format version 10).
//!
//! A diode, MOSFET or IGBT symbol of the project's schematic may name a part placement
//! ([`Symbol::part`] → [`PartRef::id`]). [`simulate_circuit_project`] maps such a symbol to a
//! `jouleon_core` [`DeviceSpec`] with the datasheet model of the library part, maps the
//! project's [`ThermalSetup`] to a [`ThermalNetwork`] and calls
//! `jouleon_core::circuit::electro_thermal::simulate_electro_thermal`, which sets the
//! on-state parameters at the junction temperature, simulates and evaluates the losses.
//!
//! **Devices** (one junction temperature each):
//! - MOSFET symbol + library MOSFET: channel R_DS(on)(T_j) and E_on/E_off of the part. The
//!   library MOSFET records have no body-diode model, so a body diode drawn on the symbol keeps
//!   its own values as a temperature-independent diode model (V_F0 = `v_f0`, r_F = `r_on`,
//!   no reverse recovery); its conduction loss heats the MOSFET's junction.
//! - IGBT symbol + library IGBT record: the IGBT, and its antiparallel diode (if drawn) as a
//!   second device `"<name>.diode"` with the record's freewheeling-diode model.
//! - Diode symbol + library IGBT record (kind `diode`): the record's freewheeling diode.
//!
//! - Resistor symbol with a symbol for its heat ([`SymbolData::DeviceHeat`], since format version 24,
//!   jouleon/jouleon#474): a heat source of the drawn network without library part,
//!   P = R(T)·I_rms². Its results are apart from those of the semiconductors ([`CircuitResistorResult`]).
//!
//! Switching and recovery energies are scaled with each event's simulated blocking voltage
//! (`DeviceSpec::v_commutation` = `None`).
//!
//! **Thermal network** (steady state, resistances only): each symbol with a part has a case
//! node; each of its devices a junction node joined to the case by R_th,jc (the sum of the
//! junction-to-case Foster/Cauer resistances: the thermal entry's `junction_case` override for
//! the IGBT or MOSFET, else the library's Z_th,jc; an IGBT's diode always uses the library's
//! diode Z_th,jc). [`ThermalSetup::PerDevice`]: case → ambient by `r_case_ambient`;
//! [`ThermalSetup::SharedHeatsink`]: case → sink by `r_case_sink`, sink → ambient by
//! `r_sink_ambient`. A device with a symbol for its heat ([`SymbolData::DeviceHeat`], since format
//! version 20) sits on the thermal network drawn in the schematic instead, at its case or its junction.
//! With [`CircuitStudy`-level] `junction_temperature` set, every device, a heating resistor too, is
//! evaluated at that fixed temperature instead and the thermal setup is not used; without semiconductor the
//! setting has no effect.
//!
//! **Temperatures over time** (since format version 20): a transient with
//! [`CircuitAnalysis::junction_over_time`] calculates them while the circuit runs
//! ([`jouleon_core::circuit::thermal_run`]), with the junction-to-case Cauer ladders and all heat
//! capacities. A periodic steady state with thermal coupling gets the temperatures over its period after
//! the run, without feedback on the circuit within the period. A drawn network without semiconductor needs
//! no losses, so every run gives its temperatures over time; a transient starts from
//! [`JunctionOverTime::start`](crate::JunctionOverTime::start) or at the ambient temperature.
//!
//! This module only maps data; every formula is in `jouleon-core`.

use jouleon_core::circuit::electro_thermal::{
    apply_junction_temperatures, simulate_electro_thermal, CircuitElectroThermal, CircuitJunction,
};
use jouleon_core::circuit::losses::{DeviceSpec, ElementLosses, SwitchModel};
use jouleon_core::circuit::thermal_run::{
    periodic_junction_temperature, ThermalRunOptions, ThermalStart, ThermalTrace,
};
use jouleon_core::circuit::{Circuit, Control, ElementKind, Progress, SwitchingResult};
use jouleon_core::losses::{DiodeParams, EnergyScaling, TurnOnBasis};
use jouleon_core::thermal::Foster;
use jouleon_library::datasheet::LibraryRecord;
use jouleon_library::Library;
use serde::{Deserialize, Serialize};

use crate::circuit::{
    CircuitElementPower, CircuitRun, CircuitRunError, JunctionStart, Plan, RunExtra,
};
use crate::circuit_thermal::{device_network, heating_trace, DeviceNetwork};
use crate::document::resolve_component;
use crate::passive_loss::{needed_currents, passive_losses, PassiveLoss, PeriodCurrents};
use crate::schematic::{set_symbol_parameter, symbol_parameters, Schematic, Symbol, SymbolData};
use crate::{
    CircuitAnalysis, CircuitAnalysisMode, IoError, PartKind, PartRef, Project, ProjectDocument,
    ProjectSweep, ProjectSweepAxis, Study, SweepPointResult, SweepTarget, ThermalSetup,
};

/// Largest number of points of a [`CircuitSweep`].
pub const MAX_SWEEP_POINTS: usize = 200;

/// Project-level sweep target: the ambient temperature of the thermal setup in °C.
pub const SWEEP_T_AMBIENT: &str = "t_ambient";

/// Project-level sweep target: the fixed junction temperature in °C (sets
/// `junction_temperature`, so every point is evaluated at that T_j without thermal coupling).
pub const SWEEP_T_J: &str = "t_j";

/// Parameter sweep of an own-circuit study (the `sweep` object, since format version 10):
/// the study is run once per value with one parameter changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CircuitSweep {
    /// Name of the schematic symbol whose parameter is swept; empty for a project-level
    /// parameter ([`SWEEP_T_AMBIENT`], [`SWEEP_T_J`]).
    #[serde(default)]
    pub symbol: String,
    /// Parameter key: one of `jouleon_io::schematic::symbol_parameters` of the symbol (e.g.
    /// `r`, `value`, `f_sw`, `duty`), or a project-level key.
    pub parameter: String,
    /// Values in the SI unit of the parameter (°C for the temperatures), 1 to
    /// [`MAX_SWEEP_POINTS`] finite numbers, run in this order.
    pub values: Vec<f64>,
}

impl CircuitSweep {
    /// Structural check: a parameter key, 1 to [`MAX_SWEEP_POINTS`] finite values.
    pub fn validate(&self) -> Result<(), String> {
        if self.parameter.trim().is_empty() {
            return Err("sweep.parameter is blank".into());
        }
        if self.values.is_empty() || self.values.len() > MAX_SWEEP_POINTS {
            return Err(format!(
                "sweep needs 1 to {MAX_SWEEP_POINTS} values, has {}",
                self.values.len()
            ));
        }
        if let Some(k) = self.values.iter().position(|v| !v.is_finite()) {
            return Err(format!("sweep.values[{k}] is not finite"));
        }
        Ok(())
    }
}

/// Losses and junction temperature of one device of an own-circuit run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CircuitDeviceResult {
    /// Device name: the symbol name, or `<name>.diode` for the diode of an IGBT symbol.
    pub name: String,
    /// Index of the symbol in [`Schematic::symbols`].
    pub symbol: usize,
    /// [`PartRef::id`] of the symbol's part.
    pub part: String,
    /// Library id of the part.
    pub library_id: String,
    /// Conduction loss in W (period average over the window).
    pub conduction: f64,
    /// Switching loss (E_on + E_off) in W; 0 for a diode.
    pub switching: f64,
    /// Reverse-recovery loss in W.
    pub reverse_recovery: f64,
    /// As [`crate::DeviceResult::turn_on`], the misfit with the most energy in the averaging window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_on: Option<TurnOnBasis>,
    /// As [`crate::DeviceResult::recovery_free`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recovery_free: bool,
    /// Junction temperature in °C: the steady state, with temperatures over time
    /// ([`CircuitRun::thermal`]) the mean over the averaging window.
    pub t_j: f64,
    /// Highest junction temperature in °C in the averaging window; `None` without temperatures over
    /// time. The warnings refer to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_j_peak: Option<f64>,
    /// Maximum junction temperature T_j,max in °C of the part (since v2.7.0); `None` when
    /// the record states none. See [`CircuitProjectRun::warnings`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_j_max: Option<f64>,
}

impl CircuitDeviceResult {
    /// Total loss in W.
    pub fn total(&self) -> f64 {
        self.conduction + self.switching + self.reverse_recovery
    }
}

/// Loss and temperature of a resistor that heats the thermal network drawn in the schematic (since format
/// version 24).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CircuitResistorResult {
    /// Name of the symbol.
    pub name: String,
    /// Index of the symbol in [`Schematic::symbols`].
    pub symbol: usize,
    /// Loss in W (average over the window).
    pub p: f64,
    /// Resistance in Ω at `t`.
    pub r: f64,
    /// Temperature of its body in °C, as [`CircuitDeviceResult::t_j`] the steady state or a mean.
    pub t: f64,
    /// As [`CircuitDeviceResult::t_j_peak`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_peak: Option<f64>,
}

/// Temperature of a node of the thermal network drawn in the schematic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CircuitNodeTemperature {
    /// Name of the net or of its probe.
    pub name: String,
    /// Temperature in °C: the steady state, with temperatures over time the mean over the averaging
    /// window.
    pub t: f64,
}

/// Result of [`simulate_circuit_project`].
#[derive(Debug, Clone)]
pub struct CircuitProjectRun {
    /// Waveforms, element powers and netlist (the circuit with the on-state parameters at
    /// the final junction temperatures).
    pub run: CircuitRun,
    /// One entry per device of a symbol with a library part, in symbol order.
    pub devices: Vec<CircuitDeviceResult>,
    /// The resistors that heat the drawn thermal network, in symbol order.
    pub resistors: Vec<CircuitResistorResult>,
    /// Power delivered by the independent sources in W over the window.
    pub p_sources: f64,
    /// Ambient temperature in °C of the thermal coupling and of a thermal network without part; `None`
    /// without either (or with parts at a fixed junction temperature).
    pub t_ambient: Option<f64>,
    /// Temperature in °C of the shared heat sink of the thermal setup (as [`CircuitDeviceResult::t_j`]
    /// the steady state or a mean); `None` without one or without a device on it.
    pub t_sink: Option<f64>,
    /// Temperatures of the drawn thermal network: its nets, then the probes on them; as
    /// [`CircuitDeviceResult::t_j`] the steady state, or the mean over the window with temperatures over
    /// time. Without part always the steady state, which a transient ([`CircuitRun::thermal`]) may not have
    /// reached at its end. Empty without a network and for parts at a fixed junction temperature.
    pub thermal_nodes: Vec<CircuitNodeTemperature>,
    /// Fixed-point iterations of the electro-thermal coupling (0 without coupling and with temperatures
    /// over time).
    pub thermal_iterations: usize,
    /// Validity warnings (since v2.7.0): one `JunctionTemperatureAboveMaximum` per device
    /// whose junction temperature exceeds its part's T_j,max, in device order, then each kind of
    /// `TurnOnEnergyMismatch` once. Text:
    /// [`crate::loss_warning_message`].
    pub warnings: Vec<jouleon_core::losses::LossWarning>,
    /// Losses of the passive parts with data (`study.analysis.passives`) and of every common-mode
    /// choke (since format version 17), from the currents of the last period: that of the analysis
    /// settings, else that of the gates and sources, else the averaging window. They do not act
    /// back on the circuit; [`PassiveLoss::in_circuit`] is contained in [`Self::p_sources`].
    pub passives: Vec<PassiveLoss>,
}

impl CircuitProjectRun {
    /// Total loss of the semiconductors in W.
    pub fn device_loss(&self) -> f64 {
        self.devices.iter().map(CircuitDeviceResult::total).sum()
    }

    /// Total loss of the passive parts in W.
    pub fn passive_loss(&self) -> f64 {
        self.passives.iter().map(PassiveLoss::total).sum()
    }

    /// Part of [`Self::passive_loss`] in W that the simulated circuit does not contain: the supply
    /// has to deliver it on top of [`Self::p_sources`].
    pub fn passive_loss_outside(&self) -> f64 {
        self.passives.iter().map(|p| p.total() - p.in_circuit).sum()
    }
}

/// The values of one sweep point.
#[derive(Debug, Clone, PartialEq)]
pub struct CircuitSweepValues {
    /// Devices as in [`CircuitProjectRun::devices`].
    pub devices: Vec<CircuitDeviceResult>,
    /// Resistors as in [`CircuitProjectRun::resistors`].
    pub resistors: Vec<CircuitResistorResult>,
    /// Average power per element (as in [`CircuitRun::element_power`]).
    pub element_power: Vec<CircuitElementPower>,
    /// Power delivered by the sources in W.
    pub p_sources: f64,
    /// Fixed-point iterations.
    pub thermal_iterations: usize,
}

/// One point of [`sweep_circuit_project`].
#[derive(Debug, Clone, PartialEq)]
pub struct CircuitSweepPoint {
    /// Parameter value (SI unit of the parameter).
    pub value: f64,
    /// The point's result, or the error message of its run (the sweep goes on).
    pub result: Result<CircuitSweepValues, String>,
}

/// Result of [`sweep_circuit_project`].
#[derive(Debug, Clone, PartialEq)]
pub struct CircuitSweepRun {
    /// The sweep that ran.
    pub sweep: CircuitSweep,
    /// One point per value, in order.
    pub points: Vec<CircuitSweepPoint>,
}

fn setup(m: String) -> CircuitRunError {
    CircuitRunError::Setup(m)
}

/// The own-circuit study of `project`: schematic, analysis, fixed T_j.
type CircuitStudyRef<'a> = (&'a Schematic, &'a CircuitAnalysis, Option<f64>);

fn circuit_study(project: &Project) -> Result<CircuitStudyRef<'_>, CircuitRunError> {
    match &project.study {
        Study::Circuit {
            schematic,
            analysis,
            junction_temperature,
        } => Ok((schematic, analysis, *junction_temperature)),
        _ => Err(setup("the project has no own-circuit study".into())),
    }
}

/// Body-diode model of a MOSFET symbol with a library part: the symbol's own values,
/// temperature independent, no reverse recovery (see the module docs).
fn drawn_diode(r_on: f64, v_f0: f64) -> DiodeParams {
    DiodeParams {
        t_j_ref: 25.0,
        v_f0_ref: v_f0,
        v_f0_tc: 0.0,
        r_f_ref: r_on,
        r_f_tc: 0.0,
        e_rec_ref: 0.0,
        recovery: None,
        e_scaling: EnergyScaling::linear(1.0, 1.0, 25.0),
    }
}

/// One device of the run and the thermal data it needs; `part` and `library_id` are empty for a resistor.
pub(crate) struct Device {
    pub spec: DeviceSpec,
    pub symbol: usize,
    pub part: String,
    pub library_id: String,
    /// Library Z_th,jc of the device.
    pub z_th_jc: Foster,
    /// Whether the thermal entry's junction-case override applies (not for an IGBT's diode).
    pub use_override: bool,
}

impl Device {
    /// True for a resistor, false for a semiconductor.
    pub fn is_resistor(&self) -> bool {
        self.spec.resistor.is_some()
    }
}

fn expected_kind(s: &Symbol) -> Option<PartKind> {
    match s.data {
        SymbolData::Mosfet { .. } => Some(PartKind::Mosfet),
        SymbolData::Igbt { .. } => Some(PartKind::Igbt),
        SymbolData::Diode { .. } => Some(PartKind::Diode),
        SymbolData::Thyristor { .. } => Some(PartKind::Thyristor),
        _ => None,
    }
}

/// The devices of the schematic's symbols with a part, in symbol order, then the resistors that heat the drawn
/// thermal network.
pub(crate) fn devices(
    project: &Project,
    components: &Library,
    schematic: &Schematic,
) -> Result<Vec<Device>, CircuitRunError> {
    let mut out = Vec::new();
    for (k, s) in schematic.symbols.iter().enumerate() {
        let Some(id) = &s.part else { continue };
        let label = s.label();
        let kind = expected_kind(s).ok_or_else(|| {
            setup(format!(
                "{label}: only diode, thyristor, MOSFET and IGBT symbols can use a library part"
            ))
        })?;
        let p: &PartRef = project
            .part(id)
            .ok_or_else(|| setup(format!("{label}: unknown part \"{id}\"")))?;
        if p.kind != kind {
            return Err(setup(format!(
                "{label}: part \"{id}\" is of kind {:?}, the symbol needs {kind:?}",
                p.kind
            )));
        }
        if kind == PartKind::Thyristor {
            let r = jouleon_library::find_thyristor(&p.library_id).ok_or_else(|| {
                setup(format!(
                    "{label}: part \"{id}\": unknown thyristor \"{}\"",
                    p.library_id
                ))
            })?;
            out.push(Device {
                spec: DeviceSpec {
                    name: s.name.clone(),
                    switch: None,
                    diode: Some((s.name.clone(), r.conduction_params())),
                    v_commutation: None,
                    c_oss: 0.0,
                    resistor: None,
                },
                symbol: k,
                part: id.clone(),
                library_id: p.library_id.clone(),
                z_th_jc: r.z_th_jc,
                use_override: true,
            });
            continue;
        }
        let record = resolve_component(components, &p.library_id)
            .map(|c| c.record)
            .ok_or_else(|| {
                setup(format!(
                    "{label}: part \"{id}\": unknown library part \"{}\"",
                    p.library_id
                ))
            })?;
        let lib = |e: jouleon_library::LibraryError| setup(format!("{label}: library: {e}"));
        let dev = |spec: DeviceSpec, z: &Foster, use_override: bool| Device {
            spec,
            symbol: k,
            part: id.clone(),
            library_id: p.library_id.clone(),
            z_th_jc: z.clone(),
            use_override,
        };
        let name = s.name.clone();
        match (&s.data, record) {
            (
                SymbolData::Mosfet {
                    body_diode,
                    synchronous_rectifier: true,
                    ..
                },
                LibraryRecord::Mosfet(m),
            ) => {
                if body_diode.is_some() {
                    return Err(setup(format!(
                        "{label}: a synchronous rectifier with a library part takes no drawn \
                         body diode (its channel already conducts the reverse current)"
                    )));
                }
                // The channel as the equivalent diode of ideal synchronous rectification
                // (V_F0 = 0, r_F = R_DS(on)(T_j), no recovery), as the resonant templates do.
                out.push(dev(
                    DeviceSpec {
                        name: name.clone(),
                        switch: None,
                        diode: Some((name, DiodeParams::synchronous_rectifier(&m.electrical))),
                        v_commutation: None,
                        c_oss: 0.0,
                        resistor: None,
                    },
                    &m.z_th_jc,
                    true,
                ));
            }
            (SymbolData::Mosfet { body_diode, .. }, LibraryRecord::Mosfet(m)) => {
                let diode = body_diode
                    .as_ref()
                    .map(|d| (format!("{name}.body"), drawn_diode(d.r_on, d.v_f0)));
                out.push(dev(
                    DeviceSpec {
                        name: name.clone(),
                        switch: Some((name, SwitchModel::Mosfet(m.electrical.clone()))),
                        diode,
                        v_commutation: None,
                        c_oss: 0.0,
                        resistor: None,
                    },
                    &m.z_th_jc,
                    true,
                ));
            }
            (SymbolData::Igbt { diode, .. }, LibraryRecord::Igbt(r)) => {
                let igbt = r.igbt_params().map_err(lib)?;
                out.push(dev(
                    DeviceSpec {
                        name: name.clone(),
                        switch: Some((name.clone(), SwitchModel::Igbt(igbt))),
                        diode: None,
                        v_commutation: None,
                        c_oss: 0.0,
                        resistor: None,
                    },
                    &r.igbt.z_th_jc,
                    true,
                ));
                if diode.is_some() {
                    let d = r.diode_params().map_err(lib)?;
                    let dn = format!("{name}.diode");
                    out.push(dev(
                        DeviceSpec {
                            name: dn.clone(),
                            switch: None,
                            diode: Some((dn, d)),
                            v_commutation: None,
                            c_oss: 0.0,
                            resistor: None,
                        },
                        &r.diode.z_th_jc,
                        false,
                    ));
                }
            }
            (SymbolData::Diode { .. }, LibraryRecord::Igbt(r)) => {
                let d = r.diode_params().map_err(lib)?;
                out.push(dev(
                    DeviceSpec {
                        name: name.clone(),
                        switch: None,
                        diode: Some((name, d)),
                        v_commutation: None,
                        c_oss: 0.0,
                        resistor: None,
                    },
                    &r.diode.z_th_jc,
                    true,
                ));
            }
            _ => {
                return Err(setup(format!(
                    "{label}: library part \"{}\" does not fit a {kind:?} symbol (MOSFET \
                     symbols need a MOSFET record, IGBT and diode symbols an IGBT record)",
                    p.library_id
                )))
            }
        }
    }
    for (k, params) in schematic.heating_resistors() {
        let name = &schematic.symbols[k].name;
        out.push(Device {
            spec: DeviceSpec::of_resistor(name, name, params),
            symbol: k,
            part: String::new(),
            library_id: String::new(),
            z_th_jc: Foster {
                elements: Vec::new(),
            },
            use_override: false,
        });
    }
    Ok(out)
}

/// What a run gives, whatever its analysis.
struct Simulated {
    /// The circuit with the on-state parameters at `t_j`.
    circuit: Circuit,
    waveforms: SwitchingResult,
    window: (f64, f64),
    extra: RunExtra,
    p_sources: f64,
    element_losses: Vec<ElementLosses>,
    /// Per device, as [`CircuitDeviceResult::turn_on`].
    turn_on: Vec<Option<TurnOnBasis>>,
    /// Per device in °C, steady state or mean over the window.
    t_j: Vec<f64>,
    /// As `t_j`, of the nodes [`DeviceNetwork::recorded`].
    nodes: Vec<f64>,
    iterations: usize,
    thermal: Option<ThermalTrace>,
}

/// One period in s of the highest switching frequency of `c`; `None` without a gate.
fn switching_period(c: &Circuit) -> Option<f64> {
    let f = c.elements.iter().filter_map(|e| e.gate()).map(|g| g.f_sw);
    Some(f.fold(0.0, f64::max))
        .filter(|f| *f > 0.0)
        .map(|f| 1.0 / f)
}

/// Temperature of every node in °C at the start of a transient whose temperatures repeat with the
/// averaging window of `r`, its simulation at the mean temperatures: the state that repeats, at a
/// multiple of the window. The mean temperatures if the window is the whole run (no period known).
fn periodic_start(
    r: &CircuitElectroThermal<RunExtra>,
    specs: &[DeviceSpec],
    net: &DeviceNetwork,
) -> Result<Vec<f64>, CircuitRunError> {
    let (from, to) = r.window;
    let period = to - from;
    let w = &r.waveforms;
    let first = w.times.partition_point(|&t| t < from - 1e-9 * period);
    if first == 0 {
        return Ok(r.node_temperatures.clone());
    }
    let mut last = w.clone();
    last.times.drain(..first);
    (last
        .node_voltages
        .iter_mut()
        .chain(&mut last.element_currents))
    .for_each(|y| {
        y.drain(..first);
    });
    for on in last.on_states.iter_mut().filter(|on| !on.is_empty()) {
        on.drain(..first);
    }
    last.events.retain(|e| e.t >= from - 1e-9 * period);
    let nodes: Vec<usize> = (0..r.node_temperatures.len()).collect();
    let interval = switching_period(&r.circuit).map_or(period, |t| t.min(period));
    let trace = periodic_junction_temperature(
        &r.circuit,
        &last,
        specs,
        &r.t_j,
        &net.thermal,
        interval,
        &nodes,
    )
    .map_err(CircuitRunError::Solver)?;
    // The run starts at 0, which is a multiple of the period.
    let start = (from / period - 1e-9).ceil() * period;
    let at = (trace.times)
        .partition_point(|&t| t < start - 1e-9 * period)
        .min(trace.times.len() - 1);
    Ok(trace.nodes.iter().map(|n| n.t[at]).collect())
}

/// `trace` with a value at each of `times`: it ends at the first point of the last time.
fn at_all_points(mut trace: ThermalTrace, times: &[f64]) -> ThermalTrace {
    let extend = |y: &mut Vec<f64>| {
        let last = y.last().copied().unwrap_or(f64::NAN);
        y.resize(times.len(), last);
    };
    for d in &mut trace.devices {
        extend(&mut d.t_j);
        extend(&mut d.loss);
    }
    trace.nodes.iter_mut().for_each(|n| extend(&mut n.t));
    trace.times = times.to_vec();
    trace
}

/// Runs the own-circuit study of `project` (components: the project's embedded component
/// records, searched before the built-in library) with its library parts and thermal setup
/// (see the [module docs](self)). Without any symbol part this is [`crate::simulate_schematic`]
/// plus empty device results. `observer` sees the progress of every simulation (one per
/// fixed-point iteration) and may stop the run.
///
/// Errors: [`CircuitRunError::Setup`] for parts or thermal entries that do not fit, plus the
/// errors of [`crate::simulate_schematic`] and of the core's electro-thermal coupling
/// (thermal runaway, no convergence) as [`CircuitRunError::Solver`].
pub fn simulate_circuit_project(
    project: &Project,
    components: &Library,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<CircuitProjectRun, CircuitRunError> {
    let (schematic, analysis, t_j_fixed) = circuit_study(project)?;
    let mut netlist = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let plan = Plan::new(analysis, schematic, &netlist)?;
    let devs = devices(project, components, schematic)?;
    let specs: Vec<DeviceSpec> = devs.iter().map(|d| d.spec.clone()).collect();
    // The turn-off time of the part replaces the drawn one.
    for d in &devs {
        let e = (netlist.circuit.elements.iter_mut()).find(|e| e.name == d.spec.name);
        if let Some(ElementKind::Thyristor { t_q, .. }) = e.map(|e| &mut e.kind) {
            if let Some(r) = jouleon_library::find_thyristor(&d.library_id) {
                *t_q = r.t_q;
            }
        }
    }
    if let Some(t) = t_j_fixed.filter(|t| !t.is_finite()) {
        return Err(setup(format!(
            "junction_temperature = {t} °C is not finite"
        )));
    }
    // Without semiconductor there is no junction whose temperature could be fixed.
    let semiconductors = devs.iter().filter(|d| !d.is_resistor()).count();
    let t_j_fixed = t_j_fixed.filter(|_| semiconductors > 0);
    let heating = devs.is_empty() && !netlist.thermal.is_empty();
    let coupled = heating || (t_j_fixed.is_none() && !devs.is_empty());
    let over_time = (analysis.junction_over_time.as_ref())
        .filter(|_| coupled && !devs.is_empty())
        .filter(|_| analysis.mode == CircuitAnalysisMode::Transient);
    let c_sink = match over_time {
        Some(j) => Some(j.c_sink.unwrap_or(0.0)),
        None => heating.then_some(0.0),
    };
    let network =
        |c_sink| device_network(&project.thermal, schematic, &netlist.thermal, &devs, c_sink);
    let net = coupled.then(|| network(c_sink)).transpose()?;
    // Periodic state of the last pass of the electro-thermal iteration.
    let mut warm = None;
    let mut solved = |circuit: &Circuit, junction: &CircuitJunction| {
        simulate_electro_thermal(circuit, &specs, junction, &mut |c| {
            plan.integrate(c, &mut warm, observer)
        })
        .map_err(|e| plan.error(e))
    };
    let junction = |net: &DeviceNetwork| CircuitJunction::Coupled(net.thermal.clone());
    let mut s = match (&net, over_time) {
        (Some(net), Some(j)) => {
            let start = match j.start {
                JunctionStart::Ambient => ThermalStart::Ambient,
                JunctionStart::Temperature { t } => ThermalStart::Uniform(t),
                JunctionStart::SteadyState => {
                    let r = solved(&netlist.circuit, &junction(net))?;
                    ThermalStart::Nodes(periodic_start(&r, &specs, net)?)
                }
            };
            let (from, to) = plan.window();
            let options = ThermalRunOptions {
                update_interval: (j.update_interval)
                    .unwrap_or_else(|| switching_period(&netlist.circuit).unwrap_or(to * 1e-3)),
                start,
                average_from: from,
                record_nodes: net.recorded(),
            };
            let (r, extra) = plan
                .integrate_thermal(&netlist.circuit, &specs, &net.thermal, &options, observer)
                .map_err(|e| plan.error(e))?;
            let calc = CircuitRunError::Solver;
            let over = |k| r.thermal.over(k, from, to).map(|x| x.mean);
            let t_j: Vec<f64> = (0..devs.len())
                .map(over)
                .collect::<Result<_, _>>()
                .map_err(calc)?;
            let nodes = (0..options.record_nodes.len())
                .map(|k| r.thermal.node_over(k, from, to).map(|x| x.mean))
                .collect::<Result<_, _>>()
                .map_err(calc)?;
            let mut circuit = netlist.circuit.clone();
            apply_junction_temperatures(&mut circuit, &specs, &t_j).map_err(calc)?;
            Simulated {
                circuit,
                waveforms: r.waveforms,
                window: (from, to),
                extra,
                p_sources: r.losses.power.p_sources,
                element_losses: r.element_losses,
                turn_on: r.losses.devices.iter().map(|d| d.turn_on).collect(),
                t_j,
                nodes,
                iterations: 0,
                thermal: Some(r.thermal),
            }
        }
        _ => {
            let junction = match &net {
                Some(net) if !devs.is_empty() => junction(net),
                _ => CircuitJunction::Fixed(t_j_fixed.unwrap_or(25.0)),
            };
            let r: CircuitElectroThermal<RunExtra> = solved(&netlist.circuit, &junction)?;
            let nodes = match &net {
                None => Vec::new(),
                Some(net) => {
                    let t = match devs.is_empty() {
                        false => r.node_temperatures,
                        // Only heat sources and given temperatures.
                        true => net.idle()?,
                    };
                    net.recorded().into_iter().map(|n| t[n]).collect()
                }
            };
            let trace = (net.as_ref().filter(|_| heating))
                .map(|net| heating_trace(net, analysis, &r.waveforms.times));
            Simulated {
                circuit: r.circuit,
                thermal: trace.transpose()?,
                waveforms: r.waveforms,
                window: r.window,
                extra: r.extra,
                p_sources: r.losses.power.p_sources,
                element_losses: r.element_losses,
                turn_on: r.losses.devices.iter().map(|d| d.turn_on).collect(),
                t_j: r.t_j,
                nodes,
                iterations: r.iterations,
            }
        }
    };
    if net.is_some() && !devs.is_empty() && analysis.mode != CircuitAnalysisMode::Transient {
        // The capacities of the sinks have no influence on the mean values.
        let net = network(Some(0.0))?;
        let period = s.window.1 - s.window.0;
        let interval = switching_period(&s.circuit).map_or(period, |t| t.min(period));
        let trace = periodic_junction_temperature(
            &s.circuit,
            &s.waveforms,
            &specs,
            &s.t_j,
            &net.thermal,
            interval,
            &net.recorded(),
        )
        .map_err(CircuitRunError::Solver)?;
        s.thermal = Some(at_all_points(trace, &s.waveforms.times));
    }
    let mut results = Vec::with_capacity(semiconductors);
    let mut resistors = Vec::new();
    for (k, d) in devs.iter().enumerate() {
        let (mut cond, mut sw, mut rr) = (0.0, 0.0, 0.0);
        for e in s.element_losses.iter().filter(|e| e.device == d.spec.name) {
            cond += e.conduction;
            sw += e.switching;
            rr += e.reverse_recovery;
        }
        let peak = s
            .thermal
            .as_ref()
            .map(|t| t.over(k, s.window.0, s.window.1));
        let peak = (peak.transpose().map_err(CircuitRunError::Solver)?).map(|r| r.max);
        if let Some((_, r)) = &d.spec.resistor {
            resistors.push(CircuitResistorResult {
                name: d.spec.name.clone(),
                symbol: d.symbol,
                p: cond,
                r: r.resistance(s.t_j[k]).map_err(CircuitRunError::Solver)?,
                t: s.t_j[k],
                t_peak: peak,
            });
            continue;
        }
        results.push(CircuitDeviceResult {
            name: d.spec.name.clone(),
            symbol: d.symbol,
            part: d.part.clone(),
            library_id: d.library_id.clone(),
            conduction: cond,
            switching: sw,
            reverse_recovery: rr,
            turn_on: s.turn_on[k],
            recovery_free: false,
            t_j: s.t_j[k],
            t_j_peak: peak,
            t_j_max: None,
        });
    }
    let (limits, mut warnings) = crate::junction_limits(
        components,
        (results.iter()).map(|d| (d.library_id.as_str(), d.t_j_peak.unwrap_or(d.t_j))),
    )
    .map_err(|e| CircuitRunError::Setup(e.to_string()))?;
    for (d, m) in results.iter_mut().zip(limits) {
        d.t_j_max = m;
        let kind = project.part(&d.part).map_or(PartKind::Diode, |p| p.kind);
        // The diode of an IGBT symbol is a device of its own with the part of the symbol.
        let kind = match d.name.ends_with(".diode") {
            true => PartKind::Diode,
            false => kind,
        };
        d.recovery_free = crate::part_recovery_free(components, &d.library_id, kind);
    }
    warnings.extend(crate::turn_on_warnings(results.iter().map(|d| d.turn_on)));
    let t_ambient = net.as_ref().map(|n| n.thermal.t_ambient);
    // The recorded nodes: the sink, then those with a name.
    let has_sink = net.as_ref().is_some_and(|n| n.sink.is_some());
    let t_sink = s.nodes.first().copied().filter(|_| has_sink);
    let names: Vec<String> = net
        .map(|n| n.named.into_iter().map(|x| x.0).collect())
        .unwrap_or_default();
    let temperatures = s.nodes.iter().skip(usize::from(has_sink));
    let thermal_nodes = (names.iter().cloned())
        .zip(temperatures)
        .map(|(name, &t)| CircuitNodeTemperature { name, t })
        .collect();
    let netlist = crate::schematic::SchematicNetlist {
        circuit: s.circuit,
        ..netlist
    };
    let mut run = CircuitRun::new(schematic, netlist, s.waveforms, s.window, s.extra)?;
    if s.thermal.is_some() {
        let sink = has_sink.then(|| crate::circuit_thermal::SINK_NAME.to_string());
        run.thermal_names = sink.into_iter().chain(names).collect();
        run.thermal = s.thermal;
    }
    let context = crate::emc::context_of(project);
    let needed = needed_currents(schematic, context.passives)?;
    let passives = if needed.is_empty() {
        Vec::new()
    } else {
        let x = period_currents(&run, analysis.period, needed)?;
        passive_losses(schematic, context.passives, context.t_ambient, &x)?
    };
    Ok(CircuitProjectRun {
        run,
        devices: results,
        resistors,
        p_sources: s.p_sources,
        t_ambient,
        t_sink,
        thermal_nodes,
        thermal_iterations: s.iterations,
        warnings,
        passives,
    })
}

/// The currents `names` over the last period of `run`: `period` in s, else that of the gates and
/// sources, else the averaging window.
fn period_currents(
    run: &CircuitRun,
    period: Option<f64>,
    names: Vec<String>,
) -> Result<PeriodCurrents, CircuitRunError> {
    let (c, w) = (&run.netlist.circuit, &run.waveforms);
    let window = run.window_end - run.window_start;
    let period = period
        .or_else(|| crate::emc::common_frequency(c).ok().map(|f| 1.0 / f))
        // The waveforms can start after 0.
        .filter(|t| *t <= run.window_end - w.times[0])
        .unwrap_or(window);
    let from = run.window_end - period;
    let at = |i: &[f64], t: f64| {
        let k = w.times.partition_point(|x| *x <= t).min(w.times.len() - 1);
        if k == 0 || w.times[k] == w.times[k - 1] {
            return i[k];
        }
        let x = ((t - w.times[k - 1]) / (w.times[k] - w.times[k - 1])).clamp(0.0, 1.0);
        i[k - 1] + x * (i[k] - i[k - 1])
    };
    let inside: Vec<usize> = (0..w.times.len())
        .filter(|&k| w.times[k] > from && w.times[k] < run.window_end)
        .collect();
    let currents = names
        .into_iter()
        .map(|name| {
            let j = c.elements.iter().position(|e| e.name == name);
            let j = j.ok_or_else(|| setup(format!("{name}: no such part in the circuit")))?;
            let i = &w.element_currents[j];
            let mut y = vec![at(i, from)];
            y.extend(inside.iter().map(|&k| i[k]));
            y.push(at(i, run.window_end));
            Ok((name, y))
        })
        .collect::<Result<_, CircuitRunError>>()?;
    let mut t = vec![from];
    t.extend(inside.iter().map(|&k| w.times[k]));
    t.push(run.window_end);
    let f_sw = c.elements.iter().filter_map(|e| e.gate()).map(|g| g.f_sw);
    Ok(PeriodCurrents {
        t,
        currents,
        f_sw: f_sw.fold(0.0, f64::max),
    })
}

/// [`simulate_circuit_project`] of a [`ProjectDocument`] (its embedded components).
pub fn simulate_circuit_document(
    doc: &ProjectDocument,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<CircuitProjectRun, CircuitRunError> {
    simulate_circuit_project(&doc.project, &doc.components, observer)
}

/// Sets the own-circuit sweep target `symbol`.`parameter` (empty `symbol`: the project-level
/// keys [`SWEEP_T_AMBIENT`], [`SWEEP_T_J`]) of `project` to `value` (SI unit of the key, °C
/// for the temperatures).
pub(crate) fn set_circuit_target(
    p: &mut Project,
    symbol: &str,
    parameter: &str,
    value: f64,
) -> Result<(), String> {
    if symbol.trim().is_empty() {
        match parameter {
            SWEEP_T_AMBIENT => match &mut p.thermal {
                ThermalSetup::PerDevice { t_ambient, .. }
                | ThermalSetup::SharedHeatsink { t_ambient, .. } => *t_ambient = value,
            },
            SWEEP_T_J => {
                if let Study::Circuit {
                    junction_temperature,
                    ..
                } = &mut p.study
                {
                    *junction_temperature = Some(value);
                }
            }
            other => {
                return Err(format!(
                    "unknown project-level sweep parameter \"{other}\" (use \
                     {SWEEP_T_AMBIENT} or {SWEEP_T_J}, or name a symbol)"
                ))
            }
        }
        return Ok(());
    }
    let Study::Circuit { schematic, .. } = &mut p.study else {
        return Err("the project has no own-circuit study".into());
    };
    let s = schematic
        .symbols
        .iter_mut()
        .find(|s| s.name == symbol)
        .ok_or_else(|| format!("no symbol named \"{symbol}\""))?;
    set_symbol_parameter(s, parameter, value)
}

/// Checks that the own-circuit sweep target `symbol`.`parameter` exists in `project`.
pub(crate) fn check_circuit_target(
    project: &Project,
    symbol: &str,
    parameter: &str,
) -> Result<(), String> {
    if symbol.trim().is_empty() {
        return match parameter {
            SWEEP_T_AMBIENT | SWEEP_T_J => Ok(()),
            other => Err(format!(
                "unknown project-level sweep parameter \"{other}\" (use {SWEEP_T_AMBIENT} or \
                 {SWEEP_T_J}, or name a symbol)"
            )),
        };
    }
    let Study::Circuit { schematic, .. } = &project.study else {
        return Err("the project has no own-circuit study".into());
    };
    let s = schematic
        .symbols
        .iter()
        .find(|s| s.name == symbol)
        .ok_or_else(|| format!("no symbol named \"{symbol}\""))?;
    if symbol_parameters(s).contains(&parameter) {
        Ok(())
    } else {
        Err(format!(
            "{} has no parameter \"{}\" (parameters: {})",
            s.label(),
            parameter,
            symbol_parameters(s).join(", ")
        ))
    }
}

/// Checks that `sweep` names an existing target of `project` (before running it).
pub fn check_circuit_sweep(project: &Project, sweep: &CircuitSweep) -> Result<(), String> {
    sweep.validate()?;
    check_circuit_target(project, &sweep.symbol, &sweep.parameter)
}

/// The project's sweep (format 13 `sweep` section) as a one-axis own-circuit
/// [`CircuitSweep`]: `None` without a sweep; an error for a sweep of several axes or of a
/// project parameter (use [`crate::sweep_project`] for those). A grid axis gives its values.
pub fn circuit_sweep_of(project: &Project) -> Result<Option<CircuitSweep>, String> {
    let Some(sweep) = &project.sweep else {
        return Ok(None);
    };
    match sweep.axes.as_slice() {
        [ProjectSweepAxis {
            target: SweepTarget::Circuit { symbol, parameter },
            ..
        }] => Ok(Some(CircuitSweep {
            symbol: symbol.clone(),
            parameter: parameter.clone(),
            values: sweep.axes[0].values().map_err(|e| e.to_string())?,
        })),
        _ => Err(
            "the sweep has several axes or a project parameter; run it with sweep_project".into(),
        ),
    }
}

/// Runs the project's one-axis own-circuit sweep ([`circuit_sweep_of`], which must be set):
/// one [`simulate_circuit_project`] per value. A wrapper of [`crate::sweep_project_with`]. A
/// point that fails (e.g. a value the circuit rejects, or thermal runaway) records its error
/// and the sweep goes on; a cancel by `observer` ends the whole sweep with
/// [`jouleon_core::Error::Cancelled`]. `point_done(k, n)` is called after point k (0-based)
/// of n.
///
/// Errors: [`CircuitRunError::Settings`] for a missing or invalid sweep, and a cancel.
pub fn sweep_circuit_project(
    project: &Project,
    components: &Library,
    observer: &mut dyn FnMut(Progress) -> Control,
    point_done: &mut dyn FnMut(usize, usize),
) -> Result<CircuitSweepRun, CircuitRunError> {
    circuit_study(project)?;
    let sweep = circuit_sweep_of(project)
        .map_err(CircuitRunError::Settings)?
        .ok_or_else(|| CircuitRunError::Settings("the study has no sweep".into()))?;
    check_circuit_sweep(project, &sweep).map_err(CircuitRunError::Settings)?;
    let one = ProjectSweep::circuit_values(&sweep.symbol, &sweep.parameter, sweep.values.clone());
    let r = crate::sweep::sweep_components(project, components, &one, None, observer, &mut |p| {
        point_done(p.evaluations - 1, p.total.unwrap_or(0));
        Control::Continue
    })
    .map_err(|e| match e {
        IoError::Calculation(e) => CircuitRunError::Solver(e),
        other => CircuitRunError::Settings(other.to_string()),
    })?;
    let points = r
        .points
        .into_iter()
        .map(|p| CircuitSweepPoint {
            value: p.x[0],
            result: match (p.result, p.error) {
                (Some(SweepPointResult::Circuit(v)), None) => Ok(v),
                (_, Some(e)) => Err(e),
                _ => Err("not an own-circuit result".into()),
            },
        })
        .collect();
    Ok(CircuitSweepRun { sweep, points })
}

/// [`sweep_circuit_project`] of a [`ProjectDocument`] (its embedded components).
pub fn sweep_circuit_document(
    doc: &ProjectDocument,
    observer: &mut dyn FnMut(Progress) -> Control,
    point_done: &mut dyn FnMut(usize, usize),
) -> Result<CircuitSweepRun, CircuitRunError> {
    sweep_circuit_project(&doc.project, &doc.components, observer, point_done)
}
