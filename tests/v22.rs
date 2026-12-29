//! Format version 22: the leakage inductance of the push-pull study (`study.operating_point.l_lk`), and
//! the resonant converters without the first-harmonic approximation in the analytic mode.

use jouleon_core::circuit::templates::PeriodicTemplate;
use jouleon_core::circuit::PeriodicMode;
use jouleon_io::schematic::SymbolData;
use jouleon_io::{
    evaluate, evaluate_with, periodic_inputs, set_template_value, template_default_project,
    template_value, Project, Simulation, SimulationMode, TemplateTopology, FORMAT_VERSION,
};

fn push_pull(l_lk: Option<f64>) -> Project {
    let mut p = template_default_project(TemplateTopology::PushPull);
    set_template_value(&mut p.study, "l_lk", l_lk).unwrap();
    p
}

fn shooting() -> Simulation {
    Simulation {
        mode: SimulationMode::Shooting,
        ..Simulation::default()
    }
}

/// The key sits in the operating point, is left out without a value, and needs version 22. A version 21
/// file only changes its version.
#[test]
fn leakage_round_trips_and_needs_version_22() {
    assert_eq!(FORMAT_VERSION, 22);
    let p = push_pull(Some(40e-9));
    assert_eq!(template_value(&p.study, "l_lk"), Some(40e-9));
    let text = p.to_json().unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["study"]["operating_point"]["l_lk"], 40e-9);
    assert_eq!(v["study"]["operating_point"]["v_in"], 24.0);
    assert_eq!(Project::from_json(&text).unwrap(), p);
    let as_21 = |t: &str| t.replacen("\"format_version\": 22,", "\"format_version\": 21,", 1);
    let e = Project::from_json(&as_21(&text)).unwrap_err().to_string();
    assert!(e.contains("l_lk") && e.contains("version 22"), "{e}");

    let plain = push_pull(None);
    let text = plain.to_json().unwrap();
    assert!(!text.contains("l_lk"));
    let old = Project::from_json(&as_21(&text)).unwrap();
    assert_eq!(old.to_json().unwrap(), text);
}

/// Hand numbers at the operating point of the default project (24 V, I_v/n = 6 A, I_p/n = 7.3333 A, 100 kHz,
/// `example-si-100v`: 60 µJ and 40 µJ at 50 A, 50 V): factor 1/(1 + 0.75·L·0.721688 A/ns/24 V)
/// of E_on = 3.456 µJ, E_off = 5.632 µJ. 100 nH: 0.307194 → 0.669366 W per switch; the assumed 16.875 nH:
/// 0.813530 W. Clamps: f·0.75·L·(7.3333 A)²·72/48 = 0.605 W and 0.102094 W. The simulation gives the
/// same within 2 % and 3 %.
#[test]
fn the_leakage_lowers_the_turn_on_loss_in_every_mode() {
    for (l_lk, want, clamp) in [
        (None, 0.813_530, 0.102_094),
        (Some(100e-9), 0.669_366, 0.605),
    ] {
        let p = push_pull(l_lk);
        let a = evaluate(&p).unwrap();
        let s = evaluate_with(&p, &shooting()).unwrap();
        for k in 0..2 {
            let (a, s) = (a.devices[k].switching, s.devices[k].switching);
            assert!((a - want).abs() < 2e-6, "{l_lk:?}: {a}");
            assert!((s - want).abs() < 0.02 * want, "{l_lk:?}: {s}");
        }
        let (a, s) = (a.clamp_loss.unwrap(), s.clamp_loss.unwrap());
        assert!((a - clamp).abs() < 1e-6, "{l_lk:?}: {a}");
        assert!((s - clamp).abs() < 0.03 * clamp, "{l_lk:?}: {s}");
    }
    for bad in [0.0, -1e-9] {
        assert_eq!(evaluate(&push_pull(Some(bad))).is_err(), bad < 0.0);
        assert!(evaluate_with(&push_pull(Some(bad)), &shooting()).is_err());
    }
}

/// The circuit template and the stored schematic have the leakage of the study.
#[test]
fn template_and_schematic_use_the_leakage() {
    let p = push_pull(Some(40e-9));
    let (t, ..) = periodic_inputs(&p, &shooting(), PeriodicMode::Shooting).unwrap();
    let PeriodicTemplate::PushPull(t) = t else {
        panic!("not a push-pull template")
    };
    assert_eq!(t.l_lk, 40e-9);
    let s = jouleon_io::schematic::templates::template_schematic(&p.study).unwrap();
    let windings = s.symbols.iter().find_map(|s| match &s.data {
        SymbolData::Transformer { windings, .. } => Some(windings),
        _ => None,
    });
    assert_eq!(windings.unwrap()[0].l_leak, 20e-9);
}

/// Analytic mode and simulation of the resonant converters on both sides of the resonance. The snubber of the
/// template (`k_snubber`) delays the commutation, which matters most where the power is sensitive to the
/// frequency, at 162 kHz: 12 % there and 3 % at the other points. The core test
/// `agrees_with_the_circuit_simulation` shows 0.5 % with a small snubber.
/// The first-harmonic approximation was off by up to a factor of two here.
#[test]
fn analytic_resonant_converters_match_the_simulation() {
    for (t, f, tol) in [
        (TemplateTopology::Cllc, 140e3, 0.03),
        (TemplateTopology::Cllc, 162e3, 0.12),
        (TemplateTopology::BidirectionalCll, 102e3, 0.03),
    ] {
        let mut p = template_default_project(t);
        set_template_value(&mut p.study, "f_sw", Some(f)).unwrap();
        let a = evaluate(&p).unwrap();
        let s = evaluate_with(&p, &shooting()).unwrap();
        let sum =
            |r: &jouleon_io::ProjectResult| r.devices.iter().map(|d| d.conduction).sum::<f64>();
        let (x, y) = (sum(&a), sum(&s));
        println!("{t} {f}: analytic {x} W, simulated {y} W");
        assert!((x - y).abs() < tol * y, "{t} at {f} Hz: {x} vs {y}");
        assert!((a.efficiency.unwrap() - s.efficiency.unwrap()).abs() < 2e-3);
    }
}
