//! Behaviour of `surrogate_minimize` and the models beyond the optimum: determinism,
//! failures, cancellation, integer and six parameters, option checks.

use jouleon_core::optimize::{Control, Evaluation, Parameter};
use jouleon_core::{Error, Result};
use jouleon_surrogate::{
    surrogate_minimize, CheckRole, MlpEnsemble, MlpOptions, ModelKind, SurrogateModel,
    SurrogateOptions, SurrogatePhase,
};

fn sphere(x: &[f64]) -> Evaluation {
    Evaluation::objective(x.iter().map(|v| (v - 0.3).powi(2)).sum())
}

fn oracle_of(
    f: impl Fn(&[f64]) -> Result<Evaluation>,
) -> impl FnMut(&[Vec<f64>]) -> Vec<Result<Evaluation>> {
    move |xs: &[Vec<f64>]| xs.iter().map(|x| f(x)).collect()
}

/// Same data and seeds give bit-identical MLP predictions (own PRNG for the weights, no
/// global generator).
#[test]
fn mlp_ensemble_is_bit_identical_for_the_same_data() {
    let z: Vec<Vec<f64>> = jouleon_core::optimize::latin_hypercube(40, 2, 5)
        .into_iter()
        .map(|u| u.iter().map(|v| 2.0 * v - 1.0).collect())
        .collect();
    let y: Vec<Vec<f64>> = z
        .iter()
        .map(|p| vec![p[0] * p[0] - p[1], (3.0 * p[1]).sin()])
        .collect();
    let opts = MlpOptions {
        iterations: 300,
        ..MlpOptions::default()
    };
    let probe = vec![vec![0.1, 0.2], vec![-0.7, 0.9]];
    let mut a = MlpEnsemble::new(opts.clone());
    a.fit(&z, &y).unwrap();
    let mut b = MlpEnsemble::new(opts.clone());
    b.fit(&z, &y).unwrap();
    let (pa, pb) = (a.predict(&probe).unwrap(), b.predict(&probe).unwrap());
    for (p, q) in pa.iter().zip(&pb) {
        for (u, v) in p.mean.iter().chain(&p.std).zip(q.mean.iter().chain(&q.std)) {
            assert_eq!(u.to_bits(), v.to_bits());
        }
    }
    // The members differ (spread > 0) and another seed gives other predictions.
    assert!(pa[0].std.iter().all(|&s| s > 0.0));
    let mut c = MlpEnsemble::new(MlpOptions { seed: 7, ..opts });
    c.fit(&z, &y).unwrap();
    assert_ne!(c.predict(&probe).unwrap(), pa);
}

#[test]
fn whole_loop_is_deterministic() {
    let params = [
        Parameter::continuous("a", -1.0, 1.0),
        Parameter::continuous("b", -1.0, 1.0),
    ];
    let run = || {
        surrogate_minimize(
            &params,
            &SurrogateOptions::default(),
            &mut oracle_of(|x| Ok(sphere(x))),
            &mut |_| Control::Continue,
        )
        .unwrap()
    };
    assert_eq!(run(), run());
}

/// Failed kernel points are recorded, not fitted, and never the result; a region that always
/// fails (x0 > 0.5) is avoided. The minimum of the sphere at 0.3 is outside it.
#[test]
fn failed_points_are_recorded_and_skipped() {
    let params = [
        Parameter::continuous("a", -1.0, 1.0),
        Parameter::continuous("b", -1.0, 1.0),
    ];
    let r = surrogate_minimize(
        &params,
        &SurrogateOptions::default(),
        &mut oracle_of(|x| {
            if x[0] > 0.5 {
                Err(Error::InvalidParameter("outside the model's range".into()))
            } else {
                Ok(sphere(x))
            }
        }),
        &mut |_| Control::Continue,
    )
    .unwrap();
    assert!(r.failed_runs > 0);
    let failed = r
        .history
        .iter()
        .filter(|h| h.record.evaluation.is_none())
        .count();
    assert_eq!(failed, r.failed_runs);
    assert!(r
        .history
        .iter()
        .all(|h| h.record.evaluation.is_some() || h.record.error.is_some()));
    assert!(r.evaluation.objectives[0] < 1e-3, "{r:?}");
}

#[test]
fn observer_stop_and_oracle_cancel_end_with_cancelled() {
    let params = [Parameter::continuous("a", -1.0, 1.0)];
    let mut phases = Vec::new();
    let e = surrogate_minimize(
        &params,
        &SurrogateOptions::default(),
        &mut oracle_of(|x| Ok(sphere(x))),
        &mut |p| {
            phases.push(p.phase);
            if p.phase == SurrogatePhase::Searching {
                Control::Stop
            } else {
                Control::Continue
            }
        },
    );
    assert_eq!(e, Err(Error::Cancelled));
    assert_eq!(
        phases,
        [
            SurrogatePhase::Sampling,
            SurrogatePhase::Sampling,
            SurrogatePhase::Fitting,
            SurrogatePhase::Searching
        ]
    );
    let e = surrogate_minimize(
        &params,
        &SurrogateOptions::default(),
        &mut oracle_of(|_| Err(Error::Cancelled)),
        &mut |_| Control::Continue,
    );
    assert_eq!(e, Err(Error::Cancelled));
}

