//! Verification of `surrogate_minimize` against closed-form test functions with known minima
//! (AGENTS.md rule 5: the expected optima are analytic or literature values, never outputs of
//! the code under test). Both model kinds run every case; the asserted value is the best
//! *kernel* point, i.e. the test function evaluated at the returned x.

use std::f64::consts::PI;
use std::time::Instant;

use jouleon_core::optimize::{ConstraintMode, Control, Evaluation, Parameter};
use jouleon_core::Result;
use jouleon_surrogate::{
    surrogate_minimize, CheckRole, ModelKind, SurrogateOptions, SurrogateResult,
};

fn run(
    params: &[Parameter],
    kind: ModelKind,
    constraint_mode: ConstraintMode,
    f: impl Fn(&[f64]) -> Evaluation,
) -> SurrogateResult {
    let options = SurrogateOptions {
        model: kind,
        constraint_mode,
        ..SurrogateOptions::default()
    };
    let mut oracle =
        |xs: &[Vec<f64>]| -> Vec<Result<Evaluation>> { xs.iter().map(|x| Ok(f(x))).collect() };
    let t = Instant::now();
    let r = surrogate_minimize(params, &options, &mut oracle, &mut |_| Control::Continue).unwrap();
    eprintln!(
        "{kind:?}: f = {:.6} at {:?}, {} kernel runs, {} rounds, converged {}, {:.2?}",
        r.evaluation.objectives[0],
        r.x,
        r.kernel_runs,
        r.rounds,
        r.converged,
        t.elapsed()
    );
    // Only kernel values are reported: the best point is a kernel record with the same value.
    assert_eq!(r.history[r.best].record.x, r.x);
    assert_eq!(f(&r.x), r.evaluation);
    r
}

const KINDS: [ModelKind; 2] = [ModelKind::Rbf, ModelKind::Mlp];

/// Shifted sphere f(x) = Σ (x_i − c_i)², minimum 0 at x = c (closed form), box [−5, 5]^d.
fn sphere(d: usize) {
    let c = [1.3, -2.1, 0.7, 3.2];
    let params: Vec<Parameter> = (0..d)
        .map(|i| Parameter::continuous(&format!("x{i}"), -5.0, 5.0))
        .collect();
    for kind in KINDS {
        let r = run(&params, kind, ConstraintMode::Reject, |x| {
            Evaluation::objective(x.iter().zip(&c).map(|(a, b)| (a - b).powi(2)).sum())
        });
        // Values over the box reach ~ 4·d·30; 0.05 is < 0.1 % of that range and means
        // |x − c| < 0.23 (the surrogate's job is to find the basin, not to polish digits).
        assert!(r.evaluation.objectives[0] < 0.05, "{kind:?} d={d}: {r:?}");
        assert!(r.history.iter().any(|h| h.role == CheckRole::Uncertain));
    }
}

#[test]
fn shifted_sphere_2d() {
    sphere(2);
}

#[test]
fn shifted_sphere_4d() {
    sphere(4);
}

/// Branin–Hoo (Dixon & Szegö, Towards Global Optimisation 2, 1978; Jones, Schonlau & Welch,
/// J. Global Optim. 13 (1998) 455–492): global minimum 0.397887 at (−π, 12.275),
/// (π, 2.275) and (9.42478, 2.475) on [−5, 10] × [0, 15].
#[test]
fn branin() {
    let b = 5.1 / (4.0 * PI * PI);
    let c = 5.0 / PI;
    let t = 1.0 / (8.0 * PI);
    let f = move |x: &[f64]| {
        Evaluation::objective(
            (x[1] - b * x[0] * x[0] + c * x[0] - 6.0).powi(2)
                + 10.0 * (1.0 - t) * x[0].cos()
                + 10.0,
        )
    };
    let params = [
        Parameter::continuous("x1", -5.0, 10.0),
        Parameter::continuous("x2", 0.0, 15.0),
    ];
    let minima = [(-PI, 12.275), (PI, 2.275), (9.42478, 2.475)];
    for kind in KINDS {
        let r = run(&params, kind, ConstraintMode::Reject, f);
        let v = r.evaluation.objectives[0];
        assert!((v - 0.397887).abs() < 0.01 * 0.397887, "{kind:?}: {v}");
        let near = minima
            .iter()
            .map(|m| ((r.x[0] - m.0).powi(2) + (r.x[1] - m.1).powi(2)).sqrt())
            .fold(f64::INFINITY, f64::min);
        assert!(near < 0.1, "{kind:?}: {:?}", r.x);
    }
}

/// min (x − 2)² + (y − 1)² subject to g = x + y − 2 ≤ 0 on [−3, 3]²: the unconstrained
/// minimum (2, 1) is infeasible, so the optimum is its projection onto x + y = 2,
/// (1.5, 0.5) with f* = 0.5 (Lagrange: ∇f = −μ∇g gives x − 2 = y − 1).
fn constrained(kind: ModelKind, mode: ConstraintMode) {
    let params = [
        Parameter::continuous("x", -3.0, 3.0),
        Parameter::continuous("y", -3.0, 3.0),
    ];
    let r = run(&params, kind, mode, |x| Evaluation {
        objectives: vec![(x[0] - 2.0).powi(2) + (x[1] - 1.0).powi(2)],
        constraints: vec![x[0] + x[1] - 2.0],
    });
    let v = r.evaluation.objectives[0];
    match mode {
        ConstraintMode::Reject => {
            assert!(r.feasible);
            assert!((0.5 - 1e-12..0.5 * 1.01).contains(&v), "{kind:?}: {v}");
        }
        ConstraintMode::Penalty { weight } => {
            // Exterior penalty optimum (symmetric in x − 2 = y − 1 = −t): merit 2t² + w(1 − 2t)²
            // is smallest at t = w/(1 + 2w), with merit w/(1 + 2w) = 0.499975 for w = 1e4.
            let want = weight / (1.0 + 2.0 * weight);
            assert!(
                (r.merit - want).abs() < 0.01 * want,
                "{kind:?}: {}",
                r.merit
            );
        }
    }
    // 1 % in f allows |x − x*| up to ~0.05 along the boundary (f grows quadratically from
    // 0.5 along x + y = 2: f = 0.5 + 2s², s the shift).
    assert!(
        (r.x[0] - 1.5).abs() < 0.05 && (r.x[1] - 0.5).abs() < 0.05,
        "{:?}",
        r.x
    );
}

#[test]
fn constrained_optimum_on_the_boundary_reject() {
    for kind in KINDS {
        constrained(kind, ConstraintMode::Reject);
    }
}

#[test]
fn constrained_optimum_on_the_boundary_penalty() {
    for kind in KINDS {
        constrained(kind, ConstraintMode::Penalty { weight: 1e4 });
    }
}
