//! Format version 8 (V20-IO-02): `load_profile`, `optimizer` and `study.inductor.design`, the
//! migration v7 → v8, the example projects, the shared parameter setter and the magnetics
//! design mapping.
//!
//! Independent expected values of the magnetics design (example-ee-core: A_e = 83 mm²,
//! l_e = 74 mm, h_w = 20 mm; example-ferrite μ_r = 2000; gap l_g = 1.33 mm with fringing),
//! from the reluctance model and McLyman's fringing factor written out here (Erickson &
//! Maksimović, magnetic circuits; McLyman 3rd ed., ch. 8):
//! F = 1 + (l_g/√A_e)·ln(2·h_w/l_g), R = (l_e − l_g)/(μ0·μ_r·A_e) + l_g/(μ0·F·A_e),
//! L = N²/R, B̂ = L·I_peak/(N·A_e) = N·I_peak/(R·A_e) with I_peak = I_out + ΔI/2 = 22 A.

use jouleon_core::losses::DesignTarget;
use jouleon_core::optimize::Spacing;
use jouleon_io::{
    evaluate_document, evaluate_magnetics_design, propose_magnetics_design, set_parameter, sweep,
    with_parameter, IoError, OptimizerConstraints, OptimizerObjective, OptimizerParameter,
    OptimizerSettings, Project, ProjectDocument, ProjectParameter, Study, FORMAT_VERSION,
};
use serde_json::{json, Value};

const V7: &str = include_str!("golden/v7.jouleon");
const V8: &str = include_str!("golden/v8.jouleon");
const V6: &str = include_str!("data/v6_buck_inductance_fit_range.jouleon");
const EXAMPLES: [(&str, &str); 3] = [
    (
        "buck-drive-cycle",
        include_str!("../../../examples/projects/buck-drive-cycle.jouleon"),
    ),
    (
        "buck-optimizer",
        include_str!("../../../examples/projects/buck-optimizer.jouleon"),
    ),
    (
        "buck-inductor-design",
        include_str!("../../../examples/projects/buck-inductor-design.jouleon"),
    ),
];
const DESIGN: &str = EXAMPLES[2].1;

