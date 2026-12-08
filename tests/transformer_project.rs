//! Format version 12 (Jouleon 2.10): the `transformer` section, the load-profile lifetime and
//! hysteresis keys, and their rejection in version 11.
//!
//! Expected values are closed forms from the stored inputs, never results of the code under
//! test: the ungapped magnetizing inductance is L_m = μ0·μ_r·N²·A_e/l_e with the library data of
//! `example-ee-core` (A_e = 83 mm², l_e = 74 mm) and `example-ferrite` (μ_r = 2000).

use jouleon_core::mission::LifetimeModel;
use jouleon_io::{
    evaluate_transformer, example_transformer, template_default_project, IoError, Project,
    ProjectDocument, TemplateTopology, FORMAT_VERSION,
};

const DRIVE_CYCLE: &str = include_str!("../../../examples/projects/buck-drive-cycle.jouleon");

fn with_transformer() -> Project {
    let mut p = template_default_project(TemplateTopology::Buck);
    p.transformer = Some(example_transformer());
    p
}

fn assert_rejected_in_v11(text: &str, what: &str) {
    assert!(text.starts_with("{\n  \"format_version\": 13,"));
    let old = text.replacen("\"format_version\": 13,", "\"format_version\": 11,", 1);
    let e = ProjectDocument::from_json(&old).unwrap_err();
    assert!(matches!(e, IoError::Invalid(_)), "{e:?}");
    let msg = e.to_string();
    assert!(
        msg.contains(what) && msg.contains("added in version 12"),
        "{msg}"
    );
}

#[test]
fn transformer_section_round_trips_and_needs_version_12() {
    assert_eq!(FORMAT_VERSION, 13);
    let p = with_transformer();
    let s = p.to_json().unwrap();
    assert!(s.contains("\"transformer\""));
    let q = Project::from_json(&s).unwrap();
    assert_eq!(q, p);
    assert_eq!(q.to_json().unwrap(), s);
    assert_rejected_in_v11(&s, "transformer");
}

#[test]
fn example_transformer_magnetizing_inductance_is_the_closed_form() {
    let doc = ProjectDocument::from(with_transformer());
    let r = evaluate_transformer(&doc).unwrap();
    let mu0 = 4.0e-7 * std::f64::consts::PI;
    let l_m = mu0 * 2000.0 * 8.0_f64.powi(2) * 83e-6 / 74e-3;
    assert!(
        (r.l_m - l_m).abs() <= 1e-3 * l_m,
        "L_m {} vs {l_m} H",
        r.l_m
    );
    assert_eq!(r.windings.len(), 2);
    // Ampère-turn balance of the stored ratios: |I_2| = 2·I_1 for the 8 : 4 example.
    assert!((r.windings[1].i_rms - 2.0 * r.windings[0].i_rms).abs() < 1e-9 * r.windings[1].i_rms);
}

#[test]
fn project_without_transformer_is_an_error_for_the_evaluation() {
    let doc = ProjectDocument::from(template_default_project(TemplateTopology::Buck));
    assert!(matches!(
        evaluate_transformer(&doc),
        Err(IoError::Invalid(_))
    ));
}

#[test]
fn non_finite_transformer_numbers_are_rejected_by_validate() {
    let mut p = with_transformer();
    p.transformer.as_mut().unwrap().gap = f64::NAN;
    let e = p.transformer.as_ref().unwrap().validate().unwrap_err();
    assert!(e.to_string().contains("gap"), "{e}");
}

#[test]
fn load_profile_lifetime_and_hysteresis_round_trip_and_need_version_12() {
    let mut p = Project::from_json(DRIVE_CYCLE).unwrap();
    let lp = p
        .load_profile
        .as_mut()
        .expect("drive cycle has a load profile");
    lp.rainflow_hysteresis = Some(2.0);
    lp.lifetime = Some(LifetimeModel::lesit());
    let s = p.to_json().unwrap();
    assert!(s.contains("\"rainflow_hysteresis\": 2.0"));
    assert!(s.contains("\"model\": \"lesit\""));
    let q = Project::from_json(&s).unwrap();
    assert_eq!(q, p);
    assert_rejected_in_v11(&s, "lifetime");
}