/// Integer parameter: (n − 7)² + (x − 0.25)² with n ∈ 1..20, minimum 0 at n = 7, x = 0.25.
#[test]
fn integer_parameter_is_rounded() {
    let params = [
        Parameter::integer("n", 1, 20),
        Parameter::continuous("x", -1.0, 1.0),
    ];
    let r = surrogate_minimize(
        &params,
        &SurrogateOptions::default(),
        &mut oracle_of(|x| {
            assert_eq!(x[0], x[0].round());
            Ok(Evaluation::objective(
                (x[0] - 7.0).powi(2) + (x[1] - 0.25).powi(2),
            ))
        }),
        &mut |_| Control::Continue,
    )
    .unwrap();
    assert_eq!(r.x[0], 7.0);
    // The stop rule tests agreement of kernel and surrogate to 1 % of max(|f|, 1e-3·range),
    // range ≈ 170 here, not the distance to the true optimum; with one integer cell per
    // value of n the samples at n = 7 are sparse. f < 0.01 (|x − 0.25| < 0.1) is what the
    // run promises: the right integer and the basin of x.
    assert!(r.evaluation.objectives[0] < 0.01, "{:?}", r.x);
}

/// Six parameters (the limit), log-scaled ones included: Σ ln(x_i/c_i)² has its minimum 0 at
/// x = c (closed form).
#[test]
fn six_parameters_with_log_axes() {
    let c = [2e4, 3e-6, 0.4, 150.0, 7.0, 0.05];
    let params = [
        Parameter::continuous("f_sw", 1e4, 1e6),
        Parameter::continuous("l", 1e-6, 1e-4),
        Parameter::continuous("a", 0.1, 0.9),
        Parameter::continuous("t", 25.0, 400.0),
        Parameter::continuous("r", 1.0, 30.0),
        Parameter::continuous("g", 0.01, 0.2),
    ];
    let r = surrogate_minimize(
        &params,
        &SurrogateOptions::default(),
        &mut oracle_of(|x| {
            Ok(Evaluation::objective(
                x.iter().zip(&c).map(|(v, ci)| (v / ci).ln().powi(2)).sum(),
            ))
        }),
        &mut |_| Control::Continue,
    )
    .unwrap();
    // 0.01 = each factor within ~4 % of c_i on average.
    assert!(r.evaluation.objectives[0] < 0.01, "{r:?}");
    assert!(r.kernel_runs <= 120 + 5 * 15);
}

/// Two objectives: points of the predicted Pareto front are checked.
#[test]
fn pareto_points_with_two_objectives() {
    let params = [
        Parameter::continuous("a", 0.0, 1.0),
        Parameter::continuous("b", 0.0, 1.0),
    ];
    let r = surrogate_minimize(
        &params,
        &SurrogateOptions {
            max_rounds: 1,
            ..SurrogateOptions::default()
        },
        &mut oracle_of(|x| {
            Ok(Evaluation {
                objectives: vec![x[0] + 0.1 * x[1], (1.0 - x[0]).powi(2) + x[1]],
                constraints: vec![],
            })
        }),
        &mut |_| Control::Continue,
    )
    .unwrap();
    assert!(r.history.iter().any(|h| h.role == CheckRole::Pareto));
    // Estimates are attached to every checked point, not to the start sample.
    for h in &r.history {
        assert_eq!(h.estimate.is_some(), h.role != CheckRole::Initial);
    }
}

#[test]
fn invalid_input_is_rejected() {
    let p7: Vec<Parameter> = (0..7)
        .map(|i| Parameter::continuous(&format!("x{i}"), 0.0, 1.0))
        .collect();
    let mut oracle = oracle_of(|x| Ok(sphere(x)));
    let mut obs = |_| Control::Continue;
    assert!(matches!(
        surrogate_minimize(&p7, &SurrogateOptions::default(), &mut oracle, &mut obs),
        Err(Error::InvalidParameter(_))
    ));
    assert!(matches!(
        surrogate_minimize(&[], &SurrogateOptions::default(), &mut oracle, &mut obs),
        Err(Error::InvalidParameter(_))
    ));
    let bad = SurrogateOptions {
        rel_tol: 0.0,
        ..SurrogateOptions::default()
    };
    assert!(matches!(
        surrogate_minimize(&p7[..2], &bad, &mut oracle, &mut obs),
        Err(Error::InvalidParameter(_))
    ));
    let bad = SurrogateOptions {
        model: ModelKind::Mlp,
        mlp: MlpOptions {
            members: 1,
            ..MlpOptions::default()
        },
        ..SurrogateOptions::default()
    };
    assert!(bad.validate().is_err());
    // An oracle that drops results is an error, not a silent mismatch.
    let mut short = |_: &[Vec<f64>]| -> Vec<Result<Evaluation>> { vec![] };
    assert!(matches!(
        surrogate_minimize(&p7[..1], &SurrogateOptions::default(), &mut short, &mut obs),
        Err(Error::InvalidParameter(_))
    ));
    // Every point fails: no usable point.
    let mut fail = oracle_of(|_| Err(Error::InvalidParameter("no".into())));
    assert!(matches!(
        surrogate_minimize(&p7[..1], &SurrogateOptions::default(), &mut fail, &mut obs),
        Err(Error::NoConvergence { .. })
    ));
}
