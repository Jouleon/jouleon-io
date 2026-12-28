//! Verification of the v2.7.0 limit warnings (#215, #275) through `jouleon_io::evaluate`.
//!
//! Saturation (#275): the buck of `examples/projects/buck-inductor.jouleon` (L = 11.25 µH,
//! N = 10, library material `example-ferrite`) with a core of A_e = 50 mm², smaller than in the
//! example so that it can saturate, and R_th = 0, so that the winding (= core) temperature
//! equals the ambient temperature exactly. The peak flux density of the CCM triangle is the
//! closed form of a linear inductor (flux linkage λ = L·i = N·A_e·B):
//!
//!   B_peak = L·(I_out + ΔI/2)/(N·A_e) = 0.0225 T/A · (I_out + 2 A)   (ΔI = 4 A)
//!
//! and B_sat(T) is the material's table (0.49 T at 25 °C, 0.39 T at 100 °C, library data).
//! Points just below and just above B_sat must give no warning / one
//! `FluxDensityAboveSaturation` with exactly these values.
//!
//! T_j,max (#215): the example MOSFET `example-si-100v` has T_j,max = 175 °C (library data);
//! the warning must appear exactly for devices whose solved T_j exceeds it.

use jouleon_core::losses::LossWarning;
use jouleon_io::{evaluate, Project};
use serde_json::{json, Value};

const EXAMPLE: &str = include_str!("shared/examples/projects/buck-inductor.jouleon");

fn project(i_out: f64, t_ambient: f64) -> Project {
    let mut v: Value = serde_json::from_str(EXAMPLE).unwrap();
    v["study"]["operating_point"]["i_out"] = json!(i_out);
    v["study"]["inductor"]["a_e"] = json!(50e-6);
    v["study"]["inductor"]["thermal"]["r_th"] = json!(0.0);
    v["thermal"]["t_ambient"] = json!(t_ambient);
    // Keep the semiconductors cool and far from T_j,max: only the inductor is tested here.
    for d in v["thermal"]["devices"].as_array_mut().unwrap() {
        d["r_case_ambient"] = json!(0.1);
    }
    v["study"].as_object_mut().unwrap().remove("schematic");
    Project::from_json(&v.to_string()).unwrap()
}

fn saturation(r: &jouleon_io::ProjectResult) -> Vec<(f64, f64)> {
    r.warnings
        .iter()
        .filter_map(|w| match *w {
            LossWarning::FluxDensityAboveSaturation { b_max, b_sat } => Some((b_max, b_sat)),
            _ => None,
        })
        .collect()
}

fn close(a: f64, b: f64) -> bool {
    ((a - b) / b).abs() < 1e-12
}

#[test]
fn inductor_saturation_against_the_library_b_sat_table() {
    // 25 °C, B_sat = 0.49 T. I_out = 19 A: B_peak = 0.0225·21 = 0.4725 T < 0.49 T.
    let r = evaluate(&project(19.0, 25.0)).unwrap();
    assert_eq!(r.inductor.as_ref().unwrap().t_winding, 25.0);
    assert!(saturation(&r).is_empty(), "{:?}", r.warnings);
    // I_out = 20.5 A: B_peak = 0.0225·22.5 = 0.50625 T > 0.49 T.
    let r = evaluate(&project(20.5, 25.0)).unwrap();
    let s = saturation(&r);
    assert_eq!(s.len(), 1, "{:?}", r.warnings);
    assert!(close(s[0].0, 0.50625), "{s:?}");
    assert!(close(s[0].1, 0.49), "{s:?}");
    // The warning is also on the inductor result.
    assert!(r
        .inductor
        .unwrap()
        .warnings
        .iter()
        .any(|w| matches!(w, LossWarning::FluxDensityAboveSaturation { .. })));

    // 100 °C, B_sat = 0.39 T. I_out = 15 A: 0.3825 T (no); 16 A: 0.405 T (yes).
    assert!(saturation(&evaluate(&project(15.0, 100.0)).unwrap()).is_empty());
    let s = saturation(&evaluate(&project(16.0, 100.0)).unwrap());
    assert_eq!(s.len(), 1);
    assert!(close(s[0].0, 0.405) && close(s[0].1, 0.39), "{s:?}");

    // 62.5 °C, halfway in the table: B_sat = (0.49 + 0.39)/2 = 0.44 T.
    // I_out = 17.5 A: 0.43875 T (no); 17.6 A: 0.441 T (yes).
    assert!(saturation(&evaluate(&project(17.5, 62.5)).unwrap()).is_empty());
    let s = saturation(&evaluate(&project(17.6, 62.5)).unwrap());
    assert_eq!(s.len(), 1);
    assert!(close(s[0].0, 0.441) && close(s[0].1, 0.44), "{s:?}");
}

