//! Multi-parameter sweep of a project (the `sweep` section, since format version 13).
//!
//! A [`ProjectSweep`] has 1 to 3 axes. Each axis targets a project parameter
//! ([`ProjectParameter`], template studies) or a symbol parameter of an own-circuit study
//! (or its project-level keys `t_ambient` / `t_j`), and runs over an evenly spaced grid or an
//! explicit list of values. [`sweep_project`] evaluates the project at every grid point with
//! `jouleon_core::optimize::grid_sweep_values` (row-major, last axis fastest) and records
//! several outputs per point ([`SweepOutput`]): total loss, efficiency, output power, the
//! highest junction temperature, per-device loss and junction temperature and, with optimizer
//! settings, the optimizer's objective and constraint values.
//!
//! The optimizer's grid sweep ([`crate::sweep`]) and the own-circuit sweep
//! ([`crate::sweep_circuit_project`]) are wrappers of this function. Data mapping only: every
//! number comes from `jouleon-core` through the project evaluation.

use jouleon_core::circuit::{Control, Progress};
use jouleon_core::optimize::{
    grid_sweep_values, Evaluation, OptimizeProgress, Spacing, SweepAxis, SweepResult,
};
use jouleon_library::Library;
use serde::{Deserialize, Serialize};

use crate::circuit::CircuitRunError;
use crate::circuit_project::{
    check_circuit_target, set_circuit_target, simulate_circuit_project, CircuitSweepValues,
};
use crate::evaluate::run;
use crate::optimizer::{evaluate_result, to_core_error};
use crate::{
    set_parameter, IoError, OptimizerObjective, OptimizerSettings, Project, ProjectDocument,
    ProjectParameter, ProjectResult, Study,
};

/// Largest number of grid points of a [`ProjectSweep`] (count).
pub const MAX_PROJECT_SWEEP_POINTS: usize = jouleon_core::optimize::MAX_SWEEP_POINTS;

/// Largest number of axes of a [`ProjectSweep`] (count).
pub const MAX_PROJECT_SWEEP_AXES: usize = 3;

/// What one sweep axis changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SweepTarget {
    /// A project parameter of a template study (unit [`ProjectParameter::unit`]).
    Project(ProjectParameter),
    /// A symbol parameter of an own-circuit study: `symbol` names the schematic symbol and
    /// `parameter` one of its keys (`crate::schematic::symbol_parameters`, SI unit of the
    /// key). An empty `symbol` names a project-level key: `t_ambient` (°C) or `t_j` (fixed
    /// junction temperature, °C).
    Circuit {
        /// Symbol name; empty for a project-level key.
        #[serde(default)]
        symbol: String,
        /// Parameter key.
        parameter: String,
    },
}

impl SweepTarget {
    /// Display name: the parameter's file name, `symbol.parameter` or the project-level key.
    pub fn name(&self) -> String {
        match self {
            SweepTarget::Project(p) => p.name().into(),
            SweepTarget::Circuit { symbol, parameter } if symbol.trim().is_empty() => {
                parameter.clone()
            }
            SweepTarget::Circuit { symbol, parameter } => format!("{symbol}.{parameter}"),
        }
    }

    /// Whether the target takes integer values only (the inductor turn count).
    pub fn is_integer(&self) -> bool {
        matches!(self, SweepTarget::Project(p) if p.is_integer())
    }
}

/// Spacing of a [`SweepRange::Grid`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SweepSpacing {
    /// Equal steps.
    #[default]
    Linear,
    /// Equal ratios (needs lower > 0).
    Log,
}

impl From<SweepSpacing> for Spacing {
    fn from(s: SweepSpacing) -> Spacing {
        match s {
            SweepSpacing::Linear => Spacing::Linear,
            SweepSpacing::Log => Spacing::Log,
        }
    }
}

/// The values of one sweep axis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SweepRange {
    /// `points` values from `lower` to `upper` (both in the target's unit, finite,
    /// lower ≤ upper, lower > 0 for log spacing), as `jouleon_core::optimize::SweepAxis`;
    /// an integer target is rounded and de-duplicated.
    Grid {
        /// First value in the target's unit.
        lower: f64,
        /// Last value in the target's unit.
        upper: f64,
        /// Number of values (≥ 1).
        points: u32,
        /// Linear or logarithmic steps; absent: linear.
        #[serde(default)]
        spacing: SweepSpacing,
    },
    /// Explicit values in the target's unit (finite, at least one), run in this order.
    Values(Vec<f64>),
}

