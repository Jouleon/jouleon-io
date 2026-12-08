//! Format version 4: stored example files per simulation mode, the v3 → v4 migration of the
//! stored and example v3 projects, and the mode dispatch of `evaluate_file`.
//!
//! Expected values: the analytic file must equal `evaluate` of the same inputs (mode 1 is
//! unchanged); the shooting file must equal `simulate_periodic` called directly with the core
//! mapping (pass-through, bit-identical); the physical values of the switching and shooting
//! files are checked against the independent reference cases
//! `tests/reference/transient/buck-mode1-vs-mode3` and `topology/half-bridge-dcdc-d05` (values
//! copied from those cases, not computed by the code under test).

mod common;

use common::{as_current_text, V3_B6, V3_BUCK, V3_HALF_BRIDGE};
use jouleon_core::circuit::templates::{
    simulate_periodic, BuckTemplate, JunctionTemperature, PeriodicTemplate, TemplateThermal,
};
use jouleon_core::circuit::{PeriodicMode, PeriodicOptions};
use jouleon_core::coupling::FixedPointOptions;
use jouleon_io::{
    evaluate, evaluate_file, evaluate_with, periodic_inputs, IoError, Project, ProjectFile,
    Simulation, SimulationMode, Study, ThermalSetup, FORMAT_VERSION,
};

const V4_ANALYTIC: &str = include_str!("data/v4_buck_analytic.jouleon");
const V4_SWITCHING: &str = include_str!("data/v4_buck_switching.jouleon");
const V4_SHOOTING: &str = include_str!("data/v4_half_bridge_shooting.jouleon");
const EXAMPLE_BUCK: &str =
    include_str!("../../../examples/claude-code/projects/buck-48v-12v-20a.jouleon");
const EXAMPLE_B6: &str =
    include_str!("../../../examples/claude-code/projects/b6-shared-heatsink.jouleon");

fn assert_rel(name: &str, got: f64, want: f64, rel: f64) {
    assert!(
        (got - want).abs() <= rel * want.abs(),
        "{name}: got {got}, want {want} (rel {rel})"
    );
}

#[test]
fn v3_files_and_examples_migrate_to_analytic_and_round_trip() {
    assert_eq!(FORMAT_VERSION, 12);
    for text in [V3_BUCK, V3_HALF_BRIDGE, V3_B6, EXAMPLE_BUCK, EXAMPLE_B6] {
        let v: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["format_version"], 3);
        let f = ProjectFile::from_json(text).unwrap();
        assert_eq!(f.simulation, Simulation::default());
        assert_eq!(f.project, Project::from_json(text).unwrap());
        let s = f.to_json().unwrap();
        assert_eq!(s, as_current_text(text, 3));
        assert_eq!(ProjectFile::from_json(&s).unwrap(), f);
        // Evaluation of the migrated file is the v3 (mode 1) evaluation.
        assert_eq!(evaluate_file(&f).unwrap(), evaluate(&f.project).unwrap());
    }
}

#[test]
fn v3_file_with_a_simulation_key_ignores_it() {
    let mut v: serde_json::Value = serde_json::from_str(V3_BUCK).unwrap();
    v["simulation"] = serde_json::json!({ "mode": "shooting" });
    let f = ProjectFile::from_json(&v.to_string()).unwrap();
    assert_eq!(f.simulation.mode, SimulationMode::Analytic);
}

#[test]
fn stored_v4_files_open_and_round_trip() {
    let expected = [
        (V4_ANALYTIC, Simulation::default()),
        (
            V4_SWITCHING,
            Simulation {
                mode: SimulationMode::Switching,
                t_stop: Some(0.05),
                rel_tol: Some(1e-4),
                ss_tol: Some(1e-7),
                h_max: Some(5e-8),
                c_out: Some(1e-4),
                ..Simulation::default()
            },
        ),
        (
            V4_SHOOTING,
            Simulation {
                mode: SimulationMode::Shooting,
                ss_tol: Some(1e-9),
                h_max: Some(2e-7),
                c_out: Some(1e-4),
                ..Simulation::default()
            },
        ),
    ];
    for (text, sim) in expected {
        let f = ProjectFile::from_json(text).unwrap();
        assert_eq!(f.simulation, sim);
        let s = f.to_json().unwrap();
        assert_eq!(ProjectFile::from_json(&s).unwrap(), f);
        // v4 → v5 changes only the version number (no inductor in a v4 study).
        let mut a: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(a["format_version"], 4);
        a["format_version"] = FORMAT_VERSION.into();
        let b: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(a, b);
    }
    assert_eq!(
        ProjectFile::from_json(V4_ANALYTIC).unwrap().project,
        Project {
            name: "Buck 48→12 V, 20 A, analytic (mode 1)".into(),
            ..common::buck()
        }
    );
}

