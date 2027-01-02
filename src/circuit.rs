//! Own-circuit study ([`crate::Study::Circuit`], since format version 9): the analysis
//! settings of a schematic drawn in the schematic editor and the run of that schematic.
//!
//! The run only maps data: [`Schematic::to_circuit`] builds the netlist, `jouleon-core`
//! integrates it (`Circuit::switching_transient_observed` or
//! `periodic_steady_state_observed`) and the average power per element is the core's exact
//! integral of v·i (`SwitchingResult::integrate`) over the averaging window, as
//! `jouleon_core::circuit::templates::simulate_periodic` does for its `element_power`.

use std::cell::RefCell;

use jouleon_core::circuit::electro_thermal::{CircuitThermal, SimulationOutput};
use jouleon_core::circuit::losses::DeviceSpec;
use jouleon_core::circuit::signal_expr::{evaluate, SignalRef};
use jouleon_core::circuit::thermal_run::{
    heating_times, switching_transient_thermal, ThermalRun, ThermalRunOptions, ThermalTrace,
};
use jouleon_core::circuit::thyristor::turn_offs;
use jouleon_core::circuit::{
    periodic_steady_state_observed, Circuit, Control, Element, ElementKind, PeriodicMode,
    PeriodicOptions, Progress, SwitchingOptions, SwitchingResult, Waveform,
};
use serde::{Deserialize, Serialize};

use jouleon_core::Error;

use crate::circuit_thermal::{device_network, heating_trace};
use crate::controller::{CircuitController, ControllerError, ControllerTrace, ScriptController};
use crate::emc::EmcSettings;
use crate::frequency::FrequencyAnalysis;
use crate::passive_loss::PassivePart;
use crate::schematic::{Schematic, SchematicError, SchematicNetlist, SymbolData};
use crate::{Project, Study, ThermalSetup};

/// Which analysis runs the schematic of an own-circuit study.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CircuitAnalysisMode {
    /// Adaptive switching transient from t = 0 to `t_stop`.
    #[default]
    Transient,
    /// Periodic steady state by Newton shooting (`PeriodicMode::Shooting`).
    PeriodicShooting,
    /// Periodic steady state by integrating period after period (`PeriodicMode::BruteForce`).
    PeriodicBruteForce,
}

/// Analysis settings of an own-circuit study (the `analysis` object of a `circuit` study).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CircuitAnalysis {
    /// Which analysis.
    #[serde(default)]
    pub mode: CircuitAnalysisMode,
    /// Transient: end time in s (finite, > 0). Kept but unused by the periodic analyses.
    pub t_stop: f64,
    /// Largest time step in s (finite, > 0).
    pub h_max: f64,
    /// Period T in s (finite, > 0). Required for the periodic analyses; for the transient the
    /// averaging window of the element powers is the last period (`None`: the whole run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<f64>,
    /// Transient: start from the DC operating point at t = 0 (`Circuit::switching_dc_state`)
    /// instead of the elements' initial values.
    #[serde(default)]
    pub dc_start: bool,
    /// Transient: controller that sets the duty cycles while the circuit runs (since format
    /// version 14, [`CircuitController`]); `None`: the gates follow the values drawn at the
    /// symbols. The periodic analyses refuse an enabled controller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<CircuitController>,
    /// Settings of the EMC analysis ([`crate::emc::analyse_emission`], since format version 16);
    /// `None`: the defaults of [`EmcSettings`]. The other analyses do not use them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emc: Option<EmcSettings>,
    /// Data for the losses of passive parts (since format version 17, [`PassivePart`]); one entry
    /// per symbol at most. Empty: only the chokes are evaluated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passives: Vec<PassivePart>,
    /// Transient: junction temperatures over time (since format version 20); `None`: the steady state
    /// of the mean losses. Needs library parts and no fixed junction temperature, else it has no effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub junction_over_time: Option<JunctionOverTime>,
    /// Settings of the frequency response ([`crate::analyse_frequency`], since format version 21). The
    /// other analyses do not use them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_response: Option<FrequencyAnalysis>,
}

