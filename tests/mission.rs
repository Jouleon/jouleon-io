//! Simulation mode 4 of a project (V20-IO-02): `evaluate_mission` on the project's thermal
//! setup with the mode-1 loss functions.
//!
//! Independent expected values:
//! - Steady state: the reference case `topology/buck-48v-12v-20a-si` (closed form, its
//!   `case.json`): T_j,HS = 60.0656 °C, T_j,LS = 43.3976 °C. A constant profile must end there
//!   within 0.1 K after more than 10 thermal time constants (acceptance 2 of issue #197).
//! - Step response with constant losses (R_DS(on) temperature coefficient 0 in an embedded
//!   example part): one Foster element R = 1 K/W, τ = 0.1 s, no case resistance gives
//!   T_j(t) = T_a + R·P·(1 − e^(−t/τ)) (first-order RC, exact). P by hand from the buck
//!   formulas of the reference case's README: I_rms² = I² + ΔI²/12 = 400 + 16/12 = 401.333 A²,
//!   P_HS = D·I_rms²·R_DS(on) + f·(E_on·I_v + E_off·I_p)/I_ref·V_in/V_ref
//!   = 0.25·401.333·0.004 + 2e5·(60e-6·18 + 40e-6·22)/50·48/50 = 0.401333 + 7.5264 W,
//!   P_LS = 0.75·401.333·0.004 = 1.204 W (soft switched).

use jouleon_core::mission::{Ambient, LifetimeModel};
use jouleon_io::{
    evaluate_document, evaluate_mission, IoError, ProfileInterpolation, ProjectDocument,
    ProjectLoadProfile, ProjectParameter, INDUCTOR_DEVICE,
};
use serde_json::{json, Value};

const V8: &str = include_str!("golden/v8.jouleon");
const V2_SHARED: &str = include_str!("data/v2_buck_shared_heatsink.jouleon");
const V3_B6: &str = include_str!("data/v3_b6_shared_heatsink.jouleon");
const BUCK_INDUCTOR: &str = include_str!("shared/examples/projects/buck-inductor.jouleon");
const DRIVE_CYCLE: &str = include_str!("shared/examples/projects/buck-drive-cycle.jouleon");

/// Reference case `topology/buck-48v-12v-20a-si` junction temperatures in °C.
const T_J_HS: f64 = 60.06561080656477;
const T_J_LS: f64 = 43.39763823766766;

fn constant_profile(i_out: f64, duration: f64, h_max: f64) -> ProjectLoadProfile {
    ProjectLoadProfile {
        channels: vec![ProjectParameter::LoadCurrent],
        circuit_channels: Vec::new(),
        time: vec![0.0, duration],
        values: vec![vec![i_out], vec![i_out]],
        interpolation: ProfileInterpolation::Step,
        repeat: 1,
        h_max: Some(h_max),
        c_sink: None,
        record_every: Some(10),
        rainflow_hysteresis: None,
        lifetime: None,
    }
}

fn last(series: &[f64]) -> f64 {
    *series.last().unwrap()
}

#[test]
fn constant_profile_ends_at_the_mode_1_steady_state() {
    // Per-device 2 K/W, Z_th,jc of example-si-100v (τ ≤ 5 ms; with the massless case node the
    // slowest network mode is well below 0.1 s): 1 s is more than 10 τ.
    let mut doc = ProjectDocument::from_json(V8).unwrap();
    doc.project.load_profile = Some(constant_profile(20.0, 1.0, 1e-3));
    let m = evaluate_mission(&doc).unwrap();
    assert_eq!(m.devices, ["high_side", "low_side"]);
    let r = &m.result;
    for (k, want) in [(0, T_J_HS), (1, T_J_LS)] {
        let got = last(&r.t_j[k]);
        assert!((got - want).abs() < 0.1, "device {k}: {got} vs {want}");
    }
    // Same as the mode-1 evaluation of the project (tighter: both are the same fixed point).
    let steady = evaluate_document(&doc).unwrap();
    for k in 0..2 {
        assert!((last(&r.t_j[k]) - steady.devices[k].t_j).abs() < 1e-3);
    }
    // Starts at ambient, rises monotonically for a step profile.
    assert_eq!(r.t_j[0][0], 40.0);
}