#[test]
fn analytic_file_evaluates_like_mode_1() {
    let f = ProjectFile::from_json(V4_ANALYTIC).unwrap();
    let r = evaluate_file(&f).unwrap();
    assert_eq!(r, evaluate(&f.project).unwrap());
    assert_eq!(r.mode, SimulationMode::Analytic);
    assert!(r.periodic.is_none());
}

/// Values of `tests/reference/transient/buck-mode1-vs-mode3` (rel 1e-3 on losses, 1e-3 K on
/// T_j there). Tolerance here 2e-3 / 2e-3 K (reason): brute force stops at the per-period
/// change ss_tol = 1e-7, which underestimates the remaining distance to the fixed point by
/// 1/(1 − ρ) (core shooting module docs); the case tolerances are written for the exact PSS.
#[test]
fn switching_file_evaluates_by_brute_force() {
    let f = ProjectFile::from_json(V4_SWITCHING).unwrap();
    let r = evaluate_file(&f).unwrap();
    assert_eq!(r.mode, SimulationMode::Switching);
    let st = r.periodic.unwrap();
    assert_eq!(st.newton_iterations, 0);
    assert_rel("period", st.period, 5e-6, 1e-12);
    assert!(st.residual <= 1e-7);
    assert!(st.energy_residual.abs() <= 1e-3 * 240.0, "{st:?}");
    let (hs, ls) = (&r.devices[0], &r.devices[1]);
    assert_eq!(
        (hs.part.as_str(), ls.part.as_str()),
        ("high_side", "low_side")
    );
    assert_rel("hs cond", hs.conduction, 0.49984432262590933, 2e-3);
    assert_rel("hs sw", hs.switching, 7.5264, 2e-3);
    assert_rel("ls cond", ls.conduction, 1.3590552950670631, 2e-3);
    assert!(ls.switching.abs() <= 1e-12);
    assert_rel("total", r.total_loss, 9.385299617692974, 2e-3);
    assert!((hs.t_j - 60.06561080656477).abs() <= 2e-3, "{}", hs.t_j);
    assert!((ls.t_j - 43.39763823766766).abs() <= 2e-3, "{}", ls.t_j);
    assert!(r.t_sink.is_none());
}

