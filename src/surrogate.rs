//! Surrogate-assisted optimisation of a project (feature `surrogate`, v2.13.0).
//!
//! [`surrogate_optimize`] minimises the same objective with the same constraints as
//! [`crate::optimize`], but lets `jouleon_surrogate::surrogate_minimize` decide where the
//! kernel runs: a Latin hypercube start sample, a surrogate model (RBF or MLP ensemble) and
//! batches of kernel checks. Every kernel run is [`crate::evaluate_point`] (one project run),
//! and the runs of a batch are independent, so they go through [`crate::parallel::map_points`]
//! on [`crate::parallel::threads`] threads. Only kernel results are reported; the surrogate's
//! estimates appear next to them.
//!
//! For converters whose simulation takes far longer than the closed form ([`cheap_document`]) the surrogate
//! learns the deviation of the simulation from the analytic mode and needs fewer runs.

use std::cell::{Cell, RefCell};

use jouleon_core::circuit::Control;
use jouleon_core::optimize::{ConstraintMode, Evaluation};
use jouleon_surrogate::{
    surrogate_minimize, surrogate_minimize_with_cheap_model, SurrogateOptions, SurrogateProgress,
    SurrogateResult,
};

use crate::optimizer::{check_parameters, to_core_error};
use crate::OptimizerSettings;
use crate::{
    evaluate_point, parallel, set_parameter, IoError, Project, ProjectDocument, SimulationMode,
    Study,
};

/// Result of [`surrogate_optimize`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSurrogateRun {
    /// The surrogate loop's result: every kernel record with the surrogate's estimate, the
    /// best kernel point (order of the settings' parameters), kernel runs and rounds.
    pub result: SurrogateResult,
    /// The project with the best kernel parameter values applied.
    pub project: Project,
}

/// The project in the analytic mode, as the cheap model of its own simulation: for a simulated full bridge or
/// push-pull, where one simulation takes as long as a hundred analytic runs. `None` for the others: the
/// simulation of a buck, boost, half bridge, flyback or DAB takes about 1 ms, and the exact analytic mode of the
/// resonant converters is not much faster than their simulation, so the search would take longer.
fn cheap_document(doc: &ProjectDocument) -> Option<ProjectDocument> {
    let slow = matches!(
        doc.project.study,
        Study::FullBridge { .. } | Study::PushPull { .. }
    );
    (slow && doc.project.simulation.mode != SimulationMode::Analytic).then(|| {
        let mut cheap = doc.clone();
        cheap.project.simulation.mode = SimulationMode::Analytic;
        cheap
    })
}

/// Minimises `settings.objective` of the project over `settings.parameters` (1 to
/// `jouleon_surrogate::MAX_PARAMETERS` = 6, also more than the 4 continuous ones of
/// [`crate::optimize`]) with a surrogate model.
///
/// `options` sets the model and the loop; its `objective` and `constraint_mode` are replaced
/// by the settings' (objective 0, `penalty_weight` → penalty, else reject). The settings'
/// `method`, `x_tol` and `max_evaluations` do not apply. Integer parameters (turns) are
/// rounded. `observer` is called at every phase of the loop and after every finished kernel
/// run ([`SurrogateProgress::batch_done`]); [`Control::Stop`] cancels.
///
/// # Errors
///
/// [`IoError::Invalid`] for invalid settings, a project that fails
/// [`ProjectDocument::validate`] or a parameter the project does not have;
/// [`IoError::Calculation`] for the loop's errors (invalid bounds or options, more than 6
/// parameters, `NoConvergence` when no kernel point was usable, `Cancelled`).
pub fn surrogate_optimize(
    doc: &ProjectDocument,
    settings: &OptimizerSettings,
    options: &SurrogateOptions,
    observer: &mut dyn FnMut(SurrogateProgress) -> Control,
) -> Result<ProjectSurrogateRun, IoError> {
    doc.validate()?;
    settings.validate()?;
    check_parameters(&doc.project, settings)?;
    let options = SurrogateOptions {
        objective: 0,
        constraint_mode: match settings.penalty_weight {
            Some(weight) => ConstraintMode::Penalty { weight },
            None => ConstraintMode::Reject,
        },
        ..options.clone()
    };
    // The loop's observer and the batch progress of the oracle share the caller's observer.
    let observer = RefCell::new(observer);
    let last: Cell<Option<SurrogateProgress>> = Cell::new(None);
    let threads = parallel::threads();
    let mut oracle = |xs: &[Vec<f64>]| -> Vec<jouleon_core::Result<Evaluation>> {
        let eval = |x: &Vec<f64>, _: &mut dyn FnMut(jouleon_core::circuit::Progress) -> Control| {
            evaluate_point(doc, settings, x).map_err(to_core_error)
        };
        let done =
            &mut |n: usize, _total: usize, _: &jouleon_core::Result<Evaluation>| match last.get() {
                Some(p) => (observer.borrow_mut())(p.with_batch_done(n)),
                None => Control::Continue,
            };
        match parallel::map_points(
            xs,
            threads,
            eval,
            &|_| false,
            &mut |_| Control::Continue,
            done,
        ) {
            Some(r) => r,
            None => xs
                .iter()
                .map(|_| Err(jouleon_core::Error::Cancelled))
                .collect(),
        }
    };
    let mut loop_observer = |p: SurrogateProgress| {
        last.set(Some(p));
        (observer.borrow_mut())(p)
    };
    let parameters = settings.core_parameters();
    let result = match cheap_document(doc) {
        None => surrogate_minimize(&parameters, &options, &mut oracle, &mut loop_observer),
        Some(cheap) => {
            let mut cheap_oracle = |xs: &[Vec<f64>]| {
                parallel::map_points(
                    xs,
                    threads,
                    |x, _| evaluate_point(&cheap, settings, x).map_err(to_core_error),
                    &|_| false,
                    &mut |_| Control::Continue,
                    &mut |_, _, _: &jouleon_core::Result<Evaluation>| Control::Continue,
                )
                .unwrap_or_default()
            };
            surrogate_minimize_with_cheap_model(
                &parameters,
                &options,
                &mut oracle,
                &mut cheap_oracle,
                &mut loop_observer,
            )
        }
    }
    .map_err(IoError::Calculation)?;
    let mut project = doc.project.clone();
    for (p, &v) in settings.parameters.iter().zip(&result.x) {
        set_parameter(&mut project, p.parameter, v)?;
    }
    Ok(ProjectSurrogateRun { result, project })
}