#[test]
fn version_7_files_open_unchanged_and_v8_round_trips_byte_identically() {
    assert_eq!(FORMAT_VERSION, 10);
    // v7 → v8 → v9 changes only the version number.
    let doc = ProjectDocument::from_json(V7).unwrap();
    let s = doc.to_json().unwrap();
    assert_eq!(
        s,
        V7.replacen("\"format_version\": 7,", "\"format_version\": 10,", 1)
    );
    assert!(doc.project.load_profile.is_none() && doc.project.optimizer.is_none());
    // 8 → write (as version 9, v8 → v9 changes only the version) → read → write is
    // byte-identical, for the golden file and every example.
    for (name, text) in [("golden/v8", V8)].into_iter().chain(EXAMPLES) {
        let doc = ProjectDocument::from_json(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let s = doc.to_json().unwrap();
        let as_v9 = text.replacen("\"format_version\": 8,", "\"format_version\": 10,", 1);
        assert_eq!(s, as_v9, "{name}");
        assert_eq!(ProjectDocument::from_json(&s).unwrap(), doc, "{name}");
    }
}

#[test]
fn v8_sections_in_older_files_are_rejected() {
    let v8: Value = serde_json::from_str(V8).unwrap();
    for key in ["load_profile", "optimizer"] {
        let mut v: Value = serde_json::from_str(V7).unwrap();
        v[key] = v8[key].clone();
        let e = ProjectDocument::from_json(&v.to_string()).unwrap_err();
        assert!(matches!(&e, IoError::Invalid(m) if m.contains(key)), "{e}");
    }
    // An inductor with design inputs in a version-6 file.
    let mut v: Value = serde_json::from_str(V6).unwrap();
    let design: Value = serde_json::from_str(DESIGN).unwrap();
    v["study"]["inductor"]["design"] = design["study"]["inductor"]["design"].clone();
    let e = Project::from_json(&v.to_string()).unwrap_err();
    assert!(
        matches!(&e, IoError::Invalid(m) if m.contains("design")),
        "{e}"
    );
    // The same file as version 8 opens.
    v["format_version"] = 8.into();
    assert!(Project::from_json(&v.to_string()).is_ok());
}

#[test]
fn bad_v8_sections_are_errors_not_panics() {
    let edit = |f: &dyn Fn(&mut Value)| {
        let mut v: Value = serde_json::from_str(V8).unwrap();
        f(&mut v);
        ProjectDocument::from_json(&v.to_string())
    };
    for f in [
        &(|v: &mut Value| v["load_profile"]["channels"][0] = "i_out".into()) as &dyn Fn(&mut Value),
        &|v| v["load_profile"]["interpolation"] = "cubic".into(),
        &|v| v["optimizer"]["objective"] = "cost".into(),
        &|v| v["optimizer"]["parameters"][0]["parameter"] = "parallel".into(),
        &|v| v["load_profile"]["repeat"] = (-1).into(),
    ] {
        assert!(matches!(edit(f), Err(IoError::Json(_))));
    }
    for f in [
        &(|v: &mut Value| v["load_profile"]["channels"][1] = "load_current".into())
            as &dyn Fn(&mut Value),
        &|v| v["load_profile"]["values"][1] = json!([1.0]),
        &|v| v["load_profile"]["time"] = json!([0.0]),
        &|v| v["optimizer"]["parameters"] = json!([]),
    ] {
        assert!(matches!(edit(f), Err(IoError::Invalid(_))));
    }
    // Non-finite values cannot be written.
    let mut doc = ProjectDocument::from_json(V8).unwrap();
    doc.project.load_profile.as_mut().unwrap().values[0][0] = f64::NAN;
    assert!(matches!(doc.to_json(), Err(IoError::Invalid(_))));
    let mut doc = ProjectDocument::from_json(V8).unwrap();
    doc.project.optimizer.as_mut().unwrap().parameters[0].upper = f64::INFINITY;
    assert!(matches!(doc.to_json(), Err(IoError::Invalid(_))));
    let mut doc = ProjectDocument::from_json(DESIGN).unwrap();
    if let Study::Buck {
        inductor: Some(l), ..
    } = &mut doc.project.study
    {
        l.design.as_mut().unwrap().gap = f64::NAN;
    }
    assert!(matches!(doc.to_json(), Err(IoError::Invalid(_))));
    // Truncation never panics.
    for (k, _) in V8.char_indices().step_by(5) {
        assert!(ProjectDocument::from_json(&V8[..k]).is_err());
    }
}

#[test]
fn set_parameter_maps_every_parameter_and_rejects_missing_ones() {
    let buck = ProjectDocument::from_json(DESIGN).unwrap().project;
    let op = |p: &Project| match &p.study {
        Study::Buck {
            operating_point, ..
        } => *operating_point,
        _ => unreachable!(),
    };
    let p = with_parameter(&buck, ProjectParameter::Inductance, 2e-5).unwrap();
    assert_eq!((op(&p).l, op(&p).i_ripple), (Some(2e-5), None));
    let p = with_parameter(&p, ProjectParameter::RippleCurrent, 3.0).unwrap();
    assert_eq!((op(&p).l, op(&p).i_ripple), (None, Some(3.0)));
    for (param, value) in [
        (ProjectParameter::LoadCurrent, 7.0),
        (ProjectParameter::SwitchingFrequency, 1e5),
        (ProjectParameter::InputVoltage, 40.0),
        (ProjectParameter::OutputVoltage, 5.0),
        (ProjectParameter::AmbientTemperature, -10.0),
        (ProjectParameter::Turns, 12.0),
        (ProjectParameter::AirGap, 1e-3),
    ] {
        let p = with_parameter(&buck, param, value).unwrap();
        assert_ne!(p, buck, "{param}");
    }
    for (param, value) in [
        (ProjectParameter::ModulationIndex, 0.5),
        (ProjectParameter::PowerFactor, 0.5),
        (ProjectParameter::SinkResistance, 0.5),
        (ProjectParameter::Turns, 2.5),
        (ProjectParameter::Turns, 0.0),
        (ProjectParameter::LoadCurrent, f64::NAN),
    ] {
        let mut p = buck.clone();
        assert!(
            set_parameter(&mut p, param, value).is_err(),
            "{param} {value}"
        );
        assert_eq!(p, buck);
    }
}

/// Hand formulas of the module docs: (L in H, B̂ in T) for N turns.
fn hand_design(n: f64) -> (f64, f64) {
    let mu0 = 4e-7 * std::f64::consts::PI;
    let (a_e, l_e, h_w, mu_r, l_g) = (83e-6_f64, 74e-3, 20e-3, 2000.0, 1.33e-3);
    let f = 1.0 + (l_g / a_e.sqrt()) * (2.0 * h_w / l_g).ln();
    let r = (l_e - l_g) / (mu0 * mu_r * a_e) + l_g / (mu0 * f * a_e);
    (n * n / r, n * 22.0 / (r * a_e))
}

#[test]
fn magnetics_design_of_the_example_matches_the_reluctance_model() {
    let doc = ProjectDocument::from_json(DESIGN).unwrap();
    let r = evaluate_magnetics_design(&doc).unwrap();
    let (l, b_peak) = hand_design(10.0);
    // μ0 = 4π·1e-7 vs the core's constant (CODATA 2018: 1.25663706212e-6, rel 5e-10): 1e-8.
    assert!(
        (r.reluctance.l - l).abs() <= 1e-8 * l,
        "{} vs {l}",
        r.reluctance.l
    );
    assert!((r.b_peak - b_peak).abs() <= 1e-8 * b_peak);
    assert!((r.i_peak - 22.0).abs() < 1e-12);
    // L ≈ 11.2 µH, close to the 11.25 µH that gives the stored ripple of 4 A.
    assert!((l - 11.25e-6).abs() < 0.02 * 11.25e-6, "{l}");
    // The mode-1 loss balance of the project still evaluates (design is separate).
    assert!(evaluate_document(&doc).unwrap().inductor.is_some());
    // Without design inputs: a clear error.
    let mut d = doc.clone();
    if let Study::Buck {
        inductor: Some(l), ..
    } = &mut d.project.study
    {
        l.design = None;
    }
    let e = evaluate_magnetics_design(&d).unwrap_err().to_string();
    assert!(e.contains("design"), "{e}");
    // Unknown core id.
    let mut d = doc.clone();
    if let Study::Buck {
        inductor: Some(l), ..
    } = &mut d.project.study
    {
        l.design.as_mut().unwrap().core = "no-such-core".into();
    }
    assert!(matches!(
        evaluate_magnetics_design(&d),
        Err(IoError::Invalid(_))
    ));
    // A proposal for the same inductance finds designs.
    let p = propose_magnetics_design(
        &doc,
        &DesignTarget {
            l_target: 11.25e-6,
            k_sat: 0.8,
            fill_limit: 0.5,
            n_max: 30,
            gapped: true,
            t_ambient: 40.0,
        },
    )
    .unwrap();
    assert!(p.smallest_turns.is_some());
}

#[test]
fn b_peak_constraint_over_the_turns() {
    // B̂ = N·I_peak/(R·A_e) grows linearly with N (fixed gap), so with B̂ ≤ 0.25 T the
    // feasible turn counts are 1 … ⌊0.25/B̂(1)⌋ (hand formula).
    let doc = ProjectDocument::from_json(DESIGN).unwrap();
    let settings = OptimizerSettings {
        parameters: vec![OptimizerParameter {
            parameter: ProjectParameter::Turns,
            lower: 1.0,
            upper: 20.0,
            initial: None,
        }],
        objective: OptimizerObjective::TotalLoss,
        constraints: OptimizerConstraints {
            t_j_max: None,
            b_peak_max: Some(0.25),
        },
        method: None,
        x_tol: None,
        max_evaluations: None,
        penalty_weight: None,
    };
    let n_max = (0.25 / hand_design(1.0).1).floor();
    assert_eq!(n_max, 8.0);
    let s = sweep(&doc, &settings, 20, Spacing::Linear).unwrap();
    assert_eq!(s.axis_values[0].len(), 20);
    for p in &s.points {
        assert!(p.evaluation.is_some(), "N = {}: {:?}", p.x[0], p.error);
        assert_eq!(p.feasible, p.x[0] <= n_max, "N = {}", p.x[0]);
    }
    let o = jouleon_io::optimize(&doc, &settings).unwrap();
    assert!(o.result.x[0] <= n_max && o.result.feasible);
}
