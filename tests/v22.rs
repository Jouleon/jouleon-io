//! Format version 22: the leakage inductance of the push-pull study (`study.operating_point.l_lk`), the output
//! capacitance of the flyback (`c_oss`), switching energies over the temperature (`e_on_tc`, `e_off_tc`), and the resonant converters without the first-harmonic approximation in the analytic mode.

use jouleon_core::circuit::templates::PeriodicTemplate;
use jouleon_core::circuit::PeriodicMode;
use jouleon_io::schematic::SymbolData;
use jouleon_io::{
    evaluate, evaluate_document, evaluate_with, periodic_inputs, set_template_value,
    template_default_project, template_value, DeviceResult, PartKind, Project, ProjectDocument,
    Simulation, SimulationMode, TemplateTopology, FORMAT_VERSION,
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

/// `c_oss` of the flyback is optional, needs version 22, and only adds a turn-on loss. The shift of the loss
/// follows from E = max(E_off, ½·C_oss·V²): 48 V + 2·12 V = 72 V, so 10 nF hold 25.92 µJ or 2.592 W at 100 kHz.
/// The example switch has E_off = 40 µJ at 50 A and 50 V; the counted E_off stays part of the energy.
#[test]
fn output_capacitance_of_the_flyback() {
    let project = |c: Option<f64>| {
        let mut p = template_default_project(TemplateTopology::Flyback);
        set_template_value(&mut p.study, "c_oss", c).unwrap();
        p.simulation.c_out = Some(100e-6);
        p
    };
    let p = project(Some(10e-9));
    let text = p.to_json().unwrap();
    assert_eq!(Project::from_json(&text).unwrap(), p);
    let as_21 = |t: &str| t.replacen("\"format_version\": 22,", "\"format_version\": 21,", 1);
    let e = Project::from_json(&as_21(&text)).unwrap_err().to_string();
    assert!(e.contains("c_oss") && e.contains("version 22"), "{e}");
    let plain = project(None).to_json().unwrap();
    assert!(!plain.contains("c_oss") && Project::from_json(&as_21(&plain)).is_ok());

    for sim in [Simulation::default(), shooting()] {
        let run = |c| {
            evaluate_with(
                &project(c),
                &Simulation {
                    c_out: Some(100e-6),
                    ..sim.clone()
                },
            )
            .unwrap()
            .devices[0]
                .clone()
        };
        let (a, b) = (run(None), run(Some(10e-9)));
        let added = b.switching - a.switching;
        assert!(added > 0.0 && added < 2.592, "{added}");
        assert!((b.conduction - a.conduction).abs() < 0.05 * a.conduction);
    }
}

/// An embedded MOSFET with temperature coefficients: the switching loss at the solved junction temperature is
/// the one without coefficients times 1 + TC·(T_j − 25 °C), in the analytic mode and in the simulation. A file
/// of version 21 cannot have them.
#[test]
fn switching_energies_over_the_temperature_of_an_embedded_part() {
    let project = |tc: f64| {
        let mut part = jouleon_library::find("example-si-100v").unwrap();
        part.id = "custom-si".into();
        part.source = jouleon_library::find("G3R40MT12K").unwrap().source;
        part.electrical.e_on_tc = tc;
        part.electrical.e_off_tc = tc;
        let mut p = template_default_project(TemplateTopology::Boost);
        for x in &mut p.parts {
            if x.kind == PartKind::Mosfet {
                x.library_id = "custom-si".into();
            }
        }
        let mut doc = ProjectDocument::from(p);
        doc.components.parts.push(part);
        doc
    };
    let hot = project(4e-3);
    let text = hot.to_json().unwrap();
    assert_eq!(ProjectDocument::from_json(&text).unwrap(), hot);
    let old = text.replacen("\"format_version\": 22,", "\"format_version\": 21,", 1);
    let e = ProjectDocument::from_json(&old).unwrap_err().to_string();
    assert!(e.contains("e_on_tc") && e.contains("version 22"), "{e}");
    for sim in [Simulation::default(), shooting()] {
        let run = |tc: f64| {
            let mut doc = project(tc);
            doc.project.simulation = Simulation {
                c_out: Some(100e-6),
                ..sim.clone()
            };
            let low = |d: &&DeviceResult| d.part == "low_side";
            let r = evaluate_document(&doc).unwrap();
            r.devices.iter().find(low).unwrap().clone()
        };
        let (a, b) = (run(0.0), run(4e-3));
        let want = a.switching * (1.0 + 4e-3 * (b.t_j - 25.0));
        assert!(b.t_j > 30.0, "{}", b.t_j);
        assert!(
            (b.switching - want).abs() < 2e-3 * want,
            "{} {want}",
            b.switching
        );
    }
}
