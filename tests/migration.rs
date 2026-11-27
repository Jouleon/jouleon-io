//! Migration tests: stored files of older format versions must keep opening.
//!
//! The expected v2 projects are written out by hand from the documented migration rules in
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
            },
            high_side: "high_side".into(),
            low_side: "low_side".into(),
        },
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
    // The stored text is exactly what the writer produces (stable, canonical output).
    assert_eq!(p.to_json().unwrap(), V2_SHARED.trim_end());
}