#[test]
fn inline_steinmetz_core_has_no_saturation_check() {
    let mut v: Value = serde_json::from_str(EXAMPLE).unwrap();
    v["study"]["inductor"]["core"] =
        json!({ "type": "steinmetz", "k": 1.5, "alpha": 1.4, "beta": 2.5 });
    v["study"]["operating_point"]["i_out"] = json!(40.0);
    v["study"].as_object_mut().unwrap().remove("schematic");
    let r = evaluate(&Project::from_json(&v.to_string()).unwrap()).unwrap();
    assert!(saturation(&r).is_empty(), "{:?}", r.warnings);
}

fn junction(r: &jouleon_io::ProjectResult) -> Vec<(f64, f64)> {
    r.warnings
        .iter()
        .filter_map(|w| match *w {
            LossWarning::JunctionTemperatureAboveMaximum { t_j, t_j_max } => Some((t_j, t_j_max)),
            _ => None,
        })
        .collect()
}

#[test]
fn junction_temperature_above_the_part_rating_warns() {
    // Normal point: both devices far below 175 °C, the limit is reported, no warning.
    let p = project(10.0, 25.0);
    let r = evaluate(&p).unwrap();
    for d in &r.devices {
        assert_eq!(d.t_j_max, Some(175.0), "{d:?}");
        assert!(d.t_j < 175.0 && !d.above_t_j_max());
    }
    assert!(junction(&r).is_empty());

    // Poor cooling: R_case-ambient = 40 K/W at 40 °C ambient and 20 A drives the high side
    // above 175 °C (its T_j is the solver's; the limit is the library's 175 °C).
    let mut v: Value = serde_json::from_str(EXAMPLE).unwrap();
    for d in v["thermal"]["devices"].as_array_mut().unwrap() {
        d["r_case_ambient"] = json!(40.0);
    }
    v["study"].as_object_mut().unwrap().remove("schematic");
    let r = evaluate(&Project::from_json(&v.to_string()).unwrap()).unwrap();
    let hot: Vec<_> = r.devices.iter().filter(|d| d.t_j > 175.0).collect();
    assert!(!hot.is_empty(), "{:?}", r.devices);
    let w = junction(&r);
    assert_eq!(w.len(), hot.len());
    for (d, (t_j, t_j_max)) in hot.iter().zip(&w) {
        assert_eq!(*t_j, d.t_j);
        assert_eq!(*t_j_max, 175.0);
        assert!(d.above_t_j_max());
    }
    let text = jouleon_io::loss_warning_message(&r.warnings[r.warnings.len() - 1]);
    assert!(text.starts_with("junction temperature "), "{text}");
    assert!(text.contains("T_j,max = 175 °C"), "{text}");
}

#[test]
fn embedded_component_carries_its_own_t_j_max() {
    // A project component without T_j,max: no limit, no warning.
    let lib = jouleon_library::Library {
        parts: vec![jouleon_library::Switch {
            id: "my-fet".into(),
            t_j_max: None,
            ..jouleon_library::find("example-si-100v").unwrap()
        }],
        igbts: vec![],
    };
    assert_eq!(jouleon_io::part_t_j_max(&lib, "my-fet"), None);
    assert_eq!(
        jouleon_io::part_t_j_max(&lib, "example-gan-650v"),
        Some(150.0)
    );
    let (limits, w) =
        jouleon_io::junction_limits(&lib, [("my-fet", 900.0), ("example-gan-650v", 151.0)])
            .unwrap();
    assert_eq!(limits, vec![None, Some(150.0)]);
    assert_eq!(
        w,
        vec![LossWarning::JunctionTemperatureAboveMaximum {
            t_j: 151.0,
            t_j_max: 150.0
        }]
    );
}