#[test]
fn shared_heatsink_with_capacity_ends_at_steady_state() {
    // r_sink_ambient = 0.5 K/W, c_sink = 20 J/K: τ_sink ≈ 0.5·20 = 10 s; 200 s > 10 τ.
    let mut doc = ProjectDocument::from_json(V2_SHARED).unwrap();
    let mut profile = constant_profile(20.0, 200.0, 0.5);
    profile.c_sink = Some(20.0);
    doc.project.load_profile = Some(profile);
    let m = evaluate_mission(&doc).unwrap();
    let steady = evaluate_document(&doc).unwrap();
    for k in 0..2 {
        let got = last(&m.result.t_j[k]);
        assert!(
            (got - steady.devices[k].t_j).abs() < 0.1,
            "{got} vs {}",
            steady.devices[k].t_j
        );
    }
    // After one sink time constant the sink is clearly not settled yet (capacity is used).
    let i = m.result.time.iter().position(|&t| t >= 10.0).unwrap();
    assert!(m.result.t_j[0][i] < steady.devices[0].t_j - 1.0);
}

#[test]
fn b6_on_a_massless_heatsink_ends_at_steady_state() {
    let mut doc = ProjectDocument::from_json(V3_B6).unwrap();
    let i_peak = match &doc.project.study {
        jouleon_io::Study::B6 {
            operating_point, ..
        } => operating_point.i_peak,
        _ => unreachable!(),
    };
    // The file's junction-case overrides have τ = 1 s; behind the case-sink resistances and the
    // massless sink shared by 12 devices the slowest network mode is a few seconds, so the
    // mission runs 100 s.
    doc.project.load_profile = Some(constant_profile(i_peak, 100.0, 0.25));
    let m = evaluate_mission(&doc).unwrap();
    assert_eq!(m.devices.len(), 12);
    let steady = evaluate_document(&doc).unwrap();
    for k in 0..12 {
        let got = last(&m.result.t_j[k]);
        assert!(
            (got - steady.devices[k].t_j).abs() < 0.1,
            "device {k}: {got} vs {}",
            steady.devices[k].t_j
        );
    }
}

#[test]
fn step_response_of_constant_losses_is_first_order() {
    let mut v: Value = serde_json::from_str(V8).unwrap();
    v["components"]["parts"][0]["electrical"]["r_ds_on_tc"] = 0.0.into();
    for d in v["thermal"]["devices"].as_array_mut().unwrap() {
        d["r_case_ambient"] = 0.0.into();
        d["junction_case"] = json!({ "type": "foster", "elements": [{ "r": 1.0, "tau": 0.1 }] });
    }
    let mut doc = ProjectDocument::from_json(&v.to_string()).unwrap();
    let mut profile = constant_profile(20.0, 0.5, 1e-3);
    profile.record_every = Some(1);
    doc.project.load_profile = Some(profile);
    let m = evaluate_mission(&doc).unwrap();
    let r = &m.result;
    let p_hs = 0.25 * (400.0 + 16.0 / 12.0) * 0.004 + 7.5264;
    let p_ls = 0.75 * (400.0 + 16.0 / 12.0) * 0.004;
    for (k, p) in [(0, p_hs), (1, p_ls)] {
        // Constant losses: every recorded loss equals P (rel 1e-12, floating point only).
        assert!(r.losses[k].iter().all(|&x| (x - p).abs() <= 1e-12 * p));
        for (s, &t) in r.time.iter().enumerate() {
            let want = 40.0 + p * (1.0 - (-t / 0.1).exp());
            // The Cauer stage of a single Foster element is the same RC; the exponential
            // update is exact for piecewise-constant input (abs 1e-9 K: rounding).
            assert!(
                (r.t_j[k][s] - want).abs() < 1e-9,
                "t = {t}: {}",
                r.t_j[k][s]
            );
        }
        // Energy ∫P dt over 0.5 s.
        assert!((r.energy[k] - p * 0.5).abs() <= 1e-9 * p);
    }
}

