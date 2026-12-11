//! Optimizer settings of a project (the `optimizer` section, since format version 8) and the
//! mapping of a project to `jouleon_core::optimize`.
//!
//! [`optimize`] minimises an [`OptimizerObjective`] of the project's study over
//! [`ProjectParameter`]s within bounds: each evaluation writes the parameter values into a copy
//! of the project ([`set_parameter`]) and runs the project's study exactly like
//! [`crate::evaluate_document`] (same simulation mode and components). Constraints are
//! g = T_j,max(result) − `t_j_max` (K) and g = B̂ − `b_peak_max` (T, from the inductor's
//! magnetics design, [`crate::evaluate_magnetics_design`]). The search itself is
//! `jouleon_core::optimize::minimize` (Brent / golden section for one continuous parameter,
//! Nelder–Mead for 2–4, enumeration of integer parameters); [`sweep`] is its grid sweep.

use jouleon_core::circuit::Control;
use jouleon_core::optimize::{
    grid_sweep, minimize, ConstraintMode, Evaluation, OptimizeOptions, OptimizeProgress,
    OptimizeResult, Parameter, ParameterKind, ScalarMethod, Spacing, SweepAxis, SweepResult,
};
use serde::{Deserialize, Serialize};

use crate::evaluate::run;
use crate::magnetics::magnetics_design_inputs;
use crate::{
    set_parameter, IoError, Project, ProjectDocument, ProjectParameter, ProjectResult,
    ProjectSweep, ProjectSweepAxis, SweepRange, SweepSpacing, SweepTarget,
};

/// What [`optimize`] minimises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptimizerObjective {
    /// Total loss of the result in W (`ProjectResult::total_loss`).
    #[default]
    TotalLoss,
    /// Efficiency, maximised: the objective value is −η (dimensionless); a point without a
    /// defined η fails.
    Efficiency,
    /// Highest junction temperature of all devices in °C.
    MaxJunctionTemperature,
}

/// One optimisation parameter of the `optimizer` section. The kind follows the parameter:
/// [`ProjectParameter::Turns`] is integer (enumerated), all others continuous.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OptimizerParameter {
    /// The project parameter.
    pub parameter: ProjectParameter,
    /// Lower bound in the parameter's unit (finite, ≤ `upper`).
    pub lower: f64,
    /// Upper bound in the parameter's unit (finite).
    pub upper: f64,
    /// Start value for Nelder–Mead in the parameter's unit (finite); absent: middle of the box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<f64>,
}

/// Constraints of the `optimizer` section (feasible when every given limit holds).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct OptimizerConstraints {
    /// Limit of the highest junction temperature in °C (finite).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_j_max: Option<f64>,
    /// Limit of the inductor's peak flux density B̂ in T (finite); needs a buck inductor with
    /// magnetics design inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b_peak_max: Option<f64>,
}

impl OptimizerConstraints {
    fn is_empty(&self) -> bool {
        self.t_j_max.is_none() && self.b_peak_max.is_none()
    }
}

/// One-dimensional search method of the `optimizer` section
/// (`jouleon_core::optimize::ScalarMethod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptimizerMethod {
    /// Brent's method (default).
    #[default]
    Brent,
    /// Golden-section search.
    GoldenSection,
}

/// The `optimizer` section of a project file (since format version 8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OptimizerSettings {
    /// Parameters and their bounds (1 to 4 continuous plus integer ones; each parameter at most
    /// once).
    pub parameters: Vec<OptimizerParameter>,
    /// What is minimised.
    pub objective: OptimizerObjective,
    /// Constraints; absent: unconstrained.
    #[serde(default, skip_serializing_if = "OptimizerConstraints::is_empty")]
    pub constraints: OptimizerConstraints,
    /// Method for one continuous parameter; absent: Brent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<OptimizerMethod>,
    /// Position tolerance relative to each parameter range (dimensionless, (0, 0.1]); absent:
    /// 1e-6.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_tol: Option<f64>,
    /// Budget of evaluations (≥ 1); absent: 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_evaluations: Option<u32>,
    /// Quadratic penalty weight for violated constraints (objective unit per constraint
    /// unit², finite, > 0); absent: violations are rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub penalty_weight: Option<f64>,
}

