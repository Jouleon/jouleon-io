//! The boost converter template study (V23-CORE-02, issue #234): mode 1 (analytic), modes 2/3,
//! mode 4 and the hand-placed schematic through `jouleon-io`.
//!
//! Independent expected values (by hand from the generic library parts, not from the code
//! under test):
//!
//! - `example-si-100v`: R_DS(on) = 4 mΩ·(1 + 0.007·(T_j − 25 °C)), E_on = 60 µJ, E_off = 40 µJ
//!   at 50 A / 50 V (linear), R_th,jc = 0.15 + 0.35 = 0.5 K/W.
//! - `example-igbt-1200v` diode (asynchronous boost): V_F0 = 0.9 V, r_F = 6 mΩ (no T
//!   dependence), E_rec = 4 mJ at 150 A / 600 V (linear), R_th,jc = 0.04 + 0.10 + 0.06 = 0.2 K/W.
//! - Default boost project: 12 V → 48 V, 5 A, ΔI = 4 A, 200 kHz, 2 K/W case to ambient, 40 °C:
//!   D = 0.75, I_L = 20 A, valley 18 A, peak 22 A, I_L,rms² = 400 + 16/12 A²
//!   (Erickson & Maksimović, *Fundamentals of Power Electronics*, 3rd ed., ch. 2).
//!   Q: P_sw = 200 kHz·(60 µJ·18 + 40 µJ·22)/50 A·48 V/50 V = 7.5264 W (hard turn-on and
//!   turn-off at V_out), conduction 0.75·I_L,rms²·R_DS(on)(T_j). Synchronous rectifier:
//!   no switching loss (ZVS), conduction 0.25·I_L,rms²·R_DS(on)(T_j). Diode rectifier:
//!   P_c = 0.9 V·5 A + 6 mΩ·0.25·I_L,rms² = 5.102 W, P_rec = 200 kHz·4 mJ·(18/150)·(48/600)
//!   = 7.68 W.
//! - DCM point (diode, I_out = 0.25 A, same ΔI): I_L = 1 A < ΔI/2, i_pk = √(2·I_L·ΔI) =
//!   2.8284 A, D = D_c·√(2·I_L/ΔI) = 0.53033, D_2 = √(2·I_L/ΔI)·V_in/V_out = 0.17678;
//!   Q: switching E_off only, P_sw = 200 kHz·40 µJ·(i_pk/50 A)·0.96 = 0.43445 W;
//!   diode: 0.9 V·0.25 A + 6 mΩ·i_pk²·D_2/3 = 0.227828 W, no recovery loss.

use jouleon_core::circuit::losses::circuit_losses;
use jouleon_core::circuit::templates::{simulate_periodic, BoostTemplate, JunctionTemperature};
use jouleon_core::circuit::{periodic_steady_state, PeriodicMode, PeriodicOptions};
use jouleon_core::topology::BoostRectifier;
use jouleon_io::schematic::templates::{boost::schematic_for_project, template_schematic};
use jouleon_io::{
    evaluate, evaluate_document, evaluate_mission, evaluate_with, template_default_project,
    PartKind, ProfileInterpolation, Project, ProjectLoadProfile, ProjectParameter, Simulation,
    SimulationMode, Study, TemplateTopology, ThermalSetup,
};
use jouleon_library::Library;

fn default_project() -> Project {
    template_default_project(TemplateTopology::Boost)
}

/// The default project with the rectifier replaced by the diode of `example-igbt-1200v`.
fn diode_project() -> Project {
    let mut p = default_project();
    let part = p.parts.iter_mut().find(|x| x.id == "high_side").unwrap();
    part.kind = PartKind::Diode;
    part.library_id = "example-igbt-1200v".into();
    p
}

fn set_i_out(p: &mut Project, i: f64) {
    if let Study::Boost {
        operating_point, ..
    } = &mut p.study
    {
        operating_point.i_out = i;
    }
}

fn r_ds_on(t_j: f64) -> f64 {
    4e-3 * (1.0 + 0.007 * (t_j - 25.0))
}

const I_RMS2: f64 = 400.0 + 16.0 / 12.0;

#[test]
fn synchronous_boost_mode_1_matches_the_closed_form() {
    let r = evaluate(&default_project()).unwrap();
    let (hs, ls) = (&r.devices[0], &r.devices[1]);
    assert_eq!(
        (hs.part.as_str(), ls.part.as_str()),
        ("high_side", "low_side")
    );
    assert!((ls.switching - 7.5264).abs() < 1e-9, "{}", ls.switching);
    assert_eq!(hs.switching, 0.0);
    assert!((hs.conduction - 0.25 * I_RMS2 * r_ds_on(hs.t_j)).abs() < 1e-9);
    assert!((ls.conduction - 0.75 * I_RMS2 * r_ds_on(ls.t_j)).abs() < 1e-9);
    // T_j = T_a + (R_th,jc + R_case-ambient)·P.
    for d in [hs, ls] {
        let p = d.conduction + d.switching + d.reverse_recovery;
        assert!((d.t_j - (40.0 + 2.5 * p)).abs() < 1e-4, "{}", d.t_j);
    }
    // η = P_out/(P_out + P_loss), P_out = 48 V · 5 A.
    let want = 240.0 / (240.0 + r.total_loss);
    assert!((r.efficiency.unwrap() - want).abs() < 1e-12);
    assert!((r.total_loss - (hs.conduction + ls.conduction + ls.switching)).abs() < 1e-9);
}

