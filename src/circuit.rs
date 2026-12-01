//! Own-circuit study ([`crate::Study::Circuit`], since format version 9): the analysis
//! settings of a schematic drawn in the schematic editor and the run of that schematic.
//!
//! The run only maps data: [`Schematic::to_circuit`] builds the netlist, `jouleon-core`
//! integrates it (`Circuit::switching_transient_observed` or
//! `periodic_steady_state_observed`) and the average power per element is the core's exact
//! integral of v·i (`SwitchingResult::integrate`) over the averaging window, as
//! `jouleon_core::circuit::templates::simulate_periodic` does for its `element_power`.

use jouleon_core::circuit::{
    periodic_steady_state_observed, Circuit, Control, PeriodicMode, PeriodicOptions, Progress,
    SwitchingOptions, SwitchingResult,
};
use serde::{Deserialize, Serialize};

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
        Ok(())
    }
}

/// Average absorbed power of one circuit element over the averaging window.
#[derive(Debug, Clone, PartialEq)]
pub struct CircuitElementPower {
    /// Element name (the symbol name, or `<name>.body` / `<name>.diode` for the antiparallel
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
}

impl std::fmt::Display for CircuitRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CircuitRunError::Schematic(e) => write!(f, "{e}"),
            CircuitRunError::Settings(m) => write!(f, "{m}"),
            CircuitRunError::Solver(e) => write!(f, "{e}"),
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

/// Runs `schematic` with `settings`: [`Schematic::to_circuit`], then the adaptive switching
/// transient or the periodic steady state (shooting or brute force, default tolerances of
/// `PeriodicOptions::new`), reporting progress to `observer` (which may stop the run).
/// Returns the waveforms and the average power per element over the window (transient: the
/// last `period` if it is set and shorter than `t_stop`, else the whole run; periodic: one
/// period).
pub fn simulate_schematic(
    schematic: &Schematic,
    settings: &CircuitAnalysis,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<CircuitRun, CircuitRunError> {
    let n = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let c = &n.circuit;
    let h_max = positive("h_max", settings.h_max).map_err(CircuitRunError::Settings)?;
    let (w, t_end, window, residual) = match settings.mode {
        CircuitAnalysisMode::Transient => {
            let t_stop = positive("t_stop", settings.t_stop).map_err(CircuitRunError::Settings)?;
            let opts = SwitchingOptions::new(t_stop, h_max.min(t_stop));
            let x0 = if settings.dc_start {
                Some(
                    c.switching_dc_state(0.0, opts.abs_tol)
                        .map_err(CircuitRunError::Solver)?,
                )
            } else {
                None
            };
            let w = c
                .switching_transient_observed(&opts, x0.as_deref(), observer)
                .map_err(CircuitRunError::Solver)?;
            let t_a = match settings.period {
                Some(t) if t.is_finite() && t > 0.0 && t < t_stop => t_stop - t,
                _ => 0.0,
            };
            (w, t_stop, (t_a, t_stop), None)
        }
        CircuitAnalysisMode::PeriodicShooting | CircuitAnalysisMode::PeriodicBruteForce => {
            let period = settings.period.ok_or_else(|| {
                CircuitRunError::Settings("the periodic steady state needs a period".into())
            })?;
            let period = positive("period", period).map_err(CircuitRunError::Settings)?;
            let mode = if settings.mode == CircuitAnalysisMode::PeriodicShooting {
                PeriodicMode::Shooting
            } else {
                PeriodicMode::BruteForce
            };
            let opts = PeriodicOptions::new(mode, h_max);
            let sol = periodic_steady_state_observed(c, period, None, &opts, observer)
                .map_err(CircuitRunError::Solver)?;
            (sol.waveforms, period, (0.0, period), Some(sol.residual))
        }
    };
    let element_power = element_power(schematic, c, &w, window.0, window.1);
    Ok(CircuitRun {
        netlist: n,
        waveforms: w,
        t_end,
        window_start: window.0,
        window_end: window.1,
        element_power,
        residual,
    })
}

/// Average absorbed power per element over `[t_a, t_b]`.
fn element_power(
    s: &Schematic,
    c: &Circuit,
    w: &SwitchingResult,
    t_a: f64,
    t_b: f64,
) -> Vec<CircuitElementPower> {
    let span = t_b - t_a;
    c.elements
        .iter()
        .enumerate()
        .map(|(j, e)| CircuitElementPower {
            element: e.name.clone(),
            symbol: s.symbols.iter().position(|y| {
                y.kind().is_element()
                    && (e.name == y.name
                        || e.name
                            .strip_prefix(y.name.as_str())
                            .is_some_and(|r| r == ".body" || r == ".diode"))
            }),
            p: w.integrate(
                &w.element_voltage(c, j),
                Some(&w.element_currents[j]),
                t_a,
                t_b,
            ) / span,
        })
        .collect()
}
