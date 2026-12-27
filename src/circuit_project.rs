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
//! Switching and recovery energies are scaled with each event's simulated blocking voltage
//! (`DeviceSpec::v_commutation` = `None`).
//!
//! **Thermal network** (steady state, resistances only): each symbol with a part has a case
//! node; each of its devices a junction node joined to the case by R_th,jc (the sum of the
//! junction-to-case Foster/Cauer resistances: the thermal entry's `junction_case` override for
//! the IGBT or MOSFET, else the library's Z_th,jc; an IGBT's diode always uses the library's
//! diode Z_th,jc). [`ThermalSetup::PerDevice`]: case → ambient by `r_case_ambient`;
//! [`ThermalSetup::SharedHeatsink`]: case → sink by `r_case_sink`, sink → ambient by
//! `r_sink_ambient`. With [`CircuitStudy`-level] `junction_temperature` set, every device is
//! evaluated at that fixed T_j instead and the thermal setup is not used.
//!
//! This module only maps data; every formula is in `jouleon-core`.

use jouleon_core::circuit::electro_thermal::{
    simulate_electro_thermal, CircuitElectroThermal, CircuitJunction, CircuitThermal,
};
use jouleon_core::circuit::losses::{DeviceSpec, SwitchModel};
use jouleon_core::circuit::{Control, Progress};
use jouleon_core::coupling::FixedPointOptions;
use jouleon_core::losses::{DiodeParams, EnergyScaling};
use jouleon_core::thermal::{Foster, ThermalNetwork};
use jouleon_library::datasheet::LibraryRecord;
use jouleon_library::Library;
use serde::{Deserialize, Serialize};

use crate::circuit::{CircuitElementPower, CircuitRun, CircuitRunError, Plan, RunExtra};
use crate::document::resolve_component;
use crate::evaluate::junction_case;
use crate::passive_loss::{needed_currents, passive_losses, PassiveLoss, PeriodCurrents};
use crate::schematic::{set_symbol_parameter, symbol_parameters, Schematic, Symbol, SymbolData};
use crate::{
    CircuitAnalysis, IoError, JunctionCase, PartKind, PartRef, Project, ProjectDocument,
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
    /// Junction temperature in °C.
    pub t_j: f64,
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

/// Result of [`simulate_circuit_project`].
#[derive(Debug, Clone)]
pub struct CircuitProjectRun {
    /// Waveforms, element powers and netlist (the circuit with the on-state parameters at
    /// the final junction temperatures).
    pub run: CircuitRun,
    /// One entry per device of a symbol with a library part, in symbol order.
    pub devices: Vec<CircuitDeviceResult>,
    /// Power delivered by the independent sources in W over the window.
    pub p_sources: f64,
    /// Ambient temperature in °C of the thermal coupling; `None` without coupling (no part,
    /// or a fixed junction temperature).
    pub t_ambient: Option<f64>,
    /// Heat-sink temperature in °C of a shared heat sink; `None` otherwise.
    pub t_sink: Option<f64>,
    /// Fixed-point iterations of the electro-thermal coupling (0 without coupling).
    pub thermal_iterations: usize,
    /// Validity warnings (since v2.7.0): one `JunctionTemperatureAboveMaximum` per device
    /// whose junction temperature exceeds its part's T_j,max, in device order. Text:
    /// [`crate::loss_warning_message`].
    pub warnings: Vec<jouleon_core::losses::LossWarning>,
    /// Losses of the passive parts with data (`study.analysis.passives`) and of every common-mode
    /// choke (since format version 17), from the currents of the last period: that of the analysis
    /// settings, else that of the gates and sources, else the averaging window. They do not act
    /// back on the circuit; [`PassiveLoss::in_circuit`] is contained in [`Self::p_sources`].
    pub passives: Vec<PassiveLoss>,
}

impl CircuitProjectRun {
    /// Total device loss in W.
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
        e_scaling: EnergyScaling::linear(1.0, 1.0, 25.0),
    }
}

/// One device of the run and the thermal data it needs.
struct Device {
    spec: DeviceSpec,
    symbol: usize,
    part: String,
    library_id: String,
    /// Library Z_th,jc of the device.
    z_th_jc: Foster,
    /// Whether the thermal entry's junction-case override applies (not for an IGBT's diode).
    use_override: bool,
}

fn expected_kind(s: &Symbol) -> Option<PartKind> {
    match s.data {
        SymbolData::Mosfet { .. } => Some(PartKind::Mosfet),
        SymbolData::Igbt { .. } => Some(PartKind::Igbt),
        SymbolData::Diode { .. } => Some(PartKind::Diode),
        _ => None,
    }
}

/// The devices of the schematic's symbols with a part, in symbol order.
fn devices(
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
                "{label}: only diode, MOSFET and IGBT symbols can use a library part"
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
    Ok(out)
}