#[test]
fn ambient_channel_follows_the_profile() {
    let mut doc = ProjectDocument::from_json(V8).unwrap();
    doc.project.load_profile = Some(ProjectLoadProfile {
        circuit_channels: Vec::new(),
        channels: vec![
            ProjectParameter::AmbientTemperature,
            ProjectParameter::LoadCurrent,
        ],
        time: vec![0.0, 1.0, 2.0],
        values: vec![vec![40.0, 20.0], vec![60.0, 20.0], vec![60.0, 20.0]],
        interpolation: ProfileInterpolation::Step,
        repeat: 1,
        h_max: Some(1e-3),
        c_sink: None,
        record_every: None,
        rainflow_hysteresis: None,
        lifetime: None,
    });
    let opts = doc
        .project
        .load_profile
        .as_ref()
        .unwrap()
        .mission_options(40.0);
    assert_eq!(opts.t_ambient, Ambient::Channel(0));
    let m = evaluate_mission(&doc).unwrap();
    assert_eq!(last(&m.result.t_ambient), 60.0);
    // At 60 °C the junctions settle higher than the 40 °C steady state by at least 20 K.
    assert!(last(&m.result.t_j[0]) > T_J_HS + 20.0);
}

#[test]
fn drive_cycle_example_runs() {
    let doc = ProjectDocument::from_json(DRIVE_CYCLE).unwrap();
    let m = evaluate_mission(&doc).unwrap();
    let r = &m.result;
    assert_eq!(r.names, ["load_current", "ambient_temperature"]);
    // 10 min at h = 0.5 s.
    assert_eq!(r.steps, 1200);
    assert!((last(&r.time) - 600.0).abs() < 1e-9);
    for k in 0..2 {
        assert!(r.t_j_max[k] > r.t_j_min[k]);
        assert!(r.t_j_max[k] < 150.0);
        assert!(r.energy[k] > 0.0);
        assert!(!r.cycles[k].is_empty());
    }
}

#[test]
fn bad_missions_are_errors() {
    let doc = ProjectDocument::from_json(V8).unwrap();
    let mut no_profile = doc.clone();
    no_profile.project.load_profile = None;
    assert!(matches!(
        evaluate_mission(&no_profile),
        Err(IoError::Invalid(_))
    ));
    // A channel the topology does not have.
    let mut d = doc.clone();
    let mut p = constant_profile(0.5, 1.0, 0.1);
    p.channels = vec![ProjectParameter::ModulationIndex];
    d.project.load_profile = Some(p);
    let e = evaluate_mission(&d).unwrap_err().to_string();
    assert!(e.contains("modulation_index"), "{e}");
    // Times not increasing: the core rejects the profile.
    let mut d = doc.clone();
    let mut p = constant_profile(20.0, 1.0, 0.1);
    p.time = vec![1.0, 0.0];
    d.project.load_profile = Some(p);
    assert!(matches!(evaluate_mission(&d), Err(IoError::Calculation(_))));
    // A load the core rejects at a step (v_out > v_in) is an error, not a panic.
    let mut d = doc;
    let mut p = constant_profile(20.0, 1.0, 0.1);
    p.channels = vec![ProjectParameter::OutputVoltage];
    p.values = vec![vec![60.0], vec![60.0]];
    d.project.load_profile = Some(p);
    assert!(evaluate_mission(&d).is_err());
}

#[test]
fn lesit_damage_of_a_repeated_step_is_one_full_cycle_by_hand() {
    // Same setup as the step response: T_j rises monotonically from 40 °C to
    // T_end = 40 + R·P·(1 − e^(−5)). A single pass is one half cycle, but the life assumes
    // the mission repeats (back to 40 °C at every restart), so each pass adds one full
    // cycle with ΔT = T_end − 40 and T_m = (40 + T_end)/2. LESIT by hand (Held et al. 1997):
    // N_f = A·ΔT^α·exp(E_a/(k_B·(T_m + 273.15))), D = 1/N_f per pass.
    let mut v: Value = serde_json::from_str(V8).unwrap();
    v["components"]["parts"][0]["electrical"]["r_ds_on_tc"] = 0.0.into();
    for d in v["thermal"]["devices"].as_array_mut().unwrap() {
        d["r_case_ambient"] = 0.0.into();
        d["junction_case"] = json!({ "type": "foster", "elements": [{ "r": 1.0, "tau": 0.1 }] });
    }
    let mut doc = ProjectDocument::from_json(&v.to_string()).unwrap();
    let mut profile = constant_profile(20.0, 0.5, 1e-3);
    profile.lifetime = Some(LifetimeModel::Lesit {
        a: 302_500.0,
        alpha: -5.039,
        e_a: 9.89e-20,
    });
    doc.project.load_profile = Some(profile);
    let m = evaluate_mission(&doc).unwrap();
    assert_eq!(m.lifetime.len(), 2);
    let p_hs = 0.25 * (400.0 + 16.0 / 12.0) * 0.004 + 7.5264;
    let p_ls = 0.75 * (400.0 + 16.0 / 12.0) * 0.004;
    let k_b = 1.380_649e-23;
    for (k, p) in [(0, p_hs), (1, p_ls)] {
        let range = p * (1.0 - (-5.0_f64).exp());
        let mean = 40.0 + 0.5 * range;
        let n_f = 302_500.0 * range.powf(-5.039) * (9.89e-20 / (k_b * (mean + 273.15))).exp();
        let want = 1.0 / n_f;
        let l = m.lifetime[k].expect("semiconductor has a lifetime");
        assert!(
            (l.damage - want).abs() <= 1e-6 * want,
            "{k}: {} vs {want}",
            l.damage
        );
        assert_eq!(l.cycles, 1.0);
        // The single-pass count stays the half cycle.
        assert_eq!(m.result.cycles[k].iter().map(|c| c.count).sum::<f64>(), 0.5);
        // Life = mission duration / damage.
        assert!((l.life.unwrap() - 0.5 / want).abs() <= 1e-6 * 0.5 / want);
    }
}