#[test]
fn diode_boost_mode_1_has_conduction_and_recovery_loss() {
    let r = evaluate(&diode_project()).unwrap();
    let (d, q) = (&r.devices[0], &r.devices[1]);
    assert_eq!(d.part, "high_side");
    assert!((d.conduction - (0.9 * 5.0 + 0.006 * 0.25 * I_RMS2)).abs() < 1e-9);
    assert_eq!(d.switching, 0.0);
    assert!(
        (d.reverse_recovery - 7.68).abs() < 1e-9,
        "{}",
        d.reverse_recovery
    );
    assert!((q.switching - 7.5264).abs() < 1e-9);
    assert!((d.t_j - (40.0 + 2.2 * (d.conduction + d.reverse_recovery))).abs() < 1e-4);
}

#[test]
fn diode_boost_in_dcm_has_no_recovery_and_turn_off_only() {
    let mut p = diode_project();
    set_i_out(&mut p, 0.25);
    let r = evaluate(&p).unwrap();
    let (d, q) = (&r.devices[0], &r.devices[1]);
    let i_pk = (2.0_f64 * 1.0 * 4.0).sqrt();
    let (duty, duty_2) = (0.75 * 0.5_f64.sqrt(), 0.5_f64.sqrt() * 0.25);
    assert!((q.switching - 200e3 * 40e-6 * i_pk / 50.0 * 0.96).abs() < 1e-9);
    assert!((q.conduction - r_ds_on(q.t_j) * i_pk * i_pk * duty / 3.0).abs() < 1e-9);
    assert_eq!(d.reverse_recovery, 0.0);
    assert!((d.conduction - (0.9 * 0.25 + 0.006 * i_pk * i_pk * duty_2 / 3.0)).abs() < 1e-9);
}

#[test]
fn shared_heatsink_couples_both_devices() {
    let mut p = default_project();
    p.thermal = ThermalSetup::SharedHeatsink {
        t_ambient: 40.0,
        r_sink_ambient: 1.0,
        devices: ["high_side", "low_side"]
            .iter()
            .map(|id| jouleon_io::HeatsinkMount {
                part: id.to_string(),
                r_case_sink: 0.5,
                junction_case: None,
            })
            .collect(),
    };
    let r = evaluate(&p).unwrap();
    let t_sink = r.t_sink.unwrap();
    assert!((t_sink - (40.0 + 1.0 * r.total_loss)).abs() < 1e-4);
    for d in &r.devices {
        let p_d = d.conduction + d.switching;
        assert!((d.t_j - (t_sink + (0.5 + 0.5) * p_d)).abs() < 1e-4);
    }
}

#[test]
fn shooting_mode_agrees_with_mode_1() {
    // (The brute-force switching mode needs thousands of periods to settle the lightly damped
    // LC output, about 40 s in a debug build, so only the shooting mode is run here.)
    // Mode 1 assumes straight current segments and a lossless volt-second balance; the real
    // R_DS(on) drops (0.1 V of 12 V) and the output ripple change the waveform by about 1 %,
    // so the project-level agreement is 2 %.
    let p = default_project();
    let m1 = evaluate(&p).unwrap();
    let sim = Simulation {
        mode: SimulationMode::Shooting,
        c_out: Some(100e-6),
        ..Simulation::default()
    };
    let m3 = evaluate_with(&p, &sim).unwrap();
    assert!(
        (m3.total_loss - m1.total_loss).abs() < 0.02 * m1.total_loss,
        "{} vs {}",
        m3.total_loss,
        m1.total_loss
    );
    assert!(m3.periodic.is_some());
    // The diode boost, CCM and DCM.
    for i_out in [5.0, 0.25] {
        let mut d = diode_project();
        set_i_out(&mut d, i_out);
        let a = evaluate(&d).unwrap();
        let s = evaluate_with(&d, &sim).unwrap();
        assert!(
            (s.total_loss - a.total_loss).abs() < 0.02 * a.total_loss,
            "I_out = {i_out}: {} vs {}",
            s.total_loss,
            a.total_loss
        );
        assert!(s.devices[0].reverse_recovery >= 0.0);
    }
    // c_out is required in the periodic modes.
    let e = evaluate_with(&p, &Simulation { c_out: None, ..sim }).unwrap_err();
    assert!(e.to_string().contains("simulation.c_out"), "{e}");
}