/// One axis of a [`ProjectSweep`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSweepAxis {
    /// What the axis changes.
    pub target: SweepTarget,
    /// Its values.
    pub range: SweepRange,
}

impl ProjectSweepAxis {
    /// The axis values in the target's unit, in run order.
    ///
    /// # Errors
    ///
    /// [`IoError::Invalid`] for an empty or non-finite list or an invalid grid.
    pub fn values(&self) -> Result<Vec<f64>, IoError> {
        match &self.range {
            SweepRange::Values(v) => {
                if v.is_empty() {
                    return Err(IoError::Invalid(format!(
                        "sweep axis {}: no values",
                        self.target.name()
                    )));
                }
                if let Some(x) = v.iter().find(|x| !x.is_finite()) {
                    return Err(IoError::Invalid(format!(
                        "sweep axis {}: value {x} is not a finite number",
                        self.target.name()
                    )));
                }
                Ok(v.clone())
            }
            SweepRange::Grid {
                lower,
                upper,
                points,
                spacing,
            } => SweepAxis {
                name: self.target.name(),
                lower: *lower,
                upper: *upper,
                points: *points as usize,
                spacing: (*spacing).into(),
                integer: self.target.is_integer(),
            }
            .values()
            .map_err(|e| IoError::Invalid(e.to_string())),
        }
    }

    /// A value to check the target with before the sweep runs (the first one; at least 1
    /// for an integer target).
    fn probe(&self) -> f64 {
        let v = match &self.range {
            SweepRange::Values(v) => v.first().copied().unwrap_or(0.0),
            SweepRange::Grid { lower, .. } => *lower,
        };
        if self.target.is_integer() {
            v.ceil().max(1.0)
        } else {
            v
        }
    }
}

/// The `sweep` section of a project file (since format version 13): 1 to 3 axes, evaluated on
/// their full grid by [`sweep_project`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSweep {
    /// The axes, 1 to [`MAX_PROJECT_SWEEP_AXES`], each target at most once.
    pub axes: Vec<ProjectSweepAxis>,
    /// Output keys the user selected for display ([`SweepOutput::key`]); absent: the app's
    /// default. Does not change what is computed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<String>,
}

impl ProjectSweep {
    /// One explicit-values axis of an own-circuit target (the shape of a format-12 circuit
    /// sweep).
    pub fn circuit_values(symbol: &str, parameter: &str, values: Vec<f64>) -> Self {
        ProjectSweep {
            axes: vec![ProjectSweepAxis {
                target: SweepTarget::Circuit {
                    symbol: symbol.into(),
                    parameter: parameter.into(),
                },
                range: SweepRange::Values(values),
            }],
            outputs: Vec::new(),
        }
    }

    /// Structural check: 1 to 3 axes, each target once, valid values, at most
    /// [`MAX_PROJECT_SWEEP_POINTS`] grid points. Whether the targets exist in the project is
    /// checked by [`check_project_sweep`].
    pub fn validate(&self) -> Result<(), IoError> {
        self.axis_values().map(|_| ())
    }

    /// The values of every axis ([`ProjectSweepAxis::values`]) after [`ProjectSweep::validate`]'s
    /// checks.
    pub fn axis_values(&self) -> Result<Vec<Vec<f64>>, IoError> {
        let n = self.axes.len();
        if n == 0 || n > MAX_PROJECT_SWEEP_AXES {
            return Err(IoError::Invalid(format!(
                "sweep needs 1 to {MAX_PROJECT_SWEEP_AXES} axes, has {n}"
            )));
        }
        for (k, a) in self.axes.iter().enumerate() {
            if self.axes[..k].iter().any(|b| b.target == a.target) {
                return Err(IoError::Invalid(format!(
                    "sweep: {} is swept twice",
                    a.target.name()
                )));
            }
            if let SweepTarget::Circuit { parameter, .. } = &a.target {
                if parameter.trim().is_empty() {
                    return Err(IoError::Invalid(format!(
                        "sweep.axes[{k}]: blank parameter"
                    )));
                }
            }
        }
        let values = self
            .axes
            .iter()
            .map(ProjectSweepAxis::values)
            .collect::<Result<Vec<_>, _>>()?;
        let total = values
            .iter()
            .try_fold(1usize, |acc, v| acc.checked_mul(v.len()))
            .filter(|&t| t <= MAX_PROJECT_SWEEP_POINTS);
        if total.is_none() {
            return Err(IoError::Invalid(format!(
                "sweep has more than {MAX_PROJECT_SWEEP_POINTS} grid points"
            )));
        }
        Ok(values)
    }
}