/// The shooting file equals `simulate_periodic` called directly with the documented mapping
/// (bit-identical), and its values equal `topology/half-bridge-dcdc-d05` (mode 1, rel 1e-3 on
/// losses, 1e-2 K on T_j; reasons in the core test `half_bridge_mode3_losses_equal_mode1`).
#[test]
fn shooting_file_equals_core_simulate_periodic() {
    let f = ProjectFile::from_json(V4_SHOOTING).unwrap();
    let r = evaluate_file(&f).unwrap();
    assert_eq!(r.mode, SimulationMode::Shooting);

    // Direct core call, built by hand from the library part and the file's numbers.
    let Study::HalfBridge {
        operating_point: op,
        ..
    } = &f.project.study
    else {
        unreachable!()
    };
    let m = jouleon_library::find("example-sic-1200v").unwrap();
    let r_th_ja = m.z_th_jc.elements.iter().map(|e| e.r).sum::<f64>() + 1.0;
    let t = BuckTemplate::from_half_bridge_operating_point(op, 1e-4, &m.electrical, &m.electrical)
        .unwrap();
    let mut o = PeriodicOptions::new(PeriodicMode::Shooting, 2e-7);
    o.ss_tol = 1e-9;
    let th = JunctionTemperature::Coupled(TemplateThermal {
        t_ambient: 40.0,
        r_th_ja: vec![r_th_ja; 2],
        options: FixedPointOptions::default(),
    });
    let template = PeriodicTemplate::Buck(t);
    let (t_io, th_io, o_io) =
        periodic_inputs(&f.project, &f.simulation, PeriodicMode::Shooting).unwrap();
    assert_eq!((&t_io, &th_io, &o_io), (&template, &th, &o));
    let d = simulate_periodic(&template, &th, &o).unwrap();
    for (k, dev) in r.devices.iter().enumerate() {
        assert_eq!(dev.conduction, d.losses.devices[k].losses.conduction);
        assert_eq!(dev.switching, d.losses.devices[k].losses.switching);
        assert_eq!(dev.reverse_recovery, 0.0);
        assert_eq!(dev.t_j, d.t_j[k]);
    }
    assert_eq!(r.total_loss, d.losses.total());
    let st = r.periodic.unwrap();
    assert_eq!(st.newton_iterations, d.solution.newton_iterations);
    assert_eq!(st.period_integrations, d.solution.period_integrations);
    assert_eq!(st.thermal_iterations, d.thermal_iterations);
    assert_eq!(st.residual, d.solution.residual);
    assert_eq!(st.energy_residual, d.losses.power.residual);

    let (hs, ls) = (&r.devices[0], &r.devices[1]);
    assert_rel("hs sw", hs.switching, 14.5, 1e-3);
    assert_rel("hs cond", hs.conduction, 5.929621099961618, 1e-3);
    assert_rel("ls cond", ls.conduction, 5.521741514503483, 1e-3);
    assert_rel("total", r.total_loss, 25.9513626144651, 1e-3);
    assert!((hs.t_j - 67.57998848494819).abs() <= 1e-2, "{}", hs.t_j);
    assert!((ls.t_j - 47.4543510445797).abs() <= 1e-2, "{}", ls.t_j);
    // η from the operating point's P_out like mode 1: 400 V · 20 A = 8 kW.
    assert_rel(
        "eta",
        r.efficiency.unwrap(),
        8000.0 / (8000.0 + r.total_loss),
        1e-12,
    );
}

#[test]
fn periodic_mode_errors() {
    let shooting = |c_out: Option<f64>| Simulation {
        mode: SimulationMode::Shooting,
        c_out,
        ..Simulation::default()
    };
    // c_out is required for buck / half bridge, f_out for B6.
    let e = evaluate_with(&common::buck(), &shooting(None)).unwrap_err();
    assert!(
        matches!(&e, IoError::Invalid(m) if m.contains("simulation.c_out")),
        "{e}"
    );
    let mut b6 = common::b6();
    let ids: Vec<String> = b6.parts.iter().map(|q| q.id.clone()).collect();
    b6.thermal = ThermalSetup::PerDevice {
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
    let e = evaluate_with(&b6, &shooting(None)).unwrap_err();
    assert!(
        matches!(&e, IoError::Invalid(m) if m.contains("simulation.f_out")),
        "{e}"
    );
    // f_sw = 10 kHz is not an integer multiple of 47 Hz: the core rejects the template.
    let s = Simulation {
        f_out: Some(47.0),
        ..shooting(None)
    };
    assert!(matches!(
        evaluate_with(&b6, &s),
        Err(IoError::Calculation(_))
    ));
    // Shared heat sinks are not offered by the core templates.
    assert!(matches!(
        evaluate_with(&common::b6(), &s),
        Err(IoError::Unsupported(_))
    ));
    // t_stop shorter than one period (5 µs).
    let s = Simulation {
        mode: SimulationMode::Switching,
        t_stop: Some(4e-6),
        c_out: Some(1e-4),
        ..Simulation::default()
    };
    let e = evaluate_with(&common::buck(), &s).unwrap_err();
    assert!(
        matches!(&e, IoError::Invalid(m) if m.contains("t_stop")),
        "{e}"
    );
    // A time budget of 3 periods is far too short for the start-up transient.
    let s = Simulation {
        t_stop: Some(3.0 * 5e-6),
        ..s
    };
    let (_, _, o) = periodic_inputs(&common::buck(), &s, PeriodicMode::BruteForce).unwrap();
    assert_eq!(o.max_periods, 3);
    assert!(matches!(
        evaluate_with(&common::buck(), &s),
        Err(IoError::Calculation(_))
    ));
    // Solver options the core rejects.
    let s = Simulation {
        rel_tol: Some(-1.0),
        ..shooting(Some(1e-4))
    };
    assert!(matches!(
        evaluate_with(&common::buck(), &s),
        Err(IoError::Calculation(_))
    ));
}
