//! Surrogate-assisted optimisation of a project (feature `surrogate`, v2.13.0) against the
//! kernel minimiser `jouleon_io::optimize` (Brent / Nelder–Mead on the same project: an
//! independent search path over the same kernel, AGENTS.md rule 5).
//!
//! Acceptance (v2.13.0 plan): the surrogate's best kernel point is within 1 % of the kernel
//! minimiser's objective, and the surrogate run needs at most 10 % of the kernel runs of a
//! full grid sweep at the same resolution. Reference grid: 101 points per axis (1 % of each
//! range, the resolution at which a grid locates the optimum to the 1 % the loop's stop rule
//! targets), i.e. 101^d runs.
//!
//! The example's 1-parameter case (f_sw only) is too easy for the 10 % criterion: the start
//! sample alone is 20 runs against a 101-point grid. It is checked for the optimum only; the
//! run-count criterion is checked on 2- and 3-parameter variants built here from the same
//! example (f_sw, inductance L, ambient temperature), which the buck study supports.
#![cfg(feature = "surrogate")]

use std::time::Instant;

use jouleon_core::circuit::Control;
use jouleon_core::Error;
use jouleon_io::{
    optimize, surrogate_optimize, IoError, OptimizerParameter, OptimizerSettings, ProjectDocument,
    ProjectParameter, Simulation, SimulationMode, Study,
};
use jouleon_surrogate::{ModelKind, SurrogateOptions, SurrogatePhase};

const EXAMPLE: &str = include_str!("shared/examples/projects/buck-optimizer.jouleon");

fn doc() -> ProjectDocument {
    ProjectDocument::from_json(EXAMPLE).unwrap()
}

fn param(parameter: ProjectParameter, lower: f64, upper: f64) -> OptimizerParameter {
    OptimizerParameter {
        parameter,
        lower,
        upper,
        initial: None,
    }
}

/// The example's settings with `parameters` instead of f_sw alone.
fn settings(parameters: Vec<OptimizerParameter>) -> OptimizerSettings {
    let mut s = doc()
        .project
        .optimizer
        .expect("the example has optimizer settings");
    s.parameters = parameters;
    s
}

fn compare(s: &OptimizerSettings, run_count_check: bool) {
    let d = doc();
    let t = Instant::now();
    let kernel = optimize(&d, s).unwrap();
    let t_kernel = t.elapsed();
    let f_ref = kernel.result.evaluation.objectives[0];
    let grid = 101usize.pow(s.parameters.len() as u32);
    for model in [ModelKind::Rbf, ModelKind::Mlp] {
        let options = SurrogateOptions {
            model,
            ..SurrogateOptions::default()
        };
        let t = Instant::now();
        let run = surrogate_optimize(&d, s, &options, &mut |_| Control::Continue).unwrap();
        let r = &run.result;
        let f = r.evaluation.objectives[0];
        eprintln!(
            "d={} {model:?}: P = {f:.5} W at {:?} with {} kernel runs ({} rounds, converged \
             {}) in {:.2?}; kernel minimiser P = {f_ref:.5} W at {:?} with {} runs in \
             {t_kernel:.2?}; grid {grid}",
            s.parameters.len(),
            r.x,
            r.kernel_runs,
            r.rounds,
            r.converged,
            t.elapsed(),
            kernel.result.x,
            kernel.result.evaluations,
        );
        assert!(r.feasible);
        assert!(
            (f - f_ref).abs() <= 0.01 * f_ref,
            "{model:?}: {f} vs {f_ref}"
        );
        if run_count_check {
            assert!(
                r.kernel_runs * 10 <= grid,
                "{model:?}: {} runs",
                r.kernel_runs
            );
        }
        // The returned project carries the best kernel parameters.
        let Study::Buck {
            operating_point, ..
        } = &run.project.study
        else {
            panic!("buck study expected")
        };
        assert_eq!(operating_point.f_sw, r.x[0]);
    }
}

