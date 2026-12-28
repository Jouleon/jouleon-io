//! Own-circuit study ([`crate::Study::Circuit`], since format version 9): the analysis
//! settings of a schematic drawn in the schematic editor and the run of that schematic.
//!
//! The run only maps data: [`Schematic::to_circuit`] builds the netlist, `jouleon-core`
//! integrates it (`Circuit::switching_transient_observed` or
//! `periodic_steady_state_observed`) and the average power per element is the core's exact
//! integral of v·i (`SwitchingResult::integrate`) over the averaging window, as
//! `jouleon_core::circuit::templates::simulate_periodic` does for its `element_power`.

use std::cell::RefCell;

use jouleon_core::circuit::electro_thermal::SimulationOutput;
use jouleon_core::circuit::signal_expr::{evaluate, SignalRef};
use jouleon_core::circuit::{
    periodic_steady_state_observed, Circuit, Control, PeriodicMode, PeriodicOptions, Progress,
    SwitchingOptions, SwitchingResult,
};
use serde::{Deserialize, Serialize};

use crate::controller::{CircuitController, ControllerError, ControllerTrace, ScriptController};
use crate::emc::EmcSettings;
use crate::passive_loss::PassivePart;
use crate::schematic::{Schematic, SchematicError, SchematicNetlist};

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

    /// Integrates `c`: waveforms, averaging window (s) and the extra values.
    pub(crate) fn integrate(
        &self,
        c: &Circuit,
        observer: &mut dyn FnMut(Progress) -> Control,
    ) -> jouleon_core::Result<SimulationOutput<RunExtra>> {
        match *self {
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
                let sol = periodic_steady_state_observed(c, period, None, &opts, observer)?;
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
        .integrate(&n.circuit, observer)
        .map_err(|e| plan.error(e))?;
    CircuitRun::new(schematic, n, w, window, extra)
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
        Ok(CircuitRun {
            netlist,
            waveforms,
            t_end: extra.t_end,
            window_start: window.0,
            window_end: window.1,
            element_power,
            residual: extra.residual,
            controller: extra.controller,
        })
    }

    /// The signal of the expression `expr` at the times of the waveforms, and its unit. Names are
    /// `V(<node>)` for the voltage of a node against ground and `I(<element>)` for the current of an
    /// element from its first to its second node, e.g. `V(a) - V(b)`
    /// ([`jouleon_core::circuit::signal_expr`]).
    ///
    /// Errors: [`jouleon_core::Error::InvalidParameter`] for a wrong expression or an unknown name.
    pub fn signal(&self, expr: &str) -> jouleon_core::Result<(Vec<f64>, String)> {
        let c = &self.netlist.circuit;
        let nodes = c.nodes.iter().map(|n| (format!("V({n})"), "V"));
        let elements = c.elements.iter().map(|e| (format!("I({})", e.name), "A"));
        let names: Vec<(String, &str)> = nodes.chain(elements).collect();
        let w = &self.waveforms;
        let samples = w.node_voltages.iter().chain(&w.element_currents);
        let signals: Vec<SignalRef> = names
            .iter()
            .zip(samples)
            .map(|((name, unit), y)| SignalRef { name, unit, y })
            .collect();
        let e = evaluate(expr, &w.times, &signals)?;
        Ok((e.y, e.unit.symbol()))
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