/// Checks `sweep` structurally and that every target exists in `project` (a project parameter
/// of its template study, or a symbol and key of its own circuit).
///
/// # Errors
///
/// [`IoError::Invalid`] with the reason.
pub fn check_project_sweep(project: &Project, sweep: &ProjectSweep) -> Result<(), IoError> {
    sweep.validate()?;
    let mut p = project.clone();
    for a in &sweep.axes {
        match &a.target {
            SweepTarget::Project(param) => set_parameter(&mut p, *param, a.probe())?,
            SweepTarget::Circuit { symbol, parameter } => {
                check_circuit_target(project, symbol, parameter).map_err(IoError::Invalid)?
            }
        }
    }
    Ok(())
}

/// One output of a sweep point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepOutput {
    /// Key: `total_loss` (W), `efficiency` (1), `p_out` (W, template studies), `p_sources`
    /// (W, own circuit: power delivered by the sources), `t_j_max` (highest junction
    /// temperature, °C), `t_sink` (°C), `loss:<device>` (W; also `loss:inductor` and `loss:capacitor`),
    /// `t_j:<device>` (°C), `t:<resistor>` (temperature of a resistor that heats the thermal network, °C;
    /// its loss is `loss:<resistor>` and not part of `total_loss`) and, with
    /// optimizer settings, `objective` (unit of [`OptimizerObjective`]),
    /// `constraint:t_j_max` (K) and `constraint:b_peak_max` (T).
    pub key: String,
    /// SI unit symbol of the values (`"1"` for dimensionless).
    pub unit: String,
}

/// The full result of one sweep point, for callers that present more than the outputs.
#[derive(Debug, Clone, PartialEq)]
pub enum SweepPointResult {
    /// Result of a template study.
    Template(Box<ProjectResult>),
    /// Result of an own-circuit study.
    Circuit(CircuitSweepValues),
}

/// One point of a [`ProjectSweepRun`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSweepPoint {
    /// Axis values in the axes' units and order.
    pub x: Vec<f64>,
    /// One value per [`ProjectSweepRun::outputs`] entry; `None` where the output is not
    /// defined at this point (e.g. no efficiency, a failed point).
    pub values: Vec<Option<f64>>,
    /// Why the point failed (the project run, or the optimizer's objective), `None` on
    /// success.
    pub error: Option<String>,
    /// The point's full result; `None` when the project run failed.
    pub result: Option<SweepPointResult>,
}

/// Result of [`sweep_project`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSweepRun {
    /// Values of each axis in its unit, in axis order.
    pub axis_values: Vec<Vec<f64>>,
    /// The outputs, in first-appearance order over the points.
    pub outputs: Vec<SweepOutput>,
    /// Every grid point, row-major (last axis fastest), as in `SweepResult::points`.
    pub points: Vec<ProjectSweepPoint>,
    /// The core's sweep result: the same points with the optimizer's objective and constraints
    /// as `Evaluation` when optimizer settings were given (otherwise empty evaluations); a
    /// point whose project run or objective failed has `evaluation: None`.
    pub records: SweepResult,
}

impl ProjectSweepRun {
    /// Index of the output `key` in [`ProjectSweepRun::outputs`].
    pub fn output(&self, key: &str) -> Option<usize> {
        self.outputs.iter().position(|o| o.key == key)
    }

    /// Number of failed points (count).
    pub fn failed(&self) -> usize {
        self.points.iter().filter(|p| p.error.is_some()).count()
    }
}

/// [`sweep_project_with`] with the project's own optimizer section (if any) for the
/// optimizer outputs, no observer of the single runs and `observer` after every point.
///
/// # Errors
///
/// As [`sweep_project_with`].
pub fn sweep_project(
    doc: &ProjectDocument,
    sweep: &ProjectSweep,
    observer: &mut dyn FnMut(OptimizeProgress) -> Control,
) -> Result<ProjectSweepRun, IoError> {
    sweep_project_with(
        doc,
        sweep,
        doc.project.optimizer.as_ref(),
        &mut |_| Control::Continue,
        observer,
    )
}

