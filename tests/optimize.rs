//! Optimizer of a project (V20-IO-02): `optimize` / `sweep` mapped to
//! `jouleon_core::optimize`.
//!
//! Closed-form optimum (stands in for acceptance 4 of issue #193: the project model has no
//! parallel device count, so the parameter with a closed-form optimum is f_sw at a fixed
//! inductance). Synchronous buck, equal switches, CCM with I_v = I − ΔI/2 > 0, constant
//! junction temperature (R_th,ja = 1 µK/W, T_a = 25 °C so R_DS(on) = R_25):
//!
//! ```text
//! ΔI(f) = k/f,  k = (V_in − V_out)·D/L
//! P(f)  = R·(I² + ΔI²/12)                                   (both switches, D + (1−D) = 1)
//!       + f·(E_on·(I − ΔI/2) + E_off·(I + ΔI/2))·V_in/(I_ref·V_ref)  (high side hard, LS soft)
//!       = R·I² + R·k²/(12 f²) + f·(E_on + E_off)·I·V_in/(I_ref·V_ref) + const
//! dP/df = 0  →  f* = (R·k²·I_ref·V_ref / (6·(E_on + E_off)·I·V_in))^(1/3)
//! ```
//!
//! With example-si-100v (R = 4 mΩ, E_on + E_off = 100 µJ at 50 A / 50 V), 48 V → 12 V,
//! I = 30 A, L = 10 µH: k = 36·0.25/1e-5 = 9e5 A·Hz and f* = (9.375e12)^(1/3) ≈ 21.09 kHz,
//! ΔI* ≈ 42.7 A (I_v ≈ 8.7 A > 0); on [16 kHz, 200 kHz] I_v stays > 0, so the formula holds on
//! the whole interval.

use jouleon_core::optimize::Spacing;
use jouleon_io::{
    evaluate_document, evaluate_point, optimize, sweep, IoError, OptimizerConstraints,
    OptimizerObjective, OptimizerParameter, OptimizerSettings, ProjectDocument, ProjectParameter,
    Study,
};
use serde_json::{json, Value};

const EXAMPLE: &str = include_str!("../../../examples/projects/buck-optimizer.jouleon");

fn f_sw_settings(objective: OptimizerObjective) -> OptimizerSettings {
    OptimizerSettings {
        parameters: vec![OptimizerParameter {
            parameter: ProjectParameter::SwitchingFrequency,
            lower: 16e3,
            upper: 200e3,
            initial: None,
        }],
        objective,
        constraints: OptimizerConstraints::default(),
        method: None,
        x_tol: Some(1e-8),
        max_evaluations: None,
        penalty_weight: None,
    }
}

/// The example with a negligible thermal resistance at 25 °C (constant T_j).
fn isothermal() -> ProjectDocument {
    let mut v: Value = serde_json::from_str(EXAMPLE).unwrap();
    v["thermal"]["t_ambient"] = 25.0.into();
    for d in v["thermal"]["devices"].as_array_mut().unwrap() {
        d["r_case_ambient"] = 0.0.into();
        d["junction_case"] = json!({ "type": "foster", "elements": [{ "r": 1e-6, "tau": 1e-3 }] });
    }
    ProjectDocument::from_json(&v.to_string()).unwrap()
}

fn f_star() -> f64 {
    let (r, e, i_ref, v_ref): (f64, f64, f64, f64) = (4e-3, 100e-6, 50.0, 50.0);
    let (v_in, v_out, i, l) = (48.0, 12.0, 30.0, 10e-6);
    let k = (v_in - v_out) * (v_out / v_in) / l;
    (r * k * k * i_ref * v_ref / (6.0 * e * i * v_in)).cbrt()
}

#[test]
fn f_sw_optimum_matches_the_closed_form() {
    let doc = isothermal();
    let want = f_star();
    assert!((want - 21_086.0).abs() < 1.0, "{want}");
    for objective in [
        OptimizerObjective::TotalLoss,
        OptimizerObjective::Efficiency,
    ] {
        let o = optimize(&doc, &f_sw_settings(objective)).unwrap();
        let got = o.result.x[0];
        // T_j − 25 °C ≈ 1e-6 K/W · 8 W changes R by ~1e-8 relative: f* agrees to far better
        // than 1e-5; the limit is the flatness of P near the minimum (√ε relative in f).
        assert!(
            (got - want).abs() <= 1e-5 * want,
            "{objective:?}: {got} vs {want}"
        );
        assert!(o.result.feasible);
        // The returned project carries the optimum.
        match &o.project.study {
            Study::Buck {
                operating_point, ..
            } => assert_eq!(operating_point.f_sw, got),
            _ => unreachable!(),
        }
    }
}