/// Settings of a transient that calculates the junction temperatures while the circuit runs
/// ([`jouleon_core::circuit::thermal_run`]).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct JunctionOverTime {
    /// Temperatures at the start.
    #[serde(default)]
    pub start: JunctionStart,
    /// Time in s (finite, > 0) after which the on-state values follow the junction temperature again;
    /// `None`: one period of the highest switching frequency, without a gate a thousandth of the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_interval: Option<f64>,
    /// Heat capacity of the shared heat sink of the thermal setup in J/K (finite, ≥ 0); `None`: 0, its
    /// temperature follows the losses at once. A drawn heat sink has its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c_sink: Option<f64>,
}

/// Temperatures at the start of a transient with [`JunctionOverTime`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JunctionStart {
    /// Everything at the ambient temperature.
    #[default]
    Ambient,
    /// The steady state for the mean losses of the averaging window, from runs before this one.
    SteadyState,
    /// Everything at one temperature.
    Temperature {
        /// Temperature in °C (finite, above −273.15).
        t: f64,
    },
}

impl JunctionOverTime {
    fn validate(&self) -> Result<(), String> {
        if let Some(t) = self.update_interval {
            positive("junction_over_time.update_interval", t)?;
        }
        if let Some(c) = self.c_sink.filter(|c| !(c.is_finite() && *c >= 0.0)) {
            return Err(format!(
                "junction_over_time.c_sink = {c} J/K must be finite and >= 0"
            ));
        }
        match self.start {
            JunctionStart::Temperature { t } if !(t.is_finite() && t > -273.15) => Err(format!(
                "junction_over_time.start.t = {t} °C must be finite and above -273.15 °C"
            )),
            _ => Ok(()),
        }
    }
}

impl Default for CircuitAnalysis {
    /// Transient over 1 ms with steps of at most 1 µs, averaged over the whole run (the
    /// schematic editor's defaults).
    fn default() -> Self {
        Self {
            mode: CircuitAnalysisMode::Transient,
            t_stop: 1e-3,
            h_max: 1e-6,
            period: None,
            dc_start: false,
            controller: None,
            emc: None,
            passives: Vec::new(),
            junction_over_time: None,
            frequency_response: None,
        }
    }
}

impl CircuitAnalysis {
    /// Structural check of the stored numbers: `t_stop` and `h_max` finite and > 0, `period`
    /// (if given) finite and > 0. Whether the periodic analyses have a period is checked when
    /// they run ([`simulate_schematic`]), so that switching the mode in the app is not an
    /// error by itself.
    pub fn validate(&self) -> Result<(), String> {
        positive("t_stop", self.t_stop)?;
        positive("h_max", self.h_max)?;
        if let Some(p) = self.period {
            positive("period", p)?;
        }
        if let Some(c) = &self.controller {
            c.validate().map_err(|e| e.to_string())?;
        }
        if let Some(e) = &self.emc {
            e.validate()?;
        }
        if let Some(j) = &self.junction_over_time {
            j.validate()?;
        }
        if let Some(f) = &self.frequency_response {
            f.validate()?;
        }
        for (k, p) in self.passives.iter().enumerate() {
            p.validate()?;
            if self.passives[..k].iter().any(|q| q.symbol == p.symbol) {
                return Err(format!("passives: \"{}\" has two entries", p.symbol));
            }
        }
        Ok(())
    }
}

/// Average absorbed power of one circuit element over the averaging window.
#[derive(Debug, Clone, PartialEq)]
pub struct CircuitElementPower {
    /// Element name (the symbol name, `<name>.gm`, `.r`, `.c`, `.buf`, `.ro` for the parts of a
    /// single-pole amplifier, `<name>.1.L` … for those of an artificial network, or `<name>.body` / `<name>.diode` for the antiparallel
    /// diode of a MOSFET / IGBT).
    pub element: String,
    /// Index of the symbol it belongs to in [`Schematic::symbols`] (`None` if not found).
    pub symbol: Option<usize>,
    /// Average absorbed power in W: (1/T_w)·∫ v·i dt over the window (negative for a source
    /// that delivers power).
    pub p: f64,
}