/// Default relative position tolerance of [`optimize`] (dimensionless). Coarser than the
/// core default because each evaluation runs a coupled electro-thermal solve whose own
/// tolerance limits the reachable accuracy.
pub const DEFAULT_X_TOL: f64 = 1e-6;

/// Default evaluation budget of [`optimize`] (count).
pub const DEFAULT_MAX_EVALUATIONS: u32 = 1000;

impl OptimizerSettings {
    /// Structural checks: at least one parameter, each at most once, every number finite.
    /// Bounds and option ranges are checked by `jouleon-core` when the optimizer runs.
    pub fn validate(&self) -> Result<(), IoError> {
        let bad = |m: String| Err(IoError::Invalid(format!("optimizer.{m}")));
        if self.parameters.is_empty() {
            return bad("parameters is empty".into());
        }
        for (k, p) in self.parameters.iter().enumerate() {
            if self.parameters[..k]
                .iter()
                .any(|q| q.parameter == p.parameter)
            {
                return bad(format!(
                    "parameters[{k}]: parameter {} is listed twice",
                    p.parameter
                ));
            }
            for (name, x) in [
                ("lower", Some(p.lower)),
                ("upper", Some(p.upper)),
                ("initial", p.initial),
            ] {
                if let Some(x) = x.filter(|x| !x.is_finite()) {
                    return bad(format!(
                        "parameters[{k}].{name} = {x} is not a finite number"
                    ));
                }
            }
        }
        for (name, x) in [
            ("constraints.t_j_max", self.constraints.t_j_max),
            ("constraints.b_peak_max", self.constraints.b_peak_max),
            ("x_tol", self.x_tol),
            ("penalty_weight", self.penalty_weight),
        ] {
            if let Some(x) = x.filter(|x| !x.is_finite()) {
                return bad(format!("{name} = {x} is not a finite number"));
            }
        }
        Ok(())
    }

    /// The core parameters (name = [`ProjectParameter::name`]).
    pub fn core_parameters(&self) -> Vec<Parameter> {
        self.parameters
            .iter()
            .map(|p| Parameter {
                name: p.parameter.name().into(),
                lower: p.lower,
                upper: p.upper,
                kind: if p.parameter.is_integer() {
                    ParameterKind::Integer
                } else {
                    ParameterKind::Continuous
                },
                initial: p.initial,
            })
            .collect()
    }

    /// The core options (defaults [`DEFAULT_X_TOL`], [`DEFAULT_MAX_EVALUATIONS`], Brent,
    /// reject).
    pub fn core_options(&self) -> OptimizeOptions {
        OptimizeOptions {
            objective: 0,
            constraint_mode: match self.penalty_weight {
                Some(weight) => ConstraintMode::Penalty { weight },
                None => ConstraintMode::Reject,
            },
            scalar_method: match self.method.unwrap_or_default() {
                OptimizerMethod::Brent => ScalarMethod::Brent,
                OptimizerMethod::GoldenSection => ScalarMethod::GoldenSection,
            },
            x_tol: self.x_tol.unwrap_or(DEFAULT_X_TOL),
            max_evaluations: self.max_evaluations.unwrap_or(DEFAULT_MAX_EVALUATIONS) as usize,
        }
    }
}

/// Evaluates the objective and constraints of `settings` for `project` with the parameter
/// values `x` (order and units of `settings.parameters`). This is the objective closure that
/// [`optimize`] and [`sweep`] pass to the core; public so that callers can evaluate single
/// points the same way.
///
/// The [`Evaluation`] has one objective value (see [`OptimizerObjective`]) and one constraint
/// value per given limit, in the order `t_j_max` (K), `b_peak_max` (T).
///
/// # Errors
///
/// [`IoError::Invalid`] if `x` has the wrong length or a value cannot be set; the errors of
/// [`crate::evaluate_document`] and [`crate::evaluate_magnetics_design`].
pub fn evaluate_point(
    doc: &ProjectDocument,
    settings: &OptimizerSettings,
    x: &[f64],
) -> Result<Evaluation, IoError> {
    if x.len() != settings.parameters.len() {
        return Err(IoError::Invalid(format!(
            "{} parameter values for {} parameters",
            x.len(),
            settings.parameters.len()
        )));
    }
    let mut project = doc.project.clone();
    for (p, &v) in settings.parameters.iter().zip(x) {
        set_parameter(&mut project, p.parameter, v)?;
    }
    point(&project, doc, settings)
}