/// Thermal network of the devices (see the module docs), the junction node per device, T_a
/// in °C and the sink node of a shared heat sink.
fn network(
    project: &Project,
    schematic: &Schematic,
    devs: &[Device],
) -> Result<(CircuitThermal, Option<usize>), CircuitRunError> {
    let calc = |e: jouleon_core::Error| setup(format!("thermal setup: {e}"));
    let (t_ambient, sink) = match &project.thermal {
        ThermalSetup::PerDevice { t_ambient, .. } => (*t_ambient, None),
        ThermalSetup::SharedHeatsink {
            t_ambient,
            r_sink_ambient,
            ..
        } => (*t_ambient, Some(*r_sink_ambient)),
    };
    // Node layout: per symbol with a part: case node, then its junction nodes; sink last.
    let mut nodes = Vec::with_capacity(devs.len());
    // Collect edges first, then build the network once with the final node count.
    let mut edges: Vec<(usize, Option<usize>, f64)> = Vec::new();
    let mut count = 0usize;
    let sink_node = sink.map(|_| usize::MAX);
    let mut k = 0;
    while k < devs.len() {
        let sym = devs[k].symbol;
        let s = &schematic.symbols[sym];
        let part = &devs[k].part;
        let label = s.label();
        let missing = || setup(format!("{label}: part \"{part}\" has no thermal entry"));
        let (r_case, jc): (f64, &Option<JunctionCase>) = match &project.thermal {
            ThermalSetup::PerDevice { devices, .. } => {
                let d = devices
                    .iter()
                    .find(|d| &d.part == part)
                    .ok_or_else(missing)?;
                (d.r_case_ambient, &d.junction_case)
            }
            ThermalSetup::SharedHeatsink { devices, .. } => {
                let d = devices
                    .iter()
                    .find(|d| &d.part == part)
                    .ok_or_else(missing)?;
                (d.r_case_sink, &d.junction_case)
            }
        };
        let case = count;
        count += 1;
        edges.push((case, sink_node, r_case));
        while k < devs.len() && devs[k].symbol == sym {
            let d = &devs[k];
            let z = if d.use_override {
                junction_case(jc, &d.z_th_jc).map_err(|e| setup(format!("{label}: {e}")))?
            } else {
                d.z_th_jc.clone()
            };
            let j = count;
            count += 1;
            edges.push((j, Some(case), z.r_th()));
            nodes.push(j);
            k += 1;
        }
    }
    let sink_index = sink.map(|_| count);
    if sink.is_some() {
        count += 1;
    }
    let mut net = ThermalNetwork::new(count);
    for (a, b, r) in edges {
        let b = match b {
            Some(usize::MAX) => sink_index,
            other => other,
        };
        net.add_resistance(Some(a), b, r).map_err(calc)?;
    }
    if let (Some(r_sa), Some(sn)) = (sink, sink_index) {
        net.add_resistance(Some(sn), None, r_sa).map_err(calc)?;
    }
    Ok((
        CircuitThermal {
            network: net,
            device_nodes: nodes,
            t_ambient,
            options: FixedPointOptions {
                // Every iterate re-simulates the circuit: stop at 1 mK.
                tol: 1e-3,
                max_iter: 200,
                ..FixedPointOptions::default()
            },
        },
        sink_index,
    ))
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
    let netlist = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let plan = Plan::new(analysis, schematic, &netlist)?;
    let devs = devices(project, components, schematic)?;
    let specs: Vec<DeviceSpec> = devs.iter().map(|d| d.spec.clone()).collect();
    let (junction, sink) = match t_j_fixed {
        Some(t) if t.is_finite() => (CircuitJunction::Fixed(t), None),
        Some(t) => {
            return Err(setup(format!(
                "junction_temperature = {t} °C is not finite"
            )))
        }
        None if devs.is_empty() => (CircuitJunction::Fixed(25.0), None),
        None => {
            let (th, sink) = network(project, schematic, &devs)?;
            (CircuitJunction::Coupled(th), sink)
        }
    };
    let r: CircuitElectroThermal<RunExtra> =
        simulate_electro_thermal(&netlist.circuit, &specs, &junction, &mut |c| {
            plan.integrate(c, observer)
        })
        .map_err(|e| plan.error(e))?;
    let mut results = Vec::with_capacity(devs.len());
    for (k, d) in devs.iter().enumerate() {
        let (mut cond, mut sw, mut rr) = (0.0, 0.0, 0.0);
        for e in r.element_losses.iter().filter(|e| e.device == d.spec.name) {
            cond += e.conduction;
            sw += e.switching;
            rr += e.reverse_recovery;
        }
        results.push(CircuitDeviceResult {
            name: d.spec.name.clone(),
            symbol: d.symbol,
            part: d.part.clone(),
            library_id: d.library_id.clone(),
            conduction: cond,
            switching: sw,
            reverse_recovery: rr,
            t_j: r.t_j[k],
            t_j_max: None,
        });
    }
    let (limits, warnings) = crate::junction_limits(
        components,
        results.iter().map(|d| (d.library_id.as_str(), d.t_j)),
    )
    .map_err(|e| CircuitRunError::Setup(e.to_string()))?;
    for (d, m) in results.iter_mut().zip(limits) {
        d.t_j_max = m;
    }
    let coupled = matches!(junction, CircuitJunction::Coupled(_));
    let t_ambient = match (&junction, coupled) {
        (CircuitJunction::Coupled(th), true) => Some(th.t_ambient),
        _ => None,
    };
    let t_sink = sink.and_then(|n| r.node_temperatures.get(n).copied());
    let p_sources = r.losses.power.p_sources;
    let netlist = crate::schematic::SchematicNetlist {
        circuit: r.circuit,
        ..netlist
    };
    let run = CircuitRun::new(schematic, netlist, r.waveforms, r.window, r.extra)?;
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
        p_sources,
        t_ambient,
        t_sink,
        thermal_iterations: r.iterations,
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
        .ok_or_else(|| format!("sweep: no symbol named \"{symbol}\""))?;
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
        .ok_or_else(|| format!("sweep: no symbol named \"{symbol}\""))?;
    if symbol_parameters(s).contains(&parameter) {
        Ok(())
    } else {
        Err(format!(
            "sweep: {} has no parameter \"{}\" (parameters: {})",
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