/// Evaluates the project at every grid point of `sweep` (module docs). Each point sets the
/// axis values (axis order) on a copy of the project and runs its study: a template study as
/// [`crate::evaluate_document`] (its simulation mode, the document's components), an
/// own-circuit study by [`simulate_circuit_project`]. A point that fails records its error and
/// the sweep goes on. With `optimizer` the objective and constraints of
/// [`crate::evaluate_point`] are added (template studies; a point whose objective is not
/// defined fails). `run_observer` sees the progress of every single run; `observer` is called
/// after every point. A cancel by either ends the sweep with
/// `IoError::Calculation(Error::Cancelled)`.
///
/// # Errors
///
/// [`IoError::Invalid`] for an invalid project or sweep, or a target the project does not
/// have; `IoError::Calculation(Error::Cancelled)`.
pub fn sweep_project_with(
    doc: &ProjectDocument,
    sweep: &ProjectSweep,
    optimizer: Option<&OptimizerSettings>,
    run_observer: &mut dyn FnMut(Progress) -> Control,
    observer: &mut dyn FnMut(OptimizeProgress) -> Control,
) -> Result<ProjectSweepRun, IoError> {
    doc.validate()?;
    if let Some(s) = optimizer {
        s.validate()?;
    }
    sweep_components(
        &doc.project,
        &doc.components,
        sweep,
        optimizer,
        run_observer,
        observer,
    )
}

/// [`sweep_project_with`] of a project with separate components, without
/// [`ProjectDocument::validate`].
pub(crate) fn sweep_components(
    project: &Project,
    components: &Library,
    sweep: &ProjectSweep,
    optimizer: Option<&OptimizerSettings>,
    run_observer: &mut dyn FnMut(Progress) -> Control,
    observer: &mut dyn FnMut(OptimizeProgress) -> Control,
) -> Result<ProjectSweepRun, IoError> {
    sweep_components_threads(
        project,
        components,
        sweep,
        optimizer,
        crate::parallel::threads(),
        run_observer,
        observer,
    )
}

/// [`sweep_components`] on `threads` worker threads (1: serial, in grid order).
pub(crate) fn sweep_components_threads(
    project: &Project,
    components: &Library,
    sweep: &ProjectSweep,
    optimizer: Option<&OptimizerSettings>,
    threads: usize,
    run_observer: &mut dyn FnMut(Progress) -> Control,
    observer: &mut dyn FnMut(OptimizeProgress) -> Control,
) -> Result<ProjectSweepRun, IoError> {
    check_project_sweep(project, sweep)?;
    let axis_values = sweep.axis_values()?;
    let circuit = matches!(project.study, Study::Circuit { .. });
    let optimizer = optimizer.filter(|_| !circuit);
    // The grid in row-major order (last axis fastest), as `grid_sweep_values` walks it.
    let total = axis_values.iter().map(Vec::len).product::<usize>();
    let mut grid: Vec<Vec<f64>> = Vec::with_capacity(total);
    let mut digit = vec![0usize; axis_values.len()];
    for _ in 0..total {
        grid.push(digit.iter().zip(&axis_values).map(|(&d, v)| v[d]).collect());
        for k in (0..digit.len()).rev() {
            digit[k] += 1;
            if digit[k] < axis_values[k].len() {
                break;
            }
            digit[k] = 0;
        }
    }
    // The kernel runs, in parallel (`crate::parallel`); results in grid order.
    let mut failed = 0;
    let side = crate::parallel::map_points(
        &grid,
        threads,
        |x: &Vec<f64>, obs: &mut dyn FnMut(Progress) -> Control| {
            evaluate(project, components, &sweep.axes, x, optimizer, obs)
        },
        &|r: &PointRecord| matches!(r.outcome, Outcome::Cancelled),
        run_observer,
        &mut |n, total, r: &PointRecord| {
            if r.failed() {
                failed += 1;
            }
            observer(OptimizeProgress::new(n, Some(total), failed, None))
        },
    )
    .ok_or(IoError::Calculation(jouleon_core::Error::Cancelled))?;
    // The core's bookkeeping (records, failure checks) over the finished points, in order.
    let mut k = 0;
    let mut objective = |_: &[f64]| -> jouleon_core::Result<Evaluation> {
        let out = match &side[k].outcome {
            Outcome::Cancelled => Err(jouleon_core::Error::Cancelled),
            Outcome::Failed(f) => Err(f.core.clone()),
            Outcome::Done(ev) => ev.clone(),
        };
        k += 1;
        out
    };
    let records = grid_sweep_values(&axis_values, &mut objective, &mut |_| Control::Continue)
        .map_err(IoError::Calculation)?;
    let mut outputs: Vec<SweepOutput> = Vec::new();
    for rec in &side {
        for (key, unit, _) in &rec.values {
            if !outputs.iter().any(|o| &o.key == key) {
                outputs.push(SweepOutput {
                    key: key.clone(),
                    unit: unit.clone(),
                });
            }
        }
    }
    let points = side
        .into_iter()
        .zip(&records.points)
        .map(|(rec, core)| {
            let values = outputs
                .iter()
                .map(|o| {
                    rec.values
                        .iter()
                        .find(|(k, _, _)| *k == o.key)
                        .and_then(|(_, _, v)| *v)
                })
                .collect();
            let error = match rec.outcome {
                Outcome::Failed(f) => Some(f.message),
                _ => None,
            };
            ProjectSweepPoint {
                x: core.x.clone(),
                values,
                error,
                result: rec.result,
            }
        })
        .collect();
    Ok(ProjectSweepRun {
        axis_values,
        outputs,
        points,
        records,
    })
}