fn point(
    project: &Project,
    doc: &ProjectDocument,
    settings: &OptimizerSettings,
) -> Result<Evaluation, IoError> {
    let r = run(project, &doc.components, &project.simulation, &mut |_| {
        Control::Continue
    })?
    .result;
    evaluate_result(project, &r, settings)
}

/// Objective and constraints of `settings` (see [`evaluate_point`]) from the result `r` of
/// `project`.
pub(crate) fn evaluate_result(
    project: &Project,
    r: &ProjectResult,
    settings: &OptimizerSettings,
) -> Result<Evaluation, IoError> {
    let t_j_max = r
        .devices
        .iter()
        .map(|d| d.t_j)
        .fold(f64::NEG_INFINITY, f64::max);
    let objective = match settings.objective {
        OptimizerObjective::TotalLoss => r.total_loss,
        OptimizerObjective::Efficiency => -r.efficiency.ok_or_else(|| {
            IoError::Invalid("the efficiency is not defined at this point".into())
        })?,
        OptimizerObjective::MaxJunctionTemperature => t_j_max,
    };
    let mut constraints = Vec::new();
    if let Some(limit) = settings.constraints.t_j_max {
        constraints.push(t_j_max - limit);
    }
    if let Some(limit) = settings.constraints.b_peak_max {
        let (design, excitation, t_a) = magnetics_design_inputs(project)?;
        let b = design
            .evaluate(&excitation, t_a)
            .map_err(IoError::Calculation)?
            .b_peak;
        constraints.push(b - limit);
    }
    Ok(Evaluation {
        objectives: vec![objective],
        constraints,
    })
}

/// Result of [`optimize`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectOptimization {
    /// The core's result (best parameter vector in the order of the settings' parameters,
    /// its evaluation, history of every evaluation).
    pub result: OptimizeResult,
    /// The project with the best parameter values applied.
    pub project: Project,
}

/// [`optimize_observed`] without an observer.
///
/// # Errors
///
/// As [`optimize_observed`].
pub fn optimize(
    doc: &ProjectDocument,
    settings: &OptimizerSettings,
) -> Result<ProjectOptimization, IoError> {
    optimize_observed(doc, settings, &mut |_| Control::Continue)
}

/// Minimises `settings.objective` of the project over `settings.parameters` (module docs).
/// Points whose evaluation fails (e.g. outside the core's valid range) are recorded in the
/// history and skipped by the search.
///
/// # Errors
///
/// [`IoError::Invalid`] for invalid settings, a project that fails [`ProjectDocument::validate`]
/// or a parameter the project does not have; [`IoError::Calculation`] for the core's errors
/// (invalid bounds or options, `NoConvergence` when no point was usable, `Cancelled`).
pub fn optimize_observed(
    doc: &ProjectDocument,
    settings: &OptimizerSettings,
    observer: &mut dyn FnMut(OptimizeProgress) -> Control,
) -> Result<ProjectOptimization, IoError> {
    doc.validate()?;
    settings.validate()?;
    check_parameters(&doc.project, settings)?;
    let mut objective = |x: &[f64]| evaluate_point(doc, settings, x).map_err(to_core_error);
    let result = minimize(
        &settings.core_parameters(),
        &mut objective,
        &settings.core_options(),
        observer,
    )
    .map_err(IoError::Calculation)?;
    let mut project = doc.project.clone();
    for (p, &v) in settings.parameters.iter().zip(&result.x) {
        set_parameter(&mut project, p.parameter, v)?;
    }
    Ok(ProjectOptimization { result, project })
}

