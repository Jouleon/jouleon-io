//! Format version 3: stored example files, lossless round trip and evaluation errors. The
//! cross-check of `evaluate` against the `jouleon-ai` tools and the reference cases is in
//! `crates/jouleon-ai/tests/project_evaluate_vs_tools.rs` (jouleon-io has no dev-dependency on
//! jouleon-ai, so each crate builds and publishes on its own; multi-repo split, #319).

mod common;

use common::{b6, buck, half_bridge, V3_B6, V3_BUCK, V3_HALF_BRIDGE};
use jouleon_io::{evaluate, IoError, PartKind, Project, Study, ThermalSetup};
use serde_json::Value;

#[test]
fn stored_v3_files_open_and_write_back_identically() {
    for (text, expected) in [
        (V3_BUCK, buck()),
        (V3_HALF_BRIDGE, half_bridge()),
        (V3_B6, b6()),
    ] {
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["format_version"], 3);
        let p = Project::from_json(text).unwrap();
        assert_eq!(p, expected);
        // v3 → v5: the version number changes and the default simulation section is
        // appended (v4); v4 → v5 changes nothing without an inductor. Everything else is
        // written back byte for byte.
        assert_eq!(p.to_json().unwrap(), common::as_current_text(text, 3));
        assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
    }
}

fn close(a: f64, b: f64, rel: f64) -> bool {
    (a - b).abs() <= rel * b.abs().max(1e-300)
}

fn invalid(p: &Project) -> String {
    match evaluate(p) {
        Err(IoError::Invalid(m)) => m,
        other => panic!("expected IoError::Invalid, got {other:?}"),
    }
}

#[test]
fn unknown_library_part_is_an_error() {
    let mut p = buck();
    p.parts[1].library_id = "example-does-not-exist".into();
    assert!(invalid(&p).contains("unknown library part"));
    let mut p = b6();
    p.parts[7].library_id = "example-does-not-exist".into();
    assert!(invalid(&p).contains("unknown library part"));
}

#[test]
fn kind_mismatch_is_an_error() {
    // Placement kind does not fit the study role.
    let mut p = half_bridge();
    p.parts[0].kind = PartKind::Igbt;
    assert!(invalid(&p).contains("kind"));
    let mut p = b6();
    p.parts[0].kind = PartKind::Diode;
    assert!(invalid(&p).contains("kind"));
    // Placement kind fits the role but not the library record.
    let mut p = buck();
    p.parts[0].library_id = "example-igbt-1200v".into();
    assert!(invalid(&p).contains("is an IGBT"));
    let mut p = b6();
    p.parts[6].library_id = "example-si-100v".into();
    assert!(invalid(&p).contains("is a MOSFET"));
}

#[test]
fn missing_thermal_entry_is_an_error() {
    let mut p = buck();
    if let ThermalSetup::PerDevice { devices, .. } = &mut p.thermal {
        devices.pop();
    }
    assert!(invalid(&p).contains("no thermal entry"));
    // B6: one of the 12 devices is not on the heat sink (an unrelated one is instead).
    let mut p = b6();
    p.parts.push(jouleon_io::PartRef {
        id: "other".into(),
        library_id: "example-igbt-1200v".into(),
        kind: PartKind::Igbt,
    });
    if let ThermalSetup::SharedHeatsink { devices, .. } = &mut p.thermal {
        devices[3].part = "other".into();
    }
    assert!(invalid(&p).contains("no thermal entry"));
}