#[test]
fn optimizer_agrees_with_a_dense_sweep_on_the_example() {
    // Acceptance 3: the example project (2 K/W, 40 °C, electro-thermal coupling) as stored.
    let doc = ProjectDocument::from_json(EXAMPLE).unwrap();
    let settings = doc.project.optimizer.clone().unwrap();
    let o = optimize(&doc, &settings).unwrap();
    let n = 921;
    let s = sweep(&doc, &settings, n, Spacing::Linear).unwrap();
    assert_eq!(s.failed(), 0);
    let step = (settings.parameters[0].upper - settings.parameters[0].lower) / (n - 1) as f64;
    let best = s
        .points
        .iter()
        .min_by(|a, b| {
            let fa = a.evaluation.as_ref().unwrap().objectives[0];
            let fb = b.evaluation.as_ref().unwrap().objectives[0];
            fa.total_cmp(&fb)
        })
        .unwrap();
    assert!(
        (o.result.x[0] - best.x[0]).abs() <= step,
        "optimizer {} vs sweep {} (step {step})",
        o.result.x[0],
        best.x[0]
    );
    // The optimum is not worse than any sweep point.
    let f_best = best.evaluation.as_ref().unwrap().objectives[0];
    assert!(o.result.evaluation.objectives[0] <= f_best + 1e-9 * f_best);
    // The coupled optimum lies near the isothermal closed form (R_DS(on) rises with T_j,
    // which moves it up a little); a sanity bound, not the verification.
    assert!((o.result.x[0] - f_star()).abs() < 0.2 * f_star());
    // T_j,max constraint (125 °C) holds and is reported as g = T_j,max − 125 K.
    let g = o.result.evaluation.constraints[0];
    let r = evaluate_document(&ProjectDocument {
        project: o.project.clone(),
        components: doc.components.clone(),
    })
    .unwrap();
    let t_max = r.devices.iter().map(|d| d.t_j).fold(f64::MIN, f64::max);
    assert!((g - (t_max - 125.0)).abs() < 1e-9 && g <= 0.0);
}

#[test]
fn binding_t_j_constraint_moves_the_optimum() {
    // A limit 0.5 K below the unconstrained optimum's T_j,max with a quadratic penalty: the
    // penalised optimum moves to a lower T_j,max. (With hard rejects a 1-D Brent search may
    // never hit a narrow feasible window, so the penalty mode is the right one here.)
    let doc = ProjectDocument::from_json(EXAMPLE).unwrap();
    let mut settings = doc.project.optimizer.clone().unwrap();
    let free = optimize(&doc, &settings).unwrap();
    let g_free = free.result.evaluation.constraints[0];
    settings.constraints.t_j_max = Some(g_free + 125.0 - 0.5);
    settings.penalty_weight = Some(100.0);
    let o = optimize(&doc, &settings).unwrap();
    let t_new = o.result.evaluation.constraints[0] + g_free + 125.0 - 0.5;
    assert!(t_new < g_free + 125.0, "{t_new}");
    assert!(o.result.x[0] != free.result.x[0]);
    // Nothing is feasible with hard rejects: the core reports no usable point.
    settings.penalty_weight = None;
    settings.constraints.t_j_max = Some(-300.0);
    assert!(matches!(
        optimize(&doc, &settings),
        Err(IoError::Calculation(_))
    ));
}

#[test]
fn bad_settings_are_errors() {
    let doc = ProjectDocument::from_json(EXAMPLE).unwrap();
    let mut s = f_sw_settings(OptimizerObjective::TotalLoss);
    s.parameters[0].parameter = ProjectParameter::PowerFactor;
    let e = optimize(&doc, &s).unwrap_err().to_string();
    assert!(e.contains("power_factor"), "{e}");
    let mut s = f_sw_settings(OptimizerObjective::TotalLoss);
    s.parameters.clear();
    assert!(matches!(optimize(&doc, &s), Err(IoError::Invalid(_))));
    let mut s = f_sw_settings(OptimizerObjective::TotalLoss);
    s.parameters.push(s.parameters[0].clone());
    assert!(matches!(optimize(&doc, &s), Err(IoError::Invalid(_))));
    let s = f_sw_settings(OptimizerObjective::TotalLoss);
    assert!(evaluate_point(&doc, &s, &[1.0, 2.0]).is_err());
    // b_peak_max without magnetics design inputs.
    let mut s = f_sw_settings(OptimizerObjective::TotalLoss);
    s.constraints.b_peak_max = Some(0.3);
    let e = evaluate_point(&doc, &s, &[50e3]).unwrap_err().to_string();
    assert!(e.contains("inductor"), "{e}");
}
