//! Format version 6: the buck ripple given as the inductance `l`, an optional Steinmetz fit
//! range on an inline core material, the v5 → v6 migration and the model warnings of
//! `evaluate`.
//!
//! Expected values are independent of the code under test: ΔI = (V_in − V_out)·D/(L·f_sw)
//! = 36·0.25/(15e-6·200e3) = 3 A (CCM volt-second balance) and B̂ = L·ΔI/(2·N·A_e)
//! = 15e-6·3/(2·10·5e-5) = 0.045 T (λ = L·i = N·A_e·B), below the stated b_peak_min = 0.05 T.
//!
//! DC bias (V1-CORE-01): the same flux linkage gives B_dc = L·I_out/(N·A_e)
//! = 15e-6·20/(10·5e-5) = 0.6 T and ΔB = L·ΔI/(N·A_e) = 15e-6·3/5e-4 = 0.09 T; |B_dc| = 0.6 T is
//! above ΔB/2 = 0.045 T (unipolar flux), so a `DcBiasNotModelled` warning follows the fit-range
//! warning. For the v5 file (L = 11.25 µH, ΔI = 4 A, I_out = 20 A, same core):
//! B_dc = 11.25e-6·20/5e-4 = 0.45 T, ΔB = 11.25e-6·4/5e-4 = 0.09 T.

mod common;

use jouleon_core::losses::{FitQuantity, LossWarning};
use jouleon_io::{evaluate, loss_warning_message, IoError, Project, Study, FORMAT_VERSION};
use serde_json::Value;

const V6_L_FIT: &str = include_str!("data/v6_buck_inductance_fit_range.jouleon");
const V5_TABLE: &str = include_str!("data/v5_buck_inductor_table.jouleon");

#[test]
fn stored_v6_file_round_trips() {
    assert_eq!(FORMAT_VERSION, 12);
    let p = Project::from_json(V6_L_FIT).unwrap();
    let Study::Buck {
        operating_point: op,
        ..
    } = &p.study
    else {
        unreachable!()
    };
    assert_eq!((op.i_ripple, op.l), (None, Some(15e-6)));
    let s = p.to_json().unwrap();
    let q = Project::from_json(&s).unwrap();
    assert_eq!(q, p);
    assert_eq!(q.to_json().unwrap(), s);
    let v: Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["study"]["operating_point"].get("i_ripple"), None);
    assert_eq!(
        v["study"]["inductor"]["core"]["fit_range"]["b_peak_min"],
        0.05
    );
}

#[test]
fn ripple_from_inductance_and_fit_range_warning() {
    let p = Project::from_json(V6_L_FIT).unwrap();
    let Study::Buck {
        operating_point: op,
        ..
    } = &p.study
    else {
        unreachable!()
    };
    let core_op = op.operating_point().unwrap();
    assert!((core_op.i_ripple - 3.0).abs() <= 1e-12 * 3.0);
    let r = evaluate(&p).unwrap();
    let l = r.inductor.as_ref().unwrap();
    assert_eq!(l.warnings, r.warnings);
    let [LossWarning::OutsideSteinmetzFitRange {
        quantity,
        value,
        min,
        max,
    }, LossWarning::DcBiasNotModelled { b_dc, delta_b }] = r.warnings[..]
    else {
        panic!(
            "expected a fit-range and a DC-bias warning, got {:?}",
            r.warnings
        )
    };
    // B_dc = 0.6 T, ΔB = 0.09 T (module comment); rel 1e-12: floating point only.
    assert!((b_dc - 0.6).abs() <= 1e-12 * 0.6, "{b_dc}");
    assert!((delta_b - 0.09).abs() <= 1e-12 * 0.09, "{delta_b}");
    let dc_text = loss_warning_message(&r.warnings[1]);
    assert!(dc_text.contains("DC bias"), "{dc_text}");
    assert_eq!(quantity, FitQuantity::FluxDensityPeak);
    assert!((value - 0.045).abs() <= 1e-12 * 0.045, "{value}");
    assert_eq!((min, max), (Some(0.05), Some(0.3)));
    let text = loss_warning_message(&r.warnings[0]);
    assert!(text.contains("fit range") && text.contains("T"), "{text}");
    // The total is the core's sum of the parts.
    let devices: f64 = r
        .devices
        .iter()
        .map(|d| d.conduction + d.switching + d.reverse_recovery)
        .sum();
    let want = devices + l.p_core + l.p_winding;
    assert!((r.total_loss - want).abs() <= 1e-12 * want);
    // The warnings are written into a serialised result.
    let v = serde_json::to_value(&r).unwrap();
    assert!(
        v["warnings"][0]["OutsideSteinmetzFitRange"].is_object(),
        "{v}"
    );
}