#[test]
fn buck_inductor_is_an_attached_rc_node_that_ends_at_the_mode_1_temperature() {
    // Consistency test (not an independent oracle: the exact RC update is verified against
    // the closed form in jouleon-core `mission::verification::attached_node_rc_step_is_exact`).
    // r_th = 15 K/W to ambient, c_th = 0.1 J/K: τ = 1.5 s; 20 s > 13 τ, so the residual of
    // the rise is e^(−13) ≈ 2e-6 of it (< 1e-4 K here). The end temperature must equal the
    // mode-1 fixed point of the project (`evaluate_document`, a separate code path);
    // tolerance 0.05 K covers the residual plus the fixed-point tolerance of both paths.
    // With a heat capacity the temperature starts at ambient and rises monotonically.
    let mut v: Value = serde_json::from_str(BUCK_INDUCTOR).unwrap();
    v["study"]["inductor"]["thermal"]["c_th"] = 0.1.into();
    let i_out = v["study"]["operating_point"]["i_out"].as_f64().unwrap();
    let mut doc = ProjectDocument::from_json(&v.to_string()).unwrap();
    let steady = evaluate_document(&doc).unwrap();
    let t_l = steady.inductor.as_ref().unwrap().t_winding;
    let t_amb = steady.inductor.as_ref().unwrap().t_ref;
    doc.project.load_profile = Some(constant_profile(i_out, 20.0, 1e-2));
    let m = evaluate_mission(&doc).unwrap();
    let k = m.devices.iter().position(|d| d == INDUCTOR_DEVICE).unwrap();
    assert_eq!(k, m.devices.len() - 1);
    let t = &m.result.t_j[k];
    assert_eq!(t[0], t_amb);
    assert!(t.windows(2).all(|w| w[1] >= w[0] - 1e-12));
    assert!((last(t) - t_l).abs() < 0.05, "{} vs {t_l}", last(t));
    // After one τ the rise is near 1 − 1/e = 0.632 of the final rise. The winding loss grows
    // with the copper temperature (α = 0.00393 1/K over a rise of a few tens of K: up to
    // ~10 % of the loss), so the curve is not a pure exponential: 0.1 absolute.
    let s = m.result.time.iter().position(|&x| x >= 1.5).unwrap();
    let frac = (t[s] - t_amb) / (t_l - t_amb);
    assert!((frac - (1.0 - (-1.0_f64).exp())).abs() < 0.1, "{frac}");

    // Quasi-static (no heat capacity): one fixed-point step per time step, converged long
    // before the end of 1 s (100 steps).
    v["study"]["inductor"]["thermal"]
        .as_object_mut()
        .unwrap()
        .remove("c_th");
    let mut doc = ProjectDocument::from_json(&v.to_string()).unwrap();
    doc.project.load_profile = Some(constant_profile(i_out, 1.0, 1e-2));
    let m = evaluate_mission(&doc).unwrap();
    let t = &m.result.t_j[m.devices.len() - 1];
    assert!((last(t) - t_l).abs() < 0.05, "{} vs {t_l}", last(t));
    // No lifetime model: no lifetime results.
    assert!(m.lifetime.is_empty());
}