#[test]
fn constant_mission_ends_at_the_mode_1_steady_state() {
    let mut p = default_project();
    p.load_profile = Some(ProjectLoadProfile {
        channels: vec![ProjectParameter::LoadCurrent],
        circuit_channels: Vec::new(),
        time: vec![0.0, 1.0],
        values: vec![vec![5.0], vec![5.0]],
        interpolation: ProfileInterpolation::Step,
        repeat: 1,
        h_max: Some(1e-3),
        c_sink: None,
        record_every: Some(10),
        rainflow_hysteresis: None,
        lifetime: None,
    });
    let m1 = evaluate(&p).unwrap();
    let doc = jouleon_io::ProjectDocument::from(p);
    let m = evaluate_mission(&doc).unwrap();
    assert_eq!(m.devices, ["high_side", "low_side"]);
    for k in 0..2 {
        let got = *m.result.t_j[k].last().unwrap();
        assert!((got - m1.devices[k].t_j).abs() < 0.1, "{k}: {got}");
    }
    assert!(evaluate_document(&doc).is_ok());
}

/// The hand-placed schematic is the template circuit with ideal devices: same circuit, and
/// the periodic steady state and device losses of the two are identical.
#[test]
fn schematic_circuit_equals_the_template_circuit_and_its_losses() {
    for (project, label) in [
        (default_project(), "synchronous"),
        (diode_project(), "diode CCM"),
        (
            {
                let mut p = diode_project();
                set_i_out(&mut p, 0.25);
                p
            },
            "diode DCM",
        ),
    ] {
        let sch = schematic_for_project(&project).unwrap();
        assert!(sch.validate().is_empty(), "{label}: {:?}", sch.validate());
        let n = sch.to_circuit().unwrap();
        let Study::Boost {
            operating_point: op,
            ..
        } = &project.study
        else {
            unreachable!()
        };
        // Template with the same ideal devices, E_on/E_off of the example part.
        let fet = jouleon_core::losses::MosfetParams {
            r_ds_on_25: 0.0,
            r_ds_on_tc: 0.0,
            e_on_ref: 60e-6,
            e_off_ref: 40e-6,
            i_ref: 50.0,
            v_ref: 50.0,
            e_on_tc: 0.0,
            e_off_tc: 0.0,
            freewheel: Default::default(),
        };
        let rect = if label == "synchronous" {
            BoostRectifier::Synchronous(fet.clone())
        } else {
            BoostRectifier::Diode(jouleon_core::losses::DiodeParams {
                t_j_ref: 25.0,
                v_f0_ref: 0.0,
                v_f0_tc: 0.0,
                r_f_ref: 0.0,
                r_f_tc: 0.0,
                e_rec_ref: 4e-3,
                recovery: None,
                e_scaling: jouleon_core::losses::EnergyScaling::linear(150.0, 600.0, 125.0),
            })
        };
        // The schematic sizes C for 1 % output ripple; read it back from the drawing.
        let c_out = n
            .circuit
            .elements
            .iter()
            .find_map(|e| match e.kind {
                jouleon_core::circuit::ElementKind::Capacitor { c, .. } => Some(c),
                _ => None,
            })
            .unwrap();
        let t = BoostTemplate::from_operating_point(op, c_out, &rect, &fet).unwrap();
        let tpl = jouleon_core::circuit::templates::PeriodicTemplate::Boost(t);
        let built = tpl.build(&[75.0, 75.0]).unwrap();
        assert_eq!(n.circuit, built.circuit, "{label}");
        assert_eq!(n.probes.len(), 1);
        // Same periodic steady state and the same losses from the template's device specs.
        let po = PeriodicOptions::new(PeriodicMode::Shooting, 1.0 / (200.0 * op.f_sw));
        let ss = periodic_steady_state(&n.circuit, built.period, Some(&built.x0), &po).unwrap();
        let l_sch = circuit_losses(
            &n.circuit,
            &ss.waveforms,
            (0.0, built.period),
            &built.devices,
            &[75.0, 75.0],
        )
        .unwrap();
        let r = simulate_periodic(&tpl, &JunctionTemperature::Fixed(75.0), &po).unwrap();
        assert_eq!(l_sch.devices, r.losses.devices, "{label}");
        assert!(l_sch.total() > 0.0, "{label}");
    }
}

#[test]
fn schematic_stores_in_the_project_and_references_the_placements() {
    let p = default_project();
    // `template_schematic` has the study only: synchronous rectifier.
    let s = template_schematic(&p.study).unwrap();
    let mut stored = p.clone();
    *stored.study.template_schematic_mut().unwrap() = Some(s.clone());
    let json = stored.to_json().unwrap();
    assert_eq!(Project::from_json(&json).unwrap(), stored);
    let parts: Vec<_> = s.symbols.iter().filter_map(|y| y.part.as_deref()).collect();
    assert_eq!(parts, ["low_side", "high_side"]);
    // A diode rectifier is drawn as a diode symbol.
    let d = schematic_for_project(&diode_project()).unwrap();
    assert!(d.symbols.iter().any(
        |y| y.name == "HS" && matches!(y.data, jouleon_io::schematic::SymbolData::Diode { .. })
    ));
    // No ripple: the template (and so the drawing) cannot be built.
    let mut flat = p;
    if let Study::Boost {
        operating_point, ..
    } = &mut flat.study
    {
        operating_point.i_ripple = 0.0;
    }
    assert!(template_schematic(&flat.study).is_err());
    let _ = Library::default();
}
