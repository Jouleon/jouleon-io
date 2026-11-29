//! Format version 3: stored example files, lossless round trip, and `evaluate` cross-checked
//! against the `jouleon-ai` tools and the expected values of the verified reference cases in
//! `tests/reference/topology/**` (independent closed-form values, not produced by this code).

mod common;

use common::{b6, buck, half_bridge, V3_B6, V3_BUCK, V3_HALF_BRIDGE};
use jouleon_io::{evaluate, IoError, PartKind, Project, ProjectResult, Study, ThermalSetup};
use serde_json::{json, Value};

const CASE_BUCK: &str =
    include_str!("../../../tests/reference/topology/buck-48v-12v-20a-si/case.json");
const CASE_HALF_BRIDGE: &str =
    include_str!("../../../tests/reference/topology/half-bridge-dcdc-d05/case.json");
const CASE_B6: &str =
    include_str!("../../../tests/reference/topology/b6-shared-heatsink/case.json");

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

fn case(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// Checks `actual` against every expected entry of a reference case, with the case's own
/// tolerances (independent check of `evaluate`).
fn check_case_expected(case: &Value, actual: &Value) {
    for e in case["expected"].as_array().unwrap() {
        let path = e["path"].as_str().unwrap();
        let (want, got) = (e["value"].as_f64().unwrap(), actual.pointer(path));
        let got = got
            .and_then(Value::as_f64)
            .unwrap_or_else(|| panic!("{path}"));
        let ok = match (e.get("rel_tol"), e.get("abs_tol")) {
            (Some(r), _) => close(got, want, r.as_f64().unwrap()),
            (None, Some(a)) => (got - want).abs() <= a.as_f64().unwrap(),
            _ => panic!("{path}: no tolerance"),
        };
        assert!(ok, "{}: {path} = {got}, expected {want}", case["id"]);
    }
}

/// Every number of `a` equals the one of `b` at the same path to 1e-12 relative.
fn assert_close_1e12(a: &Value, b: &Value, path: &str) {
    let (x, y) = (a.pointer(path).unwrap(), b.pointer(path).unwrap());
    let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
    assert!(
        x == y || close(x, y, 1e-12),
        "{path}: evaluate {x} vs tool {y}"
    );
}

/// Efficiency by hand from the signed port power `p_out` in W and the independent total loss
/// `p_loss` in W of a reference case: P_in = P_delivered + P_loss, η = P_delivered / P_in
/// (forward p_out/(p_out + p_loss), reverse (|p_out| − p_loss)/|p_out|).
fn eta_by_hand(p_out: f64, p_loss: f64) -> f64 {
    if p_out >= 0.0 {
        p_out / (p_out + p_loss)
    } else {
        (-p_out - p_loss) / -p_out
    }
}

/// The reference case's `/total_w` expected value in W.
fn case_total(c: &Value) -> f64 {
    c["expected"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["path"] == "/total_w")
        .unwrap()["value"]
        .as_f64()
        .unwrap()
}

/// The `evaluate` result in the shape of the two-switch tool outputs.
fn two_switch_view(r: &ProjectResult) -> Value {
    let side = |k: usize| {
        let d = &r.devices[k];
        assert_eq!(d.reverse_recovery, 0.0);
        json!({ "conduction_w": d.conduction, "switching_w": d.switching, "t_j_c": d.t_j })
    };
    assert_eq!(r.devices.len(), 2);
    assert_eq!(r.t_sink, None);
    json!({ "high_side": side(0), "low_side": side(1), "total_w": r.total_loss })
}

fn check_two_switch(project: Project, case_text: &str, tool: &str) {
    let c = case(case_text);
    assert_eq!(c["tool"], tool);
    let r = evaluate(&project).unwrap();
    assert_eq!(r.devices[0].part, "high_side");
    assert_eq!(r.devices[1].part, "low_side");
    let got = two_switch_view(&r);
    // η from the case's own inputs and total (P_out = V_out · I, I = i_out or the signed
    // i_l_avg); rel 1e-6 is the tolerance of the case's total_w.
    let i = &c["input"];
    let current = i.get("i_out").or_else(|| i.get("i_l_avg")).unwrap();
    let p_out = i["v_out"].as_f64().unwrap() * current.as_f64().unwrap();
    assert!(close(
        r.efficiency.unwrap(),
        eta_by_hand(p_out, case_total(&c)),
        1e-6
    ));
    let tool_out = jouleon_ai::tools::call(tool, &c["input"]).unwrap();
    for path in [
        "/high_side/conduction_w",
        "/high_side/switching_w",
        "/high_side/t_j_c",
        "/low_side/conduction_w",
        "/low_side/switching_w",
        "/low_side/t_j_c",
        "/total_w",
    ] {
        assert_close_1e12(&got, &tool_out, path);
    }
    // Independent values of the reference case (only the paths `evaluate` reports).
    let mut c2 = c.clone();
    c2["expected"]
        .as_array_mut()
        .unwrap()
        .retain(|e| got.pointer(e["path"].as_str().unwrap()).is_some());
    assert!(c2["expected"].as_array().unwrap().len() >= 6);
    check_case_expected(&c2, &got);
}

#[test]
fn buck_project_matches_tool_and_reference_case() {
    // The project uses the case's inputs.
    let c = case(CASE_BUCK);
    let Study::Buck {
        operating_point: op,
        ..
    } = &buck().study
    else {
        unreachable!()
    };
    let i = &c["input"];
    assert_eq!(
        (op.v_in, op.v_out, op.i_out, op.i_ripple, op.f_sw),
        (
            i["v_in"].as_f64().unwrap(),
            i["v_out"].as_f64().unwrap(),
            i["i_out"].as_f64().unwrap(),
            i["i_ripple"].as_f64().unwrap(),
            i["f_sw"].as_f64().unwrap()
        )
    );
    check_two_switch(buck(), CASE_BUCK, "buck_losses");
}

#[test]
fn half_bridge_project_matches_tool_and_reference_case() {
    let c = case(CASE_HALF_BRIDGE);
    let Study::HalfBridge {
        operating_point: op,
        ..
    } = &half_bridge().study
    else {
        unreachable!()
    };
    let i = &c["input"];
    assert_eq!(
        (op.v_dc, op.v_out, op.i_l_avg, op.i_ripple, op.f_sw),
        (
            i["v_dc"].as_f64().unwrap(),
            i["v_out"].as_f64().unwrap(),
            i["i_l_avg"].as_f64().unwrap(),
            i["i_ripple"].as_f64().unwrap(),
            i["f_sw"].as_f64().unwrap()
        )
    );
    check_two_switch(half_bridge(), CASE_HALF_BRIDGE, "half_bridge_losses");
}

#[test]
fn b6_project_matches_tool_and_reference_case() {
    let c = case(CASE_B6);
    assert_eq!(c["tool"], "b6_thermal");
    let r = evaluate(&b6()).unwrap();
    assert_eq!(r.devices.len(), 12);
    // P_out = 3/2 · (m·V_dc/2) · Î · cos φ from the case inputs (600 V, 0.9, 100 A, 0.85:
    // 34 425 W), η against the case's independent total loss.
    let i = &c["input"];
    let f = |k: &str| i[k].as_f64().unwrap();
    let p_out = 1.5 * (f("m") * f("v_dc") / 2.0) * f("i_peak") * f("cos_phi");
    assert!(close(p_out, 34425.0, 1e-12));
    assert!(close(
        r.efficiency.unwrap(),
        eta_by_hand(p_out, case_total(&c)),
        1e-9
    ));
    // Same view as the tool output: IGBTs `switching_w` and `reverse_recovery_w` = 0; diodes
    // `reverse_recovery_w`, repeated as the deprecated alias `switching_w` (P4-AI-01).
    let devices: Vec<Value> = r
        .devices
        .iter()
        .enumerate()
        .map(|(k, d)| {
            if k < 6 {
                assert_eq!(d.reverse_recovery, 0.0);
            } else {
                assert_eq!(d.switching, 0.0);
            }
            json!({
                "conduction_w": d.conduction,
                "switching_w": d.switching + d.reverse_recovery,
                "reverse_recovery_w": d.reverse_recovery,
                "t_j_c": d.t_j,
            })
        })
        .collect();
    let max = |s: &[jouleon_io::DeviceResult]| s.iter().map(|d| d.t_j).fold(f64::MIN, f64::max);
    let got = json!({
        "devices": devices,
        "total_w": r.total_loss,
        "t_sink_c": r.t_sink.unwrap(),
        "t_j_max_igbt_c": max(&r.devices[..6]),
        "t_j_max_diode_c": max(&r.devices[6..]),
    });

    // The tool with the same library part (instead of the case's inline copy of its values).
    let mut args = c["input"].clone();
    args.as_object_mut().unwrap().remove("device");
    args["device_id"] = "example-igbt-1200v".into();
    let tool_out = jouleon_ai::tools::call("b6_thermal", &args).unwrap();
    let mut paths = vec![
        "/total_w".to_string(),
        "/t_sink_c".into(),
        "/t_j_max_igbt_c".into(),
        "/t_j_max_diode_c".into(),
    ];
    for k in 0..12 {
        for f in ["conduction_w", "switching_w", "reverse_recovery_w", "t_j_c"] {
            paths.push(format!("/devices/{k}/{f}"));
        }
    }
    for p in &paths {
        assert_close_1e12(&got, &tool_out, p);
    }
    // Independent closed-form values (t_case is not part of `ProjectResult`).
    let mut c2 = c.clone();
    c2["expected"]
        .as_array_mut()
        .unwrap()
        .retain(|e| !e["path"].as_str().unwrap().ends_with("t_case_c"));
    assert!(c2["expected"].as_array().unwrap().len() >= 10);
    check_case_expected(&c2, &got);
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