/// Why a point failed: the message of the step that failed (as the old single-purpose sweeps
/// reported it) and the core error recorded in [`ProjectSweepRun::records`].
struct PointFail {
    message: String,
    core: jouleon_core::Error,
}

impl PointFail {
    /// A project error (setting a parameter, the template run, the optimizer objective).
    fn io(e: IoError) -> Self {
        PointFail {
            message: e.to_string(),
            core: to_core_error(e),
        }
    }

    /// An own-circuit error message (setting a symbol parameter, the circuit run).
    fn circuit(m: String) -> Self {
        PointFail {
            core: jouleon_core::Error::InvalidParameter(m.clone()),
            message: m,
        }
    }
}

enum Outcome {
    Done(jouleon_core::Result<Evaluation>),
    Failed(PointFail),
    Cancelled,
}

struct PointRecord {
    values: Vec<(String, String, Option<f64>)>,
    outcome: Outcome,
    result: Option<SweepPointResult>,
}

impl PointRecord {
    /// Whether the core records the point as failed (run or objective error, or a
    /// non-finite objective or constraint value).
    fn failed(&self) -> bool {
        match &self.outcome {
            Outcome::Done(Ok(ev)) => ev
                .objectives
                .iter()
                .chain(&ev.constraints)
                .any(|v| !v.is_finite()),
            _ => true,
        }
    }
}

fn failed(f: PointFail) -> PointRecord {
    PointRecord {
        values: Vec::new(),
        outcome: Outcome::Failed(f),
        result: None,
    }
}

/// `project` with the axis values `x` set in axis order.
fn apply(project: &Project, axes: &[ProjectSweepAxis], x: &[f64]) -> Result<Project, PointFail> {
    let mut p = project.clone();
    for (a, &v) in axes.iter().zip(x) {
        match &a.target {
            SweepTarget::Project(param) => {
                set_parameter(&mut p, *param, v).map_err(PointFail::io)?
            }
            SweepTarget::Circuit { symbol, parameter } => {
                set_circuit_target(&mut p, symbol, parameter, v).map_err(PointFail::circuit)?
            }
        }
    }
    Ok(p)
}

