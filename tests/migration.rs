//! Migration tests: stored files of older format versions must keep opening.
//!
//! The expected (current-version) projects are written out by hand from the documented migration rules in
//! `SCHEMA.md`, not produced by the migration code under test.

use jouleon_core::topology::BuckOperatingPoint;
use jouleon_io::{
    DeviceToAmbient, PartKind, PartRef, Project, Study, ThermalSetup, UnitSystem, FORMAT_VERSION,
};

const V1_BUCK: &str = include_str!("data/v1_buck.jouleon");

fn expected_v2_from_v1_buck() -> Project {
    let device = |part: &str| DeviceToAmbient {
        part: part.into(),
        r_case_ambient: 1.5,
        junction_case: None,
    };
    Project {
        name: "Buck 48→12 V".into(),
        units: UnitSystem::Si,
        parts: vec![
            PartRef {
                id: "high_side".into(),
                library_id: "example-si-100v".into(),
                kind: PartKind::Mosfet,
            },
            PartRef {
                id: "low_side".into(),
                library_id: "example-gan-650v".into(),
                kind: PartKind::Mosfet,
            },
        ],
        thermal: ThermalSetup::PerDevice {
            t_ambient: 40.0,
            devices: vec![device("high_side"), device("low_side")],
        },
        study: Study::Buck {
            operating_point: BuckOperatingPoint {
                v_in: 48.0,
                v_out: 12.0,
                i_out: 20.0,
                i_ripple: 4.0,
                f_sw: 200e3,
            }
            .into(),
            high_side: "high_side".into(),
            low_side: "low_side".into(),
            inductor: None,
            schematic: None,
        },
        simulation: jouleon_io::Simulation::default(),
        load_profile: None,
        optimizer: None,
        transformer: None,
        sweep: None,
    }
}

#[test]
fn stored_v1_file_is_version_1() {
    let v: serde_json::Value = serde_json::from_str(V1_BUCK).unwrap();
    assert_eq!(v["format_version"], 1);
}

#[test]
fn stored_v1_file_opens_and_migrates_to_v2() {
    let p = Project::from_json(V1_BUCK).unwrap();
    assert_eq!(p, expected_v2_from_v1_buck());
}

#[test]
fn migrated_v1_file_saves_as_current_version_and_round_trips() {
    let p = Project::from_json(V1_BUCK).unwrap();
    let s = p.to_json().unwrap();
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["format_version"], FORMAT_VERSION);
    assert_eq!(Project::from_json(&s).unwrap(), p);
}

#[test]
fn v1_with_wrong_type_fails_cleanly() {
    // A v1 file with a wrong-typed field is a schema error, not a panic.
    let s = V1_BUCK.replace("\"r_th_case_ambient\": 1.5", "\"r_th_case_ambient\": null");
    assert!(Project::from_json(&s).is_err());
}

const V2_SHARED: &str = include_str!("data/v2_buck_shared_heatsink.jouleon");

#[test]
fn stored_v2_file_opens_and_writes_back_identically() {
    use jouleon_core::thermal::{Foster, FosterElement};
    use jouleon_io::{HeatsinkMount, JunctionCase};

    let p = Project::from_json(V2_SHARED).unwrap();
    let expected = Project {
        name: "Buck 48→12 V, shared heat sink".into(),
        parts: vec![
            PartRef {
                id: "high_side".into(),
                library_id: "example-si-100v".into(),
                kind: PartKind::Mosfet,
            },
            PartRef {
                id: "low_side".into(),
                library_id: "example-si-100v".into(),
                kind: PartKind::Mosfet,
            },
        ],
        thermal: ThermalSetup::SharedHeatsink {
            t_ambient: 40.0,
            r_sink_ambient: 0.5,
            devices: vec![
                HeatsinkMount {
                    part: "high_side".into(),
                    r_case_sink: 0.2,
                    junction_case: Some(JunctionCase::Foster(Foster {
                        elements: vec![
                            FosterElement { r: 0.1, tau: 1e-3 },
                            FosterElement { r: 0.3, tau: 0.1 },
                        ],
                    })),
                },
                HeatsinkMount {
                    part: "low_side".into(),
                    r_case_sink: 0.2,
                    junction_case: None,
                },
            ],
        },
        ..expected_v2_from_v1_buck()
    };
    assert_eq!(p, expected);
    // v2 → v3 changes nothing but the version, v3 → v4 adds the default simulation section
    // at the end, v4 → v5 changes nothing without an inductor: the writer produces the stored
    // text with the version number replaced and that section appended (stable, canonical
    // output).
    let v5_text = V2_SHARED
        .replacen("\"format_version\": 2,", "\"format_version\": 15,", 1)
        .trim_end()
        .strip_suffix("\n}")
        .unwrap()
        .to_string()
        + ",\n  \"simulation\": {\n    \"mode\": \"analytic\"\n  }\n}";
    assert_eq!(p.to_json().unwrap(), v5_text);
}

#[test]
fn stored_v1_file_migrates_through_v2_to_the_current_version() {
    assert_eq!(FORMAT_VERSION, 15);
    let p = Project::from_json(V1_BUCK).unwrap();
    let s = p.to_json().unwrap();
    assert!(s.starts_with("{\n  \"format_version\": 15,"));
    assert_eq!(p.simulation, jouleon_io::Simulation::default());
    let f = jouleon_io::ProjectFile::from_json(V1_BUCK).unwrap();
    assert_eq!(f.simulation, jouleon_io::Simulation::default());
    assert_eq!(p, expected_v2_from_v1_buck());
}

#[test]
fn v3_study_types_are_rejected_in_a_v2_file() {
    // Version 2 knew only the buck study; a half bridge or B6 in a v2 file is a schema error.
    for study in [
        r#"{"type": "half_bridge", "operating_point": {"v_dc": 800.0, "v_out": 400.0,
            "i_l_avg": 20.0, "i_ripple": 8.0, "f_sw": 50000.0},
            "high_side": "high_side", "low_side": "low_side"}"#,
        r#"{"type": "b6"}"#,
    ] {
        let mut v: serde_json::Value = serde_json::from_str(V2_SHARED).unwrap();
        v["study"] = serde_json::from_str(study).unwrap();
        assert!(matches!(
            Project::from_json(&v.to_string()),
            Err(jouleon_io::IoError::Json(_))
        ));
    }
}