/// Grid sweep of `settings.parameters` (1 to 3) over their bounds with `points` values per
/// axis and `spacing` (integer parameters rounded), each point evaluated by
/// [`evaluate_point`]. A wrapper of [`crate::sweep_project_with`] with one grid axis per
/// parameter; the result is its [`crate::ProjectSweepRun::records`].
///
/// # Errors
///
/// As [`optimize_observed`], plus the axis errors (more than 3 parameters, too many
/// points, log spacing with a bound ≤ 0).
pub fn sweep(
    doc: &ProjectDocument,
    settings: &OptimizerSettings,
    points: usize,
    spacing: Spacing,
) -> Result<SweepResult, IoError> {
    sweep_observed(doc, settings, points, spacing, &mut |_| Control::Continue)
}

/// [`sweep`] with `observer` called after every point ([`Control::Stop`] cancels).
///
/// # Errors
///
/// As [`sweep`], plus `IoError::Calculation(Error::Cancelled)`.
pub fn sweep_observed(
    doc: &ProjectDocument,
    settings: &OptimizerSettings,
    points: usize,
    spacing: Spacing,
    observer: &mut dyn FnMut(OptimizeProgress) -> Control,
) -> Result<SweepResult, IoError> {
    sweep_run(doc, settings, points, spacing, observer).map(|r| r.records)
}

/// [`sweep_observed`] with every output of the project sweep: the full
/// [`crate::ProjectSweepRun`] (its `records` are [`sweep_observed`]'s result).
///
/// # Errors
///
/// As [`sweep_observed`].
pub fn sweep_run(
    doc: &ProjectDocument,
    settings: &OptimizerSettings,
    points: usize,
    spacing: Spacing,
    observer: &mut dyn FnMut(OptimizeProgress) -> Control,
) -> Result<crate::ProjectSweepRun, IoError> {
    doc.validate()?;
    settings.validate()?;
    check_parameters(&doc.project, settings)?;
    let sweep = ProjectSweep {
        axes: settings
            .parameters
            .iter()
            .map(|p| ProjectSweepAxis {
                target: SweepTarget::Project(p.parameter),
                range: SweepRange::Grid {
                    lower: p.lower,
                    upper: p.upper,
                    points: u32::try_from(points).unwrap_or(u32::MAX),
                    spacing: match spacing {
                        Spacing::Linear => SweepSpacing::Linear,
                        Spacing::Log => SweepSpacing::Log,
                    },
                },
            })
            .collect(),
        outputs: Vec::new(),
    };
    // Keep the core's own errors for the axis and grid checks of the former direct call.
    let axes: Vec<SweepAxis> = settings
        .parameters
        .iter()
        .map(|p| SweepAxis {
            name: p.parameter.name().into(),
            lower: p.lower,
            upper: p.upper,
            points,
            spacing,
            integer: p.parameter.is_integer(),
        })
        .collect();
    let check = grid_sweep(&axes, &mut |_| Ok(Evaluation::default()), &mut |_| {
        Control::Stop
    });
    match check {
        Err(jouleon_core::Error::Cancelled) => {}
        Err(e) => return Err(IoError::Calculation(e)),
        Ok(_) => {}
    }
    crate::sweep::sweep_components(
        &doc.project,
        &doc.components,
        &sweep,
        Some(settings),
        &mut |_| Control::Continue,
        observer,
    )
}

/// Every parameter can be set on the project (fails early instead of at every point).
pub(crate) fn check_parameters(
    project: &Project,
    settings: &OptimizerSettings,
) -> Result<(), IoError> {
    let mut p = project.clone();
    for q in &settings.parameters {
        let value = if q.parameter.is_integer() {
            q.lower.ceil().max(1.0)
        } else {
            q.lower
        };
        set_parameter(&mut p, q.parameter, value)?;
    }
    Ok(())
}

pub(crate) fn to_core_error(e: IoError) -> jouleon_core::Error {
    match e {
        IoError::Calculation(e) => e,
        other => jouleon_core::Error::InvalidParameter(other.to_string()),
    }
}