fn evaluate(
    project: &Project,
    components: &Library,
    axes: &[ProjectSweepAxis],
    x: &[f64],
    optimizer: Option<&OptimizerSettings>,
    run_observer: &mut dyn FnMut(Progress) -> Control,
) -> PointRecord {
    let p = match apply(project, axes, x) {
        Ok(p) => p,
        Err(f) => return failed(f),
    };
    if matches!(p.study, Study::Circuit { .. }) {
        return match simulate_circuit_project(&p, components, run_observer) {
            Err(CircuitRunError::Solver(jouleon_core::Error::Cancelled)) => PointRecord {
                values: Vec::new(),
                outcome: Outcome::Cancelled,
                result: None,
            },
            Err(e) => failed(PointFail::circuit(e.to_string())),
            Ok(r) => {
                let w = |k: &str| (k.to_string(), "W".to_string());
                let c = |k: &str| (k.to_string(), "°C".to_string());
                let mut values = vec![
                    (w("total_loss"), Some(r.device_loss())),
                    (w("p_sources"), Some(r.p_sources)),
                    (
                        c("t_j_max"),
                        r.devices.iter().map(|d| d.t_j).reduce(f64::max),
                    ),
                ];
                if let Some(t) = r.t_sink {
                    values.push((c("t_sink"), Some(t)));
                }
                for d in &r.devices {
                    values.push((w(&format!("loss:{}", d.name)), Some(d.total())));
                }
                for d in &r.devices {
                    values.push((c(&format!("t_j:{}", d.name)), Some(d.t_j)));
                }
                for x in &r.resistors {
                    values.push((w(&format!("loss:{}", x.name)), Some(x.p)));
                    values.push((c(&format!("t:{}", x.name)), Some(x.t)));
                }
                PointRecord {
                    values: values.into_iter().map(|((k, u), v)| (k, u, v)).collect(),
                    outcome: Outcome::Done(Ok(Evaluation::default())),
                    result: Some(SweepPointResult::Circuit(CircuitSweepValues {
                        devices: r.devices,
                        resistors: r.resistors,
                        element_power: r.run.element_power,
                        p_sources: r.p_sources,
                        thermal_iterations: r.thermal_iterations,
                    })),
                }
            }
        };
    }
    let r = match run(&p, components, &p.simulation, run_observer) {
        Ok(e) => e.result,
        Err(IoError::Calculation(jouleon_core::Error::Cancelled)) => {
            return PointRecord {
                values: Vec::new(),
                outcome: Outcome::Cancelled,
                result: None,
            }
        }
        Err(e) => return failed(PointFail::io(e)),
    };
    let mut values: Vec<(String, String, Option<f64>)> = Vec::new();
    let mut put = |k: String, u: &str, v: Option<f64>| values.push((k, u.to_string(), v));
    put("total_loss".into(), "W", Some(r.total_loss));
    put("efficiency".into(), "1", r.efficiency);
    let t_j: Vec<f64> = r.devices.iter().map(|d| d.t_j).collect();
    let p_out = crate::resonant::output_power(&p, components, &t_j)
        .or_else(|| crate::evaluate::study_output_power(&p));
    put("p_out".into(), "W", p_out);
    put(
        "t_j_max".into(),
        "°C",
        r.devices.iter().map(|d| d.t_j).reduce(f64::max),
    );
    if let Some(t) = r.t_sink {
        put("t_sink".into(), "°C", Some(t));
    }
    for d in &r.devices {
        put(
            format!("loss:{}", d.part),
            "W",
            Some(d.conduction + d.switching + d.reverse_recovery),
        );
    }
    if let Some(l) = &r.inductor {
        put("loss:inductor".into(), "W", Some(l.p_core + l.p_winding));
    }
    if let Some(c) = r.capacitor.filter(|_| p.simulation.esr.is_some()) {
        put("loss:capacitor".into(), "W", Some(c.p_esr));
    }
    for d in &r.devices {
        put(format!("t_j:{}", d.part), "°C", Some(d.t_j));
    }
    let outcome = match optimizer {
        None => Outcome::Done(Ok(Evaluation::default())),
        Some(s) => match evaluate_result(&p, &r, s) {
            Err(e) => Outcome::Failed(PointFail::io(e)),
            Ok(ev) => {
                let unit = match s.objective {
                    OptimizerObjective::TotalLoss => "W",
                    OptimizerObjective::Efficiency => "1",
                    OptimizerObjective::MaxJunctionTemperature => "°C",
                };
                put("objective".into(), unit, ev.objectives.first().copied());
                let mut g = ev.constraints.iter().copied();
                if s.constraints.t_j_max.is_some() {
                    put("constraint:t_j_max".into(), "K", g.next());
                }
                if s.constraints.b_peak_max.is_some() {
                    put("constraint:b_peak_max".into(), "T", g.next());
                }
                Outcome::Done(Ok(ev))
            }
        },
    };
    PointRecord {
        values,
        outcome,
        result: Some(SweepPointResult::Template(Box::new(r))),
    }
}

#[cfg(test)]
mod parallel_tests {
    use super::*;
    use crate::ProjectDocument;

    const BUCK: &str = include_str!("../tests/shared/examples/projects/buck-optimizer.jouleon");
    const CIRCUIT: &str = include_str!("../tests/data/v12_circuit_sweep.jouleon");