#[test]
fn buck_f_sw_optimum_matches_the_kernel_minimiser() {
    compare(&doc().project.optimizer.unwrap(), false);
}

#[test]
fn buck_two_parameters() {
    compare(
        &settings(vec![
            param(ProjectParameter::SwitchingFrequency, 5e3, 200e3),
            param(ProjectParameter::Inductance, 3e-6, 30e-6),
        ]),
        true,
    );
}

#[test]
fn buck_three_parameters() {
    compare(
        &settings(vec![
            param(ProjectParameter::SwitchingFrequency, 5e3, 200e3),
            param(ProjectParameter::Inductance, 3e-6, 30e-6),
            param(ProjectParameter::AmbientTemperature, 25.0, 60.0),
        ]),
        true,
    );
}

#[test]
fn progress_reports_every_kernel_run_and_cancel_works() {
    let d = doc();
    let s = d.project.optimizer.clone().unwrap();
    let mut seen = Vec::new();
    let r = surrogate_optimize(&d, &s, &SurrogateOptions::default(), &mut |p| {
        seen.push(p);
        Control::Continue
    })
    .unwrap();
    // The last report counts every kernel run; batch reports count up within a batch.
    assert_eq!(seen.last().unwrap().kernel_runs, r.result.kernel_runs);
    assert!(seen.iter().any(|p| p.phase == SurrogatePhase::Sampling
        && p.batch_done > 0
        && p.batch_done < p.batch_size));
    let e = surrogate_optimize(&d, &s, &SurrogateOptions::default(), &mut |p| {
        if p.kernel_runs >= 5 {
            Control::Stop
        } else {
            Control::Continue
        }
    });
    assert!(matches!(e, Err(IoError::Calculation(Error::Cancelled))));
}

#[test]
fn invalid_settings_are_rejected() {
    let d = doc();
    let mut s = d.project.optimizer.clone().unwrap();
    s.parameters.clear();
    assert!(matches!(
        surrogate_optimize(&d, &s, &SurrogateOptions::default(), &mut |_| {
            Control::Continue
        }),
        Err(IoError::Invalid(_))
    ));
}

/// Simulated push-pull with two parameters: the surrogate learns the deviation from the analytic mode and
/// finds the optimum of the kernel minimiser with at most 40 runs (without it at least 55: 40 of the start sample
/// and 15 of a round).
#[test]
fn a_simulated_push_pull_learns_the_deviation_from_the_closed_form() {
    let mut d = ProjectDocument::from_json(include_str!(
        "shared/examples/projects/push-pull-converter.jouleon"
    ))
    .unwrap();
    d.project.simulation = Simulation {
        mode: SimulationMode::Shooting,
        ..Simulation::default()
    };
    let s = settings(vec![
        param(ProjectParameter::SwitchingFrequency, 60e3, 160e3),
        param(ProjectParameter::LoadCurrent, 5.0, 10.0),
    ]);
    let s = OptimizerSettings {
        constraints: Default::default(),
        ..s
    };
    let f_ref = optimize(&d, &s).unwrap().result.evaluation.objectives[0];
    let options = SurrogateOptions::default();
    let r = surrogate_optimize(&d, &s, &options, &mut |_| Control::Continue)
        .unwrap()
        .result;
    assert!(r.cheap_model_used);
    assert!(r.kernel_runs <= 40, "{} runs", r.kernel_runs);
    let f = r.evaluation.objectives[0];
    assert!(f <= 1.01 * f_ref, "{f} vs {f_ref}");
    // A buck simulates in less time than the search on its closed form would take.
    let mut buck = doc();
    buck.project.simulation = Simulation {
        mode: SimulationMode::Shooting,
        c_out: Some(100e-6),
        ..Simulation::default()
    };
    let s = doc().project.optimizer.unwrap();
    let r = surrogate_optimize(&buck, &s, &options, &mut |_| Control::Continue).unwrap();
    assert!(!r.result.cheap_model_used);
}
