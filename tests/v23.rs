//! Format version 23: the freewheeling device of the turn-on energy (`electrical.freewheel` of an embedded MOSFET,
//! `diode.recovery_free` of an embedded diode, jouleon/jouleon#466), and what the results say about it.
//!
//! `tests/data/v22_embedded_boost.jouleon` is the default boost project with an embedded copy of
//! `example-sic-1200v` as it was in library format 5 (its source is that of a fictional test datasheet).

use jouleon_core::circuit::Control;
use jouleon_core::losses::{FreewheelKind, LossWarning, TurnOnBasis};
use jouleon_io::schematic::{Schematic, Symbol};
use jouleon_io::{
    evaluate_document, loss_warning_json, loss_warning_message, set_template_value,
    simulate_circuit_project, template_default_project, PartKind, Project, ProjectDocument,
    ProjectResult, Simulation, SimulationMode, TemplateTopology, FORMAT_VERSION,
};
use serde_json::{json, Value};

const V22: &str = include_str!("data/v22_embedded_boost.jouleon");
/// A part: name, kind, params, library part and nets ("0": ground).
type Part<'a> = (&'a str, &'a str, Value, Option<&'a str>, [&'a str; 2]);

const SCHOTTKY: &str = "example-igbt-sic-diode-1200v";

/// Boost 400 → 800 V, 10 A, 100 kHz, ripple 8 A: the inductor carries 20 A, the switch turns on at 16 A and off at
/// 24 A.
fn boost(switch: &str, rectifier: (&str, PartKind)) -> ProjectDocument {
    let mut p = template_default_project(TemplateTopology::Boost);
    for (key, x) in [
        ("v_in", 400.0),
        ("v_out", 800.0),
        ("i_out", 10.0),
        ("i_ripple", 8.0),
        ("f_sw", 1e5),
    ] {
        set_template_value(&mut p.study, key, Some(x)).unwrap();
    }
    for x in &mut p.parts {
        if x.id == "low_side" {
            x.library_id = switch.into();
        } else {
            (x.library_id, x.kind) = (rectifier.0.into(), rectifier.1);
        }
    }
    ProjectDocument::from(p)
}

/// The document in the analytic mode and in the simulation.
fn both(doc: &ProjectDocument) -> [ProjectResult; 2] {
    [SimulationMode::Analytic, SimulationMode::Shooting].map(|mode| {
        let mut doc = doc.clone();
        doc.project.simulation = Simulation {
            mode,
            c_out: Some(100e-6),
            ..Simulation::default()
        };
        evaluate_document(&doc).unwrap()
    })
}

fn mismatch(r: &ProjectResult) -> Vec<TurnOnBasis> {
    let basis = |w: &LossWarning| match w {
        LossWarning::TurnOnEnergyMismatch { basis } => Some(*basis),
        _ => None,
    };
    r.warnings.iter().filter_map(basis).collect()
}

/// By hand from the library: `example-sic-1200v` has E_off = 150 µJ and E_on = 500 µJ with a body diode, 280 µJ
/// without recovery, at 40 A and 800 V, all constant over the temperature. 1e5·(E_on·16 + 150e-6·24)/40 =
/// 20.2 W with a Schottky diode and 29 W with a body diode. G3R40MT12K has only the value with a body diode.
#[test]
fn boost_with_a_schottky_diode_has_no_recovery_in_the_turn_on_loss() {
    let schottky = (SCHOTTKY, PartKind::Diode);
    let find = |r: &ProjectResult, id: &str| {
        let d = r.devices.iter().find(|d| d.part == id);
        d.unwrap().clone()
    };
    for r in both(&boost("example-sic-1200v", schottky)) {
        let (q, d) = (find(&r, "low_side"), find(&r, "high_side"));
        assert!((q.switching - 20.2).abs() < 0.03, "{}", q.switching);
        assert_eq!(q.turn_on, Some(TurnOnBasis::NoRecovery));
        assert_eq!((d.reverse_recovery, d.turn_on), (0.0, None));
        assert!(d.recovery_free && !q.recovery_free);
        assert!(mismatch(&r).is_empty());
        let v = serde_json::to_value(&r).unwrap();
        let low = v["devices"].as_array().unwrap().iter();
        let low = low.clone().find(|d| d["part"] == "low_side").unwrap();
        assert_eq!(low["turn_on"], "no_recovery");
    }
    let synchronous = ("example-sic-1200v", PartKind::Mosfet);
    for r in both(&boost("example-sic-1200v", synchronous)) {
        let q = find(&r, "low_side");
        assert!((q.switching - 29.0).abs() < 0.03, "{}", q.switching);
        assert_eq!(q.turn_on, Some(TurnOnBasis::IncludesRecovery));
        assert!(mismatch(&r).is_empty());
    }
    // One measured energy only: it stays, and the result names the direction.
    let [with, without] = [("G3R40MT12K", PartKind::Mosfet), schottky]
        .map(|rectifier| both(&boost("G3R40MT12K", rectifier)));
    for (a, b) in with.iter().zip(&without) {
        assert!(mismatch(a).is_empty());
        assert_eq!(mismatch(b), [TurnOnBasis::TooHigh]);
        let w = b.warnings.last().unwrap();
        let v = loss_warning_json(w);
        assert_eq!(
            (&v["code"], &v["basis"]),
            (&json!("turn_on_energy_mismatch"), &json!("too_high"))
        );
        assert!(loss_warning_message(w).contains("too high"));
    }
}

/// A stored file of version 22 opens with the same losses as before: 29 W whatever the rectifier is, because
/// its part states nothing. With a Schottky diode the result says that the energy may be too high. The new keys
/// need version 23.
#[test]
fn stored_v22_file_keeps_its_losses() {
    assert_eq!(FORMAT_VERSION, 24);
    let old = ProjectDocument::from_json(V22).unwrap();
    let part = &old.components.parts[0];
    assert!(part.electrical.freewheel.is_empty());
    let text = old.to_json().unwrap();
    assert_eq!(
        text,
        V22.replacen("\"format_version\": 22,", "\"format_version\": 24,", 1)
    );
    for r in both(&old) {
        let q = r.devices.iter().find(|d| d.part == "low_side").unwrap();
        assert!((q.switching - 29.0).abs() < 0.03, "{}", q.switching);
        assert_eq!(q.turn_on, Some(TurnOnBasis::NotStated));
        assert!(mismatch(&r).is_empty());
    }
    let mut schottky = old.clone();
    for p in &mut schottky.project.parts {
        if p.id == "high_side" {
            (p.library_id, p.kind) = (SCHOTTKY.into(), PartKind::Diode);
        }
    }
    for r in both(&schottky) {
        let q = r.devices.iter().find(|d| d.part == "low_side").unwrap();
        assert!((q.switching - 29.0).abs() < 0.03, "{}", q.switching);
        assert_eq!(mismatch(&r), [TurnOnBasis::MaybeTooHigh]);
    }

    let mut new = old;
    new.components.parts[0].electrical.freewheel.e_on_diode = Some(FreewheelKind::WithRecovery);
    let text = new.to_json().unwrap();
    assert!(text.contains("\"e_on_diode\": \"with_recovery\""));
    assert_eq!(ProjectDocument::from_json(&text).unwrap(), new);
    let as_22 = text.replacen("\"format_version\": 24,", "\"format_version\": 22,", 1);
    let e = ProjectDocument::from_json(&as_22).unwrap_err().to_string();
    assert!(e.contains("freewheel") && e.contains("version 23"), "{e}");
}

/// The same boost as an own circuit, 0.1 H for a constant 20 A: the run finds the freewheeling diode by itself.
/// By hand: 1e5·(280 + 150) µJ·20/40 = 21.5 W, with the pn diode of `example-igbt-1200v-100a` 32.5 W.
#[test]
fn own_circuit_finds_its_freewheeling_diode() {
    let run = |diode: &str| {
        let mut s = Schematic::default();
        let dc = |v: f64| json!({ "waveform": { "Dc": { "value": v } } });
        let gate = json!({ "f_sw": 1e5, "duty": 0.5, "phase": 0.0, "t_dead": 0.0, "complementary": false });
        let parts: [Part; 5] = [
            ("V1", "voltage_source", dc(400.0), None, ["in", "0"]),
            (
                "L1",
                "inductor",
                json!({ "l": 0.1, "i0": 20.0 }),
                None,
                ["in", "sw"],
            ),
            (
                "Q1",
                "mosfet",
                json!({ "r_on": 0.025, "r_off": 1e8, "gate": gate }),
                Some("q"),
                ["sw", "0"],
            ),
            (
                "D1",
                "diode",
                json!({ "r_on": 0.016, "r_off": 1e8, "v_f0": 0.9 }),
                Some("d"),
                ["sw", "out"],
            ),
            ("V2", "voltage_source", dc(800.0), None, ["out", "0"]),
        ];
        for (k, (name, kind, params, part, nets)) in parts.into_iter().enumerate() {
            let mut symbol = json!({ "name": name, "kind": kind, "params": params,
                                     "position": { "x": 20 * k, "y": 0 } });
            if let Some(p) = part {
                symbol["part"] = json!(p);
            }
            let symbol: Symbol = serde_json::from_value(symbol).unwrap();
            let pins = symbol.pins();
            s.symbols.push(symbol);
            for (p, net) in pins.iter().zip(nets) {
                let position = json!({ "x": p.x, "y": p.y });
                let label = match net {
                    "0" => json!({ "name": "", "kind": "ground", "position": position }),
                    net => json!({ "name": "", "kind": "net_label", "params": { "net": net },
                                   "position": position }),
                };
                s.symbols.push(serde_json::from_value(label).unwrap());
            }
        }
        let v = json!({
            "format_version": 24, "name": "test", "units": "si",
            "parts": [{ "id": "q", "library_id": "example-sic-1200v", "kind": "mosfet" },
                      { "id": "d", "library_id": diode, "kind": "diode" }],
            "thermal": { "type": "per_device", "t_ambient": 25.0, "devices": [] },
            "study": { "type": "circuit", "schematic": s, "junction_temperature": 25.0,
                       "analysis": { "t_stop": 1e-4, "h_max": 1e-7 } },
            "simulation": { "mode": "analytic" },
        });
        let p = Project::from_json(&v.to_string()).unwrap();
        simulate_circuit_project(&p, &Default::default(), &mut |_| Control::Continue)
            .map_err(|e| e.to_string())
            .unwrap()
    };
    for (diode, want, basis, free) in [
        (SCHOTTKY, 21.5, TurnOnBasis::NoRecovery, true),
        (
            "example-igbt-1200v-100a",
            32.5,
            TurnOnBasis::IncludesRecovery,
            false,
        ),
    ] {
        let r = run(diode);
        let (q, d) = (&r.devices[0], &r.devices[1]);
        // The window can hold one edge more or less than the periods.
        assert!(
            (q.switching / want - 1.0).abs() < 0.12,
            "{} {want}",
            q.switching
        );
        assert_eq!((q.turn_on, d.turn_on), (Some(basis), None));
        assert_eq!((q.recovery_free, d.recovery_free), (false, free));
        assert_eq!(d.reverse_recovery == 0.0, free);
        assert!(r.warnings.is_empty());
    }
}