#[test]
fn other_evaluation_errors() {
    // Same placement as both switches.
    let mut p = buck();
    if let Study::Buck { low_side, .. } = &mut p.study {
        *low_side = "high_side".into();
    }
    assert!(invalid(&p).contains("both use"));
    // B6 with mixed library parts.
    let mut p = b6();
    p.parts[2].library_id = "example-igbt-1200v-100a".into();
    assert!(invalid(&p).contains("identical devices"));
    // Combinations the core does not offer. A buck on a shared heat sink with exactly its two
    // switches is supported since P2-CORE-10 (see `buck_on_shared_heatsink_evaluates`); a
    // third device on that heat sink is not.
    let mut p = buck();
    let mut extra = p.parts[0].clone();
    extra.id = "extra".into();
    p.parts.push(extra);
    let mount = |part: &str| jouleon_io::HeatsinkMount {
        part: part.into(),
        r_case_sink: 0.2,
        junction_case: None,
    };
    p.thermal = ThermalSetup::SharedHeatsink {
        t_ambient: 40.0,
        r_sink_ambient: 0.5,
        devices: vec![mount("high_side"), mount("low_side"), mount("extra")],
    };
    assert!(matches!(evaluate(&p), Err(IoError::Unsupported(_))));
    let mut p = b6();
    let ids: Vec<String> = p.parts.iter().map(|q| q.id.clone()).collect();
    p.thermal = ThermalSetup::PerDevice {
        t_ambient: 40.0,
        devices: ids
            .into_iter()
            .map(|part| jouleon_io::DeviceToAmbient {
                part,
                r_case_ambient: 1.0,
                junction_case: None,
            })
            .collect(),
    };
    assert!(matches!(evaluate(&p), Err(IoError::Unsupported(_))));
    let mut p = b6();
    if let ThermalSetup::SharedHeatsink { devices, .. } = &mut p.thermal {
        devices.pop();
    }
    assert!(matches!(evaluate(&p), Err(IoError::Unsupported(_))));
    // Physically invalid values are the core's to reject.
    let mut p = buck();
    if let Study::Buck {
        operating_point, ..
    } = &mut p.study
    {
        operating_point.v_out = 60.0;
    }
    assert!(matches!(evaluate(&p), Err(IoError::Calculation(_))));
    // Structural errors are found first.
    let mut p = b6();
    if let Study::B6 { diodes, .. } = &mut p.study {
        diodes[0] = "igbt_a_upper".into();
    }
    assert!(invalid(&p).contains("used twice"));
}

const V2_SHARED: &str = include_str!("data/v2_buck_shared_heatsink.jouleon");

/// The stored v2 example (buck 48→12 V, 20 A, both `example-si-100v` on one heat sink) now
/// evaluates. Checked against the network closed form T_s = T_a + R_sa·ΣP,
/// T_j = T_s + (R_jc + R_cs)·P with the file's resistances (R_sa = 0.5, R_cs = 0.2 K/W; HS
/// R_jc = 0.1 + 0.3 = 0.4 K/W from the file's override, LS R_jc = 0.15 + 0.35 = 0.5 K/W of the
/// library part), tolerance 1e-5 K (fixed-point residual 1e-6 K), and η = 240/(240 + ΣP).
#[test]
fn buck_on_shared_heatsink_evaluates() {
    let p = Project::from_json(V2_SHARED).unwrap();
    let r = evaluate(&p).unwrap();
    assert_eq!(r.devices.len(), 2);
    let (hs, ls) = (&r.devices[0], &r.devices[1]);
    let p_hs = hs.conduction + hs.switching;
    let p_ls = ls.conduction + ls.switching;
    assert!(close(r.total_loss, p_hs + p_ls, 1e-12));
    let t_s = r.t_sink.unwrap();
    assert!((t_s - (40.0 + 0.5 * r.total_loss)).abs() < 1e-5);
    assert!((hs.t_j - (t_s + 0.6 * p_hs)).abs() < 1e-5);
    assert!((ls.t_j - (t_s + 0.7 * p_ls)).abs() < 1e-5);
    // High-side switching loss is temperature independent: 7.5264 W (topology/buck-48v-12v-20a-si).
    assert!(close(hs.switching, 7.5264, 1e-9));
    assert!(close(
        r.efficiency.unwrap(),
        240.0 / (240.0 + r.total_loss),
        1e-12
    ));

    // Same thermal setup for a half bridge in boost mode (I = −20 A): η by the reverse rule.
    let mut q = half_bridge();
    q.parts = p.parts.clone();
    q.thermal = p.thermal.clone();
    if let Study::HalfBridge {
        operating_point: op,
        ..
    } = &mut q.study
    {
        (op.v_dc, op.v_out, op.i_l_avg, op.i_ripple, op.f_sw) = (48.0, 12.0, -20.0, 4.0, 200e3);
    }
    let r = evaluate(&q).unwrap();
    let t_s = r.t_sink.unwrap();
    assert!((t_s - (40.0 + 0.5 * r.total_loss)).abs() < 1e-5);
    let (hs, ls) = (&r.devices[0], &r.devices[1]);
    assert!((hs.t_j - (t_s + 0.6 * (hs.conduction + hs.switching))).abs() < 1e-5);
    assert!((ls.t_j - (t_s + 0.7 * (ls.conduction + ls.switching))).abs() < 1e-5);
    // Mirror of the buck case: the low side switches hard, 7.5264 W.
    assert!(close(ls.switching, 7.5264, 1e-9));
    assert!(close(
        r.efficiency.unwrap(),
        (240.0 - r.total_loss) / 240.0,
        1e-12
    ));
}