    fn run(
        project: &Project,
        components: &Library,
        sweep: &ProjectSweep,
        optimizer: Option<&OptimizerSettings>,
        threads: usize,
    ) -> (ProjectSweepRun, Vec<OptimizeProgress>) {
        let mut seen = Vec::new();
        let r = sweep_components_threads(
            project,
            components,
            sweep,
            optimizer,
            threads,
            &mut |_| Control::Continue,
            &mut |p| {
                seen.push(p);
                Control::Continue
            },
        )
        .unwrap();
        (r, seen)
    }

    /// Parallel and serial sweeps give the same points bit for bit, including failed ones,
    /// and the same final progress.
    #[test]
    fn parallel_equals_serial() {
        let doc = ProjectDocument::from_json(BUCK).unwrap();
        let sw = ProjectSweep {
            axes: vec![
                ProjectSweepAxis {
                    target: SweepTarget::Project(ProjectParameter::LoadCurrent),
                    // -5 A fails in the kernel: failed points must line up too.
                    range: SweepRange::Values(vec![-5.0, 5.0, 10.0, 15.0, 20.0]),
                },
                ProjectSweepAxis {
                    target: SweepTarget::Project(ProjectParameter::SwitchingFrequency),
                    range: SweepRange::Grid {
                        lower: 5e4,
                        upper: 4e5,
                        points: 4,
                        spacing: SweepSpacing::Log,
                    },
                },
            ],
            outputs: Vec::new(),
        };
        let opt = doc.project.optimizer.clone();
        let (serial, p1) = run(&doc.project, &doc.components, &sw, opt.as_ref(), 1);
        for threads in [2, 4, 7] {
            let (par, p2) = run(&doc.project, &doc.components, &sw, opt.as_ref(), threads);
            assert_eq!(par, serial, "threads = {threads}");
            assert_eq!(p2.len(), p1.len());
            assert_eq!(p2.last(), p1.last());
            let counts: Vec<usize> = p2.iter().map(|p| p.evaluations).collect();
            assert_eq!(counts, (1..=20).collect::<Vec<_>>());
        }
        assert!(serial.failed() >= 1, "the -5 A row should fail");
        assert_eq!(p1.last().unwrap().failed, serial.records.failed());

        let c = Project::from_json(CIRCUIT).unwrap();
        let csw = ProjectSweep::circuit_values("R1", "r", vec![500.0, 1000.0, 2000.0, 4000.0]);
        let lib = Library::default();
        let (serial, _) = run(&c, &lib, &csw, None, 1);
        let (par, _) = run(&c, &lib, &csw, None, 3);
        assert_eq!(par, serial);
    }

    #[test]
    fn parallel_cancel() {
        let doc = ProjectDocument::from_json(BUCK).unwrap();
        let sw = ProjectSweep {
            axes: vec![ProjectSweepAxis {
                target: SweepTarget::Project(ProjectParameter::LoadCurrent),
                range: SweepRange::Values(vec![5.0, 10.0, 15.0, 20.0, 25.0, 30.0]),
            }],
            outputs: Vec::new(),
        };
        for threads in [1, 3] {
            let e = sweep_components_threads(
                &doc.project,
                &doc.components,
                &sw,
                None,
                threads,
                &mut |_| Control::Continue,
                &mut |p| {
                    if p.evaluations >= 2 {
                        Control::Stop
                    } else {
                        Control::Continue
                    }
                },
            )
            .unwrap_err();
            assert!(
                matches!(e, IoError::Calculation(jouleon_core::Error::Cancelled)),
                "{e:?}"
            );
        }
        // A stop from the observer of the single runs (forwarded from the workers).
        let c = Project::from_json(CIRCUIT).unwrap();
        let csw = ProjectSweep::circuit_values("R1", "r", vec![500.0, 1000.0, 2000.0, 4000.0]);
        for threads in [1, 3] {
            let mut seen = 0;
            let e = sweep_components_threads(
                &c,
                &Library::default(),
                &csw,
                None,
                threads,
                &mut |_| {
                    seen += 1;
                    Control::Stop
                },
                &mut |_| Control::Continue,
            )
            .unwrap_err();
            assert!(seen >= 1);
            assert!(
                matches!(e, IoError::Calculation(jouleon_core::Error::Cancelled)),
                "{e:?}"
            );
        }
    }
}