/// Result of [`simulate_schematic`].
#[derive(Debug, Clone)]
pub struct CircuitRun {
    /// Netlist of the schematic (circuit, probes, warnings).
    pub netlist: SchematicNetlist,
    /// Waveforms from t = 0 to [`CircuitRun::t_end`].
    pub waveforms: SwitchingResult,
    /// End of the waveforms in s: the transient's `t_stop` or the period T.
    pub t_end: f64,
    /// Start of the averaging window in s.
    pub window_start: f64,
    /// End of the averaging window in s.
    pub window_end: f64,
    /// Average power per element of the circuit, in element order.
    pub element_power: Vec<CircuitElementPower>,
    /// Periodic analyses: scaled steady-state residual (dimensionless); `None` for the
    /// transient.
    pub residual: Option<f64>,
    /// Samples, duty cycles and recorded signals of the controller; `None` without one.
    pub controller: Option<ControllerTrace>,
    /// Junction temperatures and losses over time, at the times of [`Self::waveforms`]: of a run with
    /// [`JunctionOverTime`], and of a periodic steady state with thermal coupling, where they repeat
    /// with the period, and of a thermal network without semiconductor ([`simulate_schematic_at`] and the
    /// project run). `None` for the other runs.
    pub thermal: Option<ThermalTrace>,
    /// Hold-off time of every thyristor that turned off (since format version 21), in element order.
    pub thyristors: Vec<ThyristorHoldOff>,
    /// Names of [`ThermalTrace::nodes`]: nets and probes of the drawn thermal network and `sink`.
    pub thermal_names: Vec<String>,
}

/// Shortest hold-off time of a thyristor in a run: the time from the end of its current until it gets
/// forward voltage again ([`jouleon_core::circuit::thyristor::turn_offs`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ThyristorHoldOff {
    /// Name of the symbol.
    pub name: String,
    /// Shortest hold-off time in s; `None` if no forward voltage returned within the waveforms.
    pub hold_off: Option<f64>,
    /// End of the current in s before it.
    pub t: f64,
    /// Turn-off time t_q in s, 0 if it is not known.
    pub t_q: f64,
    /// Number of turn-offs with a hold-off time below t_q (count): a real thyristor would conduct again
    /// there (commutation failure), the simulated one blocks.
    pub violations: usize,
}

/// The [`ThyristorHoldOff`] of every thyristor of `c` that turned off in `w`.
pub fn thyristor_hold_offs(
    c: &Circuit,
    w: &SwitchingResult,
    periodic: bool,
) -> jouleon_core::Result<Vec<ThyristorHoldOff>> {
    let mut out: Vec<(usize, ThyristorHoldOff)> = Vec::new();
    for e in turn_offs(c, w, periodic)? {
        let k = out
            .iter()
            .position(|o| o.0 == e.element)
            .unwrap_or_else(|| {
                let first = ThyristorHoldOff {
                    name: c.elements[e.element].name.clone(),
                    hold_off: None,
                    t: e.t,
                    t_q: e.t_q,
                    violations: 0,
                };
                out.push((e.element, first));
                out.len() - 1
            });
        let o = &mut out[k].1;
        o.violations += usize::from(e.violated);
        if let Some(h) = e.hold_off.filter(|h| o.hold_off.is_none_or(|x| *h < x)) {
            (o.hold_off, o.t) = (Some(h), e.t);
        }
    }
    out.sort_by_key(|o| o.0);
    Ok(out.into_iter().map(|o| o.1).collect())
}

/// Error of [`simulate_schematic`].
#[derive(Debug)]
pub enum CircuitRunError {
    /// The schematic cannot be turned into a circuit (its validation errors).
    Schematic(SchematicError),
    /// Invalid settings (non-positive times, no period for a periodic analysis).
    Settings(String),
    /// `jouleon-core` rejected the circuit, did not converge or was cancelled.
    Solver(jouleon_core::Error),
    /// The project's parts or thermal setup do not fit the schematic (an unknown or
    /// wrong-kind part, a missing thermal entry); the text says which.
    Setup(String),
    /// The controller: its settings, or an error in its script.
    Controller(ControllerError),
}