#[test]
fn inconsistent_ripple_and_inductance_fail_on_evaluate() {
    let mut p = Project::from_json(V6_L_FIT).unwrap();
    if let Study::Buck {
        operating_point, ..
    } = &mut p.study
    {
        operating_point.i_ripple = Some(4.0);
    }
    let s = p.to_json().unwrap();
    let p = Project::from_json(&s).unwrap();
    assert!(matches!(evaluate(&p), Err(IoError::Calculation(_))));
    // Consistent within the core tolerance: accepted.
    let mut q = p.clone();
    if let Study::Buck {
        operating_point, ..
    } = &mut q.study
    {
        operating_point.i_ripple = Some(3.0);
    }
    assert!(evaluate(&q).is_ok());
}

#[test]
fn analytic_buck_beyond_ccm_warns() {
    let mut p = common::buck();
    if let Study::Buck {
        operating_point, ..
    } = &mut p.study
    {
        // ΔI/2 = 25 A > I_out = 20 A.
        operating_point.i_ripple = Some(50.0);
    }
    let r = evaluate(&p).unwrap();
    assert!(
        matches!(
            r.warnings[..],
            [LossWarning::BuckDiscontinuousConduction { i_out, half_ripple }]
                if i_out == 20.0 && half_ripple == 25.0
        ),
        "{:?}",
        r.warnings
    );
    assert!(loss_warning_message(&r.warnings[0]).contains("CCM"));
}

#[test]
fn v5_files_migrate_and_v5_without_ripple_is_rejected() {
    let p = Project::from_json(V5_TABLE).unwrap();
    let r = evaluate(&p).unwrap();
    // Only fit-range warnings, plus exactly one DC-bias warning with B_dc = 0.45 T and
    // ΔB = 0.09 T (module comment), and (since v2.7.0) exactly one saturation warning: the peak
    // B_dc + ΔB/2 = 0.495 T lies above B_sat of example-ferrite at the winding temperature
    // (library table 0.49 T at 25 °C, 0.39 T at 100 °C, linear in between).
    let t_w = r.inductor.as_ref().unwrap().t_winding;
    assert!((25.0..=100.0).contains(&t_w), "{t_w}");
    let b_sat_expected = 0.49 - 0.10 * (t_w - 25.0) / 75.0;
    let (mut dc_bias, mut saturated) = (0, 0);
    for w in &r.warnings {
        match *w {
            LossWarning::OutsideSteinmetzFitRange { .. } => {}
            LossWarning::DcBiasNotModelled { b_dc, delta_b } => {
                dc_bias += 1;
                assert!((b_dc - 0.45).abs() <= 1e-12 * 0.45, "{b_dc}");
                assert!((delta_b - 0.09).abs() <= 1e-12 * 0.09, "{delta_b}");
            }
            LossWarning::FluxDensityAboveSaturation { b_max, b_sat } => {
                saturated += 1;
                assert!((b_max - 0.495).abs() <= 1e-12 * 0.495, "{b_max}");
                assert!((b_sat - b_sat_expected).abs() <= 1e-12, "{b_sat}");
            }
            other => panic!("unexpected warning {other:?}"),
        }
    }
    assert_eq!(dc_bias, 1, "{:?}", r.warnings);
    assert_eq!(saturated, 1, "{:?}", r.warnings);
    // A v5 buck point had a mandatory ripple and no inductance.
    let mut v: Value = serde_json::from_str(V6_L_FIT).unwrap();
    v["format_version"] = 5.into();
    let e = Project::from_json(&v.to_string()).unwrap_err();
    assert!(e.to_string().contains("version 5"), "{e}");
}