impl std::fmt::Display for CircuitRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CircuitRunError::Schematic(e) => write!(f, "{e}"),
            CircuitRunError::Settings(m) => write!(f, "{m}"),
            CircuitRunError::Solver(e) => write!(f, "{e}"),
            CircuitRunError::Setup(m) => write!(f, "{m}"),
            CircuitRunError::Controller(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CircuitRunError {}

fn positive(name: &str, x: f64) -> Result<f64, String> {
    if x.is_finite() && x > 0.0 {
        Ok(x)
    } else {
        Err(format!("{name} = {x} s must be finite and > 0"))
    }
}

/// What a run gives besides waveforms and averaging window.
#[derive(Debug, Clone, Default)]
pub(crate) struct RunExtra {
    /// End time of the waveforms in s.
    pub(crate) t_end: f64,
    /// Steady-state residual of a periodic analysis.
    pub(crate) residual: Option<f64>,
    /// Trace of the controller.
    pub(crate) controller: Option<ControllerTrace>,
}

/// The checked settings of one run.
pub(crate) enum Plan {
    /// Transient to `t_stop` (s) with steps ≤ `h_max` (s), averaged from `t_a` (s).
    Transient {
        t_stop: f64,
        h_max: f64,
        t_a: f64,
        dc_start: bool,
        controller: Option<Box<ScriptController>>,
        /// The error that ended the script, for [`Plan::error`].
        failed: RefCell<Option<ControllerError>>,
    },
    /// Periodic steady state with period `period` (s).
    Periodic {
        period: f64,
        h_max: f64,
        mode: PeriodicMode,
    },
}

impl Plan {
    /// Checks `settings` (positive times, a period for the periodic analyses) and prepares the
    /// controller for `netlist`, the circuit of `schematic`.
    pub(crate) fn new(
        settings: &CircuitAnalysis,
        schematic: &Schematic,
        netlist: &SchematicNetlist,
    ) -> Result<Self, CircuitRunError> {
        let set = CircuitRunError::Settings;
        let h_max = positive("h_max", settings.h_max).map_err(set)?;
        let controller = settings.controller.as_ref().filter(|c| c.enabled);
        if controller.is_some() && settings.mode != CircuitAnalysisMode::Transient {
            return Err(CircuitRunError::Settings(
                "a controller only runs in the transient analysis: choose the transient, or \
                 switch the controller off"
                    .into(),
            ));
        }
        if controller.is_some_and(|c| c.reads_temperature())
            && settings.junction_over_time.is_none()
        {
            return Err(CircuitRunError::Settings(
                "the controller reads a junction temperature: switch on the junction temperatures over time"
                    .into(),
            ));
        }
        Ok(match settings.mode {
            CircuitAnalysisMode::Transient => {
                let t_stop = positive("t_stop", settings.t_stop).map_err(set)?;
                let t_a = match settings.period {
                    Some(t) if t.is_finite() && t > 0.0 && t < t_stop => t_stop - t,
                    _ => 0.0,
                };
                Plan::Transient {
                    t_stop,
                    h_max: h_max.min(t_stop),
                    t_a,
                    dc_start: settings.dc_start,
                    controller: controller
                        .map(|c| ScriptController::new(c, schematic, netlist).map(Box::new))
                        .transpose()?,
                    failed: RefCell::new(None),
                }
            }
            CircuitAnalysisMode::PeriodicShooting | CircuitAnalysisMode::PeriodicBruteForce => {
                let period = settings.period.ok_or_else(|| {
                    CircuitRunError::Settings("the periodic steady state needs a period".into())
                })?;
                let period = positive("period", period).map_err(set)?;
                let mode = if settings.mode == CircuitAnalysisMode::PeriodicShooting {
                    PeriodicMode::Shooting
                } else {
                    PeriodicMode::BruteForce
                };
                Plan::Periodic {
                    period,
                    h_max,
                    mode,
                }
            }
        })
    }

    /// The error of a run that ended with `e`: that of the controller if its script failed.
    pub(crate) fn error(&self, e: jouleon_core::Error) -> CircuitRunError {
        match self {
            Plan::Transient { failed, .. } => failed.borrow_mut().take(),
            Plan::Periodic { .. } => None,
        }
        .map_or(CircuitRunError::Solver(e), CircuitRunError::Controller)
    }

    /// Averaging window in s.
    pub(crate) fn window(&self) -> (f64, f64) {
        match *self {
            Plan::Transient { t_a, t_stop, .. } => (t_a, t_stop),
            Plan::Periodic { period, .. } => (0.0, period),
        }
    }

    /// The transient of `c` with the junction temperatures of `devices` over time
    /// ([`switching_transient_thermal`]). Errors: [`jouleon_core::Error::InvalidParameter`] for a
    /// periodic analysis.
    pub(crate) fn integrate_thermal(
        &self,
        c: &Circuit,
        devices: &[DeviceSpec],
        thermal: &CircuitThermal,
        run: &ThermalRunOptions,
        observer: &mut dyn FnMut(Progress) -> Control,
    ) -> jouleon_core::Result<(ThermalRun, RunExtra)> {
        let Plan::Transient {
            t_stop,
            h_max,
            dc_start,
            ref controller,
            ref failed,
            ..
        } = *self
        else {
            return Err(jouleon_core::Error::InvalidParameter(
                "junction temperatures over time need the transient analysis".into(),
            ));
        };
        let opts = SwitchingOptions::new(t_stop, h_max);
        let x0 = match dc_start {
            true => Some(c.switching_dc_state(0.0, opts.abs_tol)?),
            false => None,
        };
        let x0 = x0.as_deref();
        let (r, trace) = match controller {
            None => {
                let r = switching_transient_thermal(
                    c, devices, thermal, run, &opts, x0, None, observer,
                )?;
                (r, None)
            }
            Some(script) => {
                let (r, trace) = script.run_with(failed, |control| {
                    let r = switching_transient_thermal(
                        c,
                        devices,
                        thermal,
                        run,
                        &opts,
                        x0,
                        Some(control),
                        observer,
                    )?;
                    let trace = r.control.clone();
                    Ok((r, trace))
                })?;
                (r, Some(trace))
            }
        };
        let extra = RunExtra {
            t_end: t_stop,
            residual: None,
            controller: trace,
        };
        Ok((r, extra))
    }

    /// Integrates `c`: waveforms, averaging window (s) and the extra values. The search for a periodic
    /// steady state starts from `warm`, if there is one, and leaves its result there: in the
    /// electro-thermal iteration the circuits differ only in their on-state values, and the periodic
    /// state of the last one is close to that of the next.
    pub(crate) fn integrate(
        &self,
        c: &Circuit,
        warm: &mut Option<Vec<f64>>,
        observer: &mut dyn FnMut(Progress) -> Control,
    ) -> jouleon_core::Result<SimulationOutput<RunExtra>> {
        match *self {
            // A thermal network alone: only the times of its temperatures.
            Plan::Transient {
                t_stop,
                t_a,
                controller: None,
                ..
            } if c.elements.is_empty() => {
                let extra = RunExtra {
                    t_end: t_stop,
                    ..RunExtra::default()
                };
                Ok((
                    without_elements(heating_times(t_stop)?),
                    (t_a, t_stop),
                    extra,
                ))
            }
            Plan::Periodic { period, .. } if c.elements.is_empty() => {
                let extra = RunExtra {
                    t_end: period,
                    residual: Some(0.0),
                    controller: None,
                };
                let w = without_elements(vec![0.0, period]);
                Ok((w, (0.0, period), extra))
            }
            Plan::Transient {
                t_stop,
                h_max,
                t_a,
                dc_start,
                ref controller,
                ref failed,
            } => {
                let opts = SwitchingOptions::new(t_stop, h_max);
                let x0 = if dc_start {
                    Some(c.switching_dc_state(0.0, opts.abs_tol)?)
                } else {
                    None
                };
                let (w, trace) = match controller {
                    None => (
                        c.switching_transient_observed(&opts, x0.as_deref(), observer)?,
                        None,
                    ),
                    Some(script) => {
                        let (w, t) = script.run(c, &opts, x0.as_deref(), failed, observer)?;
                        (w, Some(t))
                    }
                };
                let extra = RunExtra {
                    t_end: t_stop,
                    residual: None,
                    controller: trace,
                };
                Ok((w, (t_a, t_stop), extra))
            }
            Plan::Periodic {
                period,
                h_max,
                mode,
            } => {
                let opts = PeriodicOptions::new(mode, h_max);
                let start = warm.take();
                let mut search =
                    |x0| periodic_steady_state_observed(c, period, x0, &opts, observer);
                let sol = match (search(start.as_deref()), &start) {
                    // The start may lie beyond a change of the switching sequence.
                    (Err(Error::NoConvergence { .. } | Error::SingularMatrix), Some(_)) => {
                        search(None)?
                    }
                    (found, _) => found?,
                };
                *warm = Some(sol.x0);
                let extra = RunExtra {
                    t_end: period,
                    residual: Some(sol.residual),
                    controller: None,
                };
                Ok((sol.waveforms, (0.0, period), extra))
            }
        }
    }
}

/// The run of a circuit without elements over `times` (s).
fn without_elements(times: Vec<f64>) -> SwitchingResult {
    SwitchingResult {
        times,
        node_voltages: Vec::new(),
        element_currents: Vec::new(),
        on_states: Vec::new(),
        events: Vec::new(),
        state_elements: Vec::new(),
        final_state: Vec::new(),
        steps_accepted: 0,
        steps_rejected: 0,
        steps_sdirk: 0,
        smooth_sources: false,
        late_events: 0,
        start_redistributed: false,
        abs_tol: 0.0,
        factorizations: 0,
        linear_solves: 0,
        matrix_dim: 0,
        nnz_lu: 0,
    }
}

/// Runs `schematic` with `settings`: [`Schematic::to_circuit`], then the adaptive switching
/// transient or the periodic steady state (shooting or brute force, default tolerances of
/// `PeriodicOptions::new`), reporting progress to `observer` (which may stop the run).
/// Returns the waveforms and the average power per element over the window (transient: the
/// last `period` if it is set and shorter than `t_stop`, else the whole run; periodic: one
/// period).
///
/// Every element is ideal as drawn; library parts ([`crate::schematic::Symbol::part`]) and
/// the thermal setup of a project are used by [`crate::simulate_circuit_project`].
pub fn simulate_schematic(
    schematic: &Schematic,
    settings: &CircuitAnalysis,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<CircuitRun, CircuitRunError> {
    let n = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let plan = Plan::new(settings, schematic, &n)?;
    let (w, window, extra) = plan
        .integrate(&n.circuit, &mut None, observer)
        .map_err(|e| plan.error(e))?;
    CircuitRun::new(schematic, n, w, window, extra)
}

/// [`simulate_schematic`] with the temperatures over time of a drawn thermal network that no semiconductor
/// heats, at the ambient temperature `t_ambient` in °C: its heat sources, heat capacities and fixed
/// temperatures are all it needs. They are in [`CircuitRun::thermal`]; a transient starts from
/// [`JunctionOverTime::start`], without that at `t_ambient`. A schematic may hold a thermal network alone.
///
/// Resistors with a [`crate::schematic::SymbolData::DeviceHeat`] symbol heat the network with their losses, and
/// their resistance follows their temperature: the run is that of [`crate::simulate_circuit_project`], in a
/// transient always with the temperatures over time. A network with such a symbol for a semiconductor needs
/// the losses of library parts: use [`crate::simulate_circuit_project`]; here it gives no temperatures.
pub fn simulate_schematic_at(
    schematic: &Schematic,
    settings: &CircuitAnalysis,
    t_ambient: f64,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<CircuitRun, CircuitRunError> {
    if resistors_alone(schematic) {
        let project = resistor_project(schematic, settings, t_ambient);
        let r = crate::simulate_circuit_project(&project, &Default::default(), observer)?;
        return Ok(r.run);
    }
    let mut run = simulate_schematic(schematic, settings, observer)?;
    let drawn = &run.netlist.thermal;
    if drawn.is_empty() || !drawn.devices.is_empty() {
        return Ok(run);
    }
    let setup = ThermalSetup::PerDevice {
        t_ambient,
        devices: Vec::new(),
    };
    let net = device_network(&setup, schematic, drawn, &[], Some(0.0))?;
    run.thermal = Some(heating_trace(&net, settings, &run.waveforms.times)?);
    run.thermal_names = net.named.into_iter().map(|n| n.0).collect();
    Ok(run)
}

/// True if resistors heat the drawn thermal network of `schematic` and no semiconductor does.
fn resistors_alone(schematic: &Schematic) -> bool {
    let resistors = schematic.heating_resistors();
    let heats = |name: &str| (resistors.iter()).any(|(k, _)| schematic.symbols[*k].name == name);
    !resistors.is_empty()
        && (schematic.symbols.iter())
            .all(|s| !matches!(&s.data, SymbolData::DeviceHeat { device, .. } if !heats(device)))
}

/// A project with the circuit `schematic` as drawn, without library parts and without data of passive parts.
fn resistor_project(schematic: &Schematic, settings: &CircuitAnalysis, t_ambient: f64) -> Project {
    let mut schematic = schematic.clone();
    for s in &mut schematic.symbols {
        s.part = None;
    }
    let mut analysis = settings.clone();
    analysis.passives.clear();
    if analysis.mode == CircuitAnalysisMode::Transient {
        analysis.junction_over_time.get_or_insert_default();
    }
    Project {
        name: String::new(),
        units: Default::default(),
        parts: Vec::new(),
        thermal: ThermalSetup::PerDevice {
            t_ambient,
            devices: Vec::new(),
        },
        study: Study::Circuit {
            schematic,
            analysis,
            junction_temperature: None,
        },
        simulation: Default::default(),
        load_profile: None,
        optimizer: None,
        transformer: None,
        sweep: None,
    }
}

/// Proposal for [`CircuitAnalysis::t_stop`] in s of a drawn thermal network that no semiconductor heats:
/// at least five times the sum of its time constants
/// ([`jouleon_core::thermal::ThermalNetwork::time_constant_sum`]), rounded up to 1, 2 or 5 times a power of
/// ten, so that the run comes close to the steady state (within 1 % of the temperature rise for constant
/// losses; losses that grow with the temperature make the network slower). `None` for another schematic, for one with errors,
/// without a heat capacity, and next to an electrical circuit, whose time steps are far too short for it. The
/// exception is a circuit of DC sources and resistors that heat the network: it has no time steps of its own.
pub fn heating_end_time(schematic: &Schematic) -> Option<f64> {
    let n = schematic.to_circuit().ok()?;
    let steady = |e: &Element| {
        matches!(
            e.kind,
            ElementKind::Resistor { .. }
                | ElementKind::VoltageSource(Waveform::Dc { .. })
                | ElementKind::CurrentSource(Waveform::Dc { .. })
        )
    };
    let alone = if resistors_alone(schematic) {
        n.circuit.elements.iter().all(steady)
    } else {
        n.circuit.elements.is_empty() && n.thermal.devices.is_empty()
    };
    if n.thermal.is_empty() || !alone {
        return None;
    }
    let setup = ThermalSetup::PerDevice {
        t_ambient: 25.0,
        devices: Vec::new(),
    };
    let net = device_network(&setup, schematic, &n.thermal, &[], Some(0.0)).ok()?;
    let t = 5.0 * net.thermal.network.time_constant_sum().ok()?;
    if !(t.is_finite() && t > 0.0) {
        return None;
    }
    let decade = 10f64.powf(t.log10().floor());
    // A rounding error of the sum does not reach the next step.
    let step = [1.0, 2.0, 5.0]
        .into_iter()
        .find(|s| t <= s * decade * (1.0 + 1e-9));
    Some(step.unwrap_or(10.0) * decade)
}

impl CircuitRun {
    /// The run of `netlist` (whose circuit produced `waveforms`) with the element powers over
    /// `window` (s). Errors: [`CircuitRunError::Solver`] for an empty window or an overflow
    /// of an element power.
    pub(crate) fn new(
        schematic: &Schematic,
        netlist: SchematicNetlist,
        waveforms: SwitchingResult,
        window: (f64, f64),
        extra: RunExtra,
    ) -> Result<Self, CircuitRunError> {
        let element_power =
            element_power(schematic, &netlist.circuit, &waveforms, window.0, window.1)?;
        let thyristors =
            thyristor_hold_offs(&netlist.circuit, &waveforms, extra.residual.is_some())
                .map_err(CircuitRunError::Solver)?;
        Ok(CircuitRun {
            thyristors,
            netlist,
            waveforms,
            t_end: extra.t_end,
            window_start: window.0,
            window_end: window.1,
            element_power,
            residual: extra.residual,
            controller: extra.controller,
            thermal: None,
            thermal_names: Vec::new(),
        })
    }

    /// The signal of the expression `expr` at the times of the waveforms, and its unit. Names are
    /// `V(<node>)` for the voltage of a node against ground and `I(<element>)` for the current of an
    /// element from its first to its second node, e.g. `V(a) - V(b)`
    /// ([`jouleon_core::circuit::signal_expr`]). With [`Self::thermal`] there are also `T(<device>)` for
    /// a junction temperature in °C, `P(<device>)` for the loss of a semiconductor in W and `T(<name>)`
    /// for a named node of the thermal network. The unit of a calculation with temperatures is unknown.
    ///
    /// Errors: [`jouleon_core::Error::InvalidParameter`] for a wrong expression or an unknown name.
    pub fn signal(&self, expr: &str) -> jouleon_core::Result<(Vec<f64>, String)> {
        let c = &self.netlist.circuit;
        let nodes = c.nodes.iter().map(|n| (format!("V({n})"), "V"));
        let elements = c.elements.iter().map(|e| (format!("I({})", e.name), "A"));
        let w = &self.waveforms;
        let electrical = w.node_voltages.iter().chain(&w.element_currents);
        let mut signals: Vec<(String, &str, &[f64])> = (nodes.chain(elements).zip(electrical))
            .map(|((name, unit), y)| (name, unit, y.as_slice()))
            .collect();
        for (name, unit, y) in self.thermal_signals() {
            // A device comes before a net or probe with the same name.
            if signals.iter().all(|s| s.0 != name) {
                signals.push((name, unit, y));
            }
        }
        let refs: Vec<SignalRef> = signals
            .iter()
            .map(|(name, unit, y)| SignalRef { name, unit, y })
            .collect();
        let e = evaluate(expr, &w.times, &refs)?;
        let same = |name: &str| {
            let compact = expr.chars().filter(|c| !c.is_whitespace());
            compact
                .map(|c| c.to_ascii_lowercase())
                .eq(name.chars().map(|c| c.to_ascii_lowercase()))
        };
        let whole = (signals.iter().find(|s| s.0 == expr.trim()))
            .or_else(|| signals.iter().find(|s| same(&s.0)));
        Ok((
            e.y,
            whole.map_or_else(|| e.unit.symbol(), |s| s.1.to_string()),
        ))
    }

    /// Name, unit and values of every signal of [`Self::thermal`]: `T(<device>)`, `P(<device>)`,
    /// `T(<name>)`.
    pub fn thermal_signals(&self) -> Vec<(String, &'static str, &[f64])> {
        let Some(t) = &self.thermal else {
            return Vec::new();
        };
        let devices = t.devices.iter().flat_map(|d| {
            [
                (format!("T({})", d.device), "°C", d.t_j.as_slice()),
                (format!("P({})", d.device), "W", d.loss.as_slice()),
            ]
        });
        let nodes = self.thermal_names.iter().zip(&t.nodes);
        let nodes = nodes.map(|(name, n)| (format!("T({name})"), "°C", n.t.as_slice()));
        devices.chain(nodes).collect()
    }
}

/// Average absorbed power per element over `[t_a, t_b]` (W), from
/// [`SwitchingResult::average_power`].
fn element_power(
    s: &Schematic,
    c: &Circuit,
    w: &SwitchingResult,
    t_a: f64,
    t_b: f64,
) -> Result<Vec<CircuitElementPower>, CircuitRunError> {
    c.elements
        .iter()
        .enumerate()
        .map(|(j, e)| {
            Ok(CircuitElementPower {
                element: e.name.clone(),
                symbol: s.symbols.iter().position(|y| {
                    y.kind().is_element()
                        && (e.name == y.name
                            || e.name.strip_prefix(y.name.as_str()).is_some_and(|r| {
                                r == ".body"
                                        // Winding 2 of a common-mode choke.
                                        || (r == ".2"
                                            && y.kind() == crate::schematic::SymbolKind::CmChoke)
                                        || r == ".diode"
                                        // Elements of a single-pole amplifier.
                                        || (y.kind() == crate::schematic::SymbolKind::OpAmp
                                            && [".gm", ".r", ".c", ".buf", ".ro"].contains(&r))
                                        // Both lines of an artificial network.
                                        || (y.kind() == crate::schematic::SymbolKind::Lisn
                                            && (r.starts_with(".1.") || r.starts_with(".2.")))
                            }))
                }),
                p: w.average_power(c, j, t_a, t_b)
                    .map_err(CircuitRunError::Solver)?,
            })
        })
        .collect()
}
