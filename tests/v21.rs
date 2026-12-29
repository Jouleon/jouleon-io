//! Format version 21: outputs of the controller for frequency, phase shift, state and thresholds with
//! comparators (jouleon/jouleon#425), the thyristor (#426) and the frequency response (#427).
//!
//! The expected values are closed forms, given at each test; the models themselves are checked in
//! `jouleon-core`. `tests/data/v20_inverter_leg.jouleon` is an example project of version 20.

use std::f64::consts::{PI, TAU};

use jouleon_core::circuit::{Complex, Control};
use jouleon_io::schematic::{pin_offsets, Schematic, SymbolData, SymbolKind};
use jouleon_io::{
    analyse_document_frequency, analyse_frequency, apply_edits, controller_signals, new_controller,
    new_frequency_analysis, new_loop_frequencies, simulate_circuit_document, tunable_controller,
    CircuitProjectRun, ControllerTemplate, Edit, FrequencyAnalysis, FrequencyNote, FrequencyRun,
    IoError, OutputKind, Project, ProjectDocument, Study, FORMAT_VERSION,
};
use serde_json::{json, Value};

const V20: &str = include_str!("data/v20_inverter_leg.jouleon");
const V20_NAMES: &str = include_str!("data/v20_controller_names.jouleon");
const BUCK: &str = include_str!("shared/examples/projects/controlled-buck.jouleon");
const HYSTERESIS: &str = include_str!("shared/examples/projects/hysteresis-buck.jouleon");
const CLLC: &str = include_str!("shared/examples/projects/cllc-frequency-control.jouleon");
const DAB: &str = include_str!("shared/examples/projects/dab-phase-control.jouleon");
const BRIDGE: &str = include_str!("shared/examples/projects/thyristor-bridge.jouleon");
const BRIDGE_3: &str =
    include_str!("shared/examples/projects/thyristor-bridge-three-phase.jouleon");

/// A part: name, kind, params and nets ("0": ground).
type Part<'a> = (&'a str, &'a str, Value, &'a [&'a str]);

/// A schematic of parts joined by net labels.
fn drawn(parts: &[Part]) -> Schematic {
    let mut s = Schematic::default();
    for (k, (name, kind, params, nets)) in parts.iter().enumerate() {
        let symbol: jouleon_io::schematic::Symbol = serde_json::from_value(json!({
            "name": name, "kind": kind, "params": params, "position": { "x": 20 * k, "y": 0 }
        }))
        .unwrap();
        let pins = symbol.pins();
        assert_eq!(pins.len(), nets.len(), "{name}");
        s.symbols.push(symbol);
        for (p, net) in pins.iter().zip(*nets) {
            let position = json!({ "x": p.x, "y": p.y });
            let label = match *net {
                "0" => json!({ "name": "", "kind": "ground", "position": position }),
                net => json!({ "name": "", "kind": "net_label", "params": { "net": net },
                               "position": position }),
            };
            s.symbols.push(serde_json::from_value(label).unwrap());
        }
    }
    s
}

fn dc(value: f64) -> Value {
    json!({ "waveform": { "Dc": { "value": value } } })
}

fn document(schematic: &Schematic, analysis: Value) -> ProjectDocument {
    let v = json!({
        "format_version": FORMAT_VERSION, "name": "test", "units": "si", "parts": [],
        "thermal": { "type": "per_device", "t_ambient": 25.0, "devices": [] },
        "study": { "type": "circuit", "schematic": schematic, "analysis": analysis },
        "simulation": { "mode": "analytic" },
    });
    ProjectDocument::from_json(&v.to_string()).unwrap()
}

fn simulate(doc: &ProjectDocument) -> Result<CircuitProjectRun, String> {
    simulate_circuit_document(doc, &mut |_| Control::Continue).map_err(|e| e.to_string())
}

fn frequency(doc: &ProjectDocument, a: Value) -> Result<FrequencyRun, String> {
    let a: FrequencyAnalysis = serde_json::from_value(a).unwrap();
    analyse_frequency(&doc.project, &doc.components, &a, &mut |_| {
        Control::Continue
    })
    .map_err(|e| e.to_string())
}

fn edit(doc: &ProjectDocument, edits: &[(&str, Value)]) -> Result<ProjectDocument, IoError> {
    let edits: Vec<Edit> = (edits.iter())
        .map(|(p, v)| serde_json::from_value(json!({ "parameter": p, "value": v })).unwrap())
        .collect();
    let library = jouleon_library::Library::default();
    apply_edits(doc, &edits, &library).map(|o| o.document)
}

/// `f` on the project as JSON.
fn changed(doc: &ProjectDocument, f: impl FnOnce(&mut Value)) -> ProjectDocument {
    let mut v: Value = serde_json::from_str(&doc.to_json().unwrap()).unwrap();
    f(&mut v);
    ProjectDocument::from_json(&v.to_string()).unwrap()
}

fn close(got: f64, want: f64, tolerance: f64) {
    assert!(
        (got / want - 1.0).abs() < tolerance,
        "{got} instead of {want}"
    );
}

fn mean(r: &CircuitProjectRun, signal: &str) -> f64 {
    let y = r.run.signal(signal).unwrap().0;
    let (a, b) = (r.run.window_start, r.run.window_end);
    r.run.waveforms.integrate(&y, None, a, b) / (b - a)
}

fn study(doc: &ProjectDocument) -> (&Schematic, &jouleon_io::CircuitAnalysis) {
    match &doc.project.study {
        Study::Circuit {
            schematic,
            analysis,
            ..
        } => (schematic, analysis),
        _ => panic!("no own circuit"),
    }
}

// --- Controller ----------------------------------------------------------------------------------

/// The current ripple ΔI is the band, so f = (V_in − V_out − v_on)·(V_out + v_on)/(L·ΔI·V_in) with the drop
/// v_on = R_DS(on)·I at both switches (4 mΩ at 25 °C, 10 A: 0.04 V; the junction is 15 to 30 K warmer).
#[test]
fn hysteresis_buck_has_the_frequency_of_its_band() {
    let doc = ProjectDocument::from_json(HYSTERESIS).unwrap();
    let r = simulate(&doc).unwrap();
    let t = r.run.controller.as_ref().unwrap();
    // Turn-ons before the load step at 1 ms, after 0.5 ms to settle.
    let on = &t.outputs[0].values;
    let edges: Vec<f64> = (1..on.len())
        .filter(|&k| on[k] > on[k - 1] && (0.5e-3..1e-3).contains(&t.times[k]))
        .map(|k| t.times[k])
        .collect();
    let f = (edges.len() - 1) as f64 / (edges[edges.len() - 1] - edges[0]);
    let v_on = 0.004 * 1.15 * 10.0;
    let want = (48.0 - 12.0 - v_on) * (12.0 + v_on) / (4.7e-6 * 8.0 * 48.0);
    close(f, want, 0.01);
    // Every switching instant is a comparator, not a sample.
    let at_sample = (1..on.len()).filter(|&k| on[k] != on[k - 1] && t.events[k].is_none());
    assert_eq!(
        at_sample
            .filter(|&k| t.times[k] > 1e-4 && t.times[k] < 1e-3)
            .count(),
        0
    );
    // Back at 12 V after the step from 10 to 20 A; thresholds in A.
    close(t.inputs[0].values.last().copied().unwrap(), 12.0, 0.01);
    assert_eq!(t.outputs[1].unit, "A");
    assert_eq!(t.outputs[1].name, "i_max");
}

/// The dual active bridge transfers P = V₁·n·V₂·φ·(1 − φ/π)/(2π·f·L) with φ = 2π·shift, n = 2 and L = 60 µH
/// (R. De Doncker et al., IEEE Trans. Ind. Appl. 27(1), 1991).
#[test]
fn dual_active_bridge_settles_at_the_phase_shift_of_its_power() {
    let doc = ProjectDocument::from_json(DAB).unwrap();
    let r = simulate(&doc).unwrap();
    let t = r.run.controller.as_ref().unwrap();
    let before = t.times.partition_point(|t| *t < 1.95e-3);
    close(t.inputs[0].values[before], 400.0, 1e-3);
    let shift = t.outputs[0].values[before];
    let phi = TAU * shift;
    let p = 800.0 * 2.0 * 400.0 * phi * (1.0 - phi / PI) / (TAU * 100e3 * 60e-6);
    let losses = r.device_loss();
    // The load takes 6.4 kW before the step; the losses belong to 9.6 kW, so they are an upper limit.
    assert!(p > 6400.0 && p < 6400.0 + 1.5 * losses, "{p} W");
    close(*t.inputs[0].values.last().unwrap(), 400.0, 2e-3);
}

#[test]
fn cllc_converter_keeps_its_voltage_with_the_frequency() {
    let doc = ProjectDocument::from_json(CLLC).unwrap();
    let r = simulate(&doc).unwrap();
    let t = r.run.controller.as_ref().unwrap();
    assert_eq!(t.outputs[0].unit, "Hz");
    let step = t.times.partition_point(|t| *t < 1.24e-3);
    let v = &t.inputs[0].values;
    close(v[step], 380.0, 5e-3);
    close(*v.last().unwrap(), 380.0, 5e-3);
    // More load, from 1.25 to 2.5 ms, needs a lower frequency.
    let f = &t.outputs[0].values;
    let mean = |a: f64, b: f64| {
        let (a, b) = [a, b].map(|x| t.times.partition_point(|t| *t < x)).into();
        f[a..b].iter().sum::<f64>() / (b - a) as f64
    };
    let (light, heavy) = (mean(0.8e-3, 1.24e-3), mean(1.8e-3, 2.48e-3));
    assert!(heavy < light - 1e3, "{light} {heavy}");
}

/// With a constant frequency and phase shift the run is that without a controller.
#[test]
fn constant_outputs_give_the_open_loop_run() {
    let doc = ProjectDocument::from_json(DAB).unwrap();
    let short = changed(&doc, |v| {
        let a = &mut v["study"]["analysis"];
        a["t_stop"] = json!(1e-4);
        a["controller"]["outputs"] = json!([
            { "name": "shift", "kind": { "type": "phase", "min": 0.0, "max": 0.25 }, "initial": 0.0,
              "gates": ["S_c+", "S_c-", "S_d+", "S_d-"] },
            { "name": "duty", "gates": ["P_a+", "P_a-"], "initial": 0.5 },
            { "name": "f", "kind": { "type": "frequency", "min": 1e5, "max": 1e5 },
              "gates": ["P_a+", "P_a-", "P_b+", "P_b-", "S_c+", "S_c-", "S_d+", "S_d-"] }
        ]);
        a["controller"]["script"] =
            json!("fn control(m, p) { #{ shift: 0.0, duty: 0.5, f: 1e5 } }");
    });
    let open = changed(&short, |v| {
        v["study"]["analysis"]["controller"]["enabled"] = json!(false);
    });
    let (a, b) = (simulate(&short).unwrap(), simulate(&open).unwrap());
    let at_end = |r: &CircuitProjectRun, s: &str| *r.run.signal(s).unwrap().0.last().unwrap();
    for s in ["V(out) - V(out_n)", "I(T)"] {
        let (x, y) = (at_end(&a, s), at_end(&b, s));
        assert!((x - y).abs() < 1e-3 * y.abs().max(1.0), "{s}: {x} {y}");
    }
    // The trace has the order of the project, not that of the core (duty cycles first).
    let t = a.run.controller.unwrap();
    let names: Vec<_> = t
        .outputs
        .iter()
        .map(|o| (o.name.as_str(), o.values[0]))
        .collect();
    assert_eq!(names, [("shift", 0.0), ("duty", 0.5), ("f", 1e5)]);
}

/// The controller switches off when the junction is above 60 °C, so that it stays there.
#[test]
fn the_controller_reads_a_junction_temperature() {
    let doc = ProjectDocument::from_json(HYSTERESIS).unwrap();
    let signals = controller_signals(study(&doc).0);
    assert!(signals.contains(&"t(HS)".to_string()), "{signals:?}");
    let with = |over_time: bool| {
        changed(&doc, |v| {
            let a = &mut v["study"]["analysis"];
            a["t_stop"] = json!(2e-4);
            let c = &mut a["controller"];
            let inputs = c["inputs"].as_array_mut().unwrap();
            inputs.push(json!({ "name": "t_j", "signal": "T(HS)" }));
            if over_time {
                a["junction_over_time"] = json!({ "start": { "type": "temperature", "t": 80.0 } });
            }
        })
    };
    let e = simulate(&with(false)).unwrap_err();
    assert!(e.contains("junction temperatures over time"), "{e}");
    let r = simulate(&with(true)).unwrap();
    let t_j = &r.run.controller.as_ref().unwrap().inputs[2];
    assert_eq!((t_j.name.as_str(), t_j.unit.as_str()), ("t_j", "°C"));
    assert!((t_j.values[0] - 80.0).abs() < 2.0, "{}", t_j.values[0]);
    let wrong = edit(&doc, &[("controller.inputs", json!("t_j = t(L)"))]).unwrap_err();
    assert!(wrong.to_string().contains("library part"), "{wrong}");
}

#[test]
fn templates_connect_themselves() {
    let hysteresis = ProjectDocument::from_json(HYSTERESIS).unwrap();
    let dab = ProjectDocument::from_json(DAB).unwrap();
    let cllc = ProjectDocument::from_json(CLLC).unwrap();
    // The other templates fit any circuit of these.
    for doc in [&hysteresis, &dab, &cllc] {
        let s = study(doc).0;
        for t in ControllerTemplate::ALL {
            new_controller(s, t).validate().unwrap();
        }
    }
    let c = new_controller(study(&hysteresis).0, ControllerTemplate::Hysteresis);
    c.check(study(&hysteresis).0).unwrap();
    assert_eq!(c.outputs[0].gates, ["HS", "LS"]);
    assert_eq!(c.inputs[1].signal, "i(L)");
    let s = study(&cllc).0;
    let c = new_controller(s, ControllerTemplate::Frequency);
    c.check(s).unwrap();
    // The synchronous rectifiers follow their current.
    assert_eq!(c.outputs[0].gates, ["P_a+", "P_a-", "P_b+", "P_b-"]);
    let want = OutputKind::Frequency {
        min: 70e3,
        max: 280e3,
    };
    assert_eq!(c.outputs[0].kind, want);
    // The gates of the second bridge, found by their phase.
    let shifted = edit(
        &dab,
        &[
            ("S_c+.phase", json!(0.1)),
            ("S_c-.phase", json!(0.1)),
            ("S_d+.phase", json!(0.1)),
            ("S_d-.phase", json!(0.1)),
        ],
    )
    .unwrap();
    for doc in [&dab, &shifted] {
        let c = new_controller(study(doc).0, ControllerTemplate::Phase);
        c.check(study(doc).0).unwrap();
        assert_eq!(c.outputs[0].gates, ["S_c+", "S_c-", "S_d+", "S_d-"]);
    }
    // Only the templates with a duty cycle can be tuned, and no other script is replaced.
    let old = study(&hysteresis).1.controller.clone();
    assert!(tunable_controller(s, old, ControllerTemplate::Pi).is_err());
    assert!(tunable_controller(s, None, ControllerTemplate::Phase).is_err());
    assert_eq!(ControllerTemplate::Phase.tune_key(), None);
}

#[test]
fn outputs_and_comparators_as_text() {
    let doc = ProjectDocument::from_json(HYSTERESIS).unwrap();
    let value = |doc: &ProjectDocument, key: &str| {
        let p = jouleon_io::editable_parameters(&doc.project);
        let p = p.iter().find(|p| p.key == key).unwrap();
        serde_json::to_value(&p.value).unwrap()
    };
    let outputs = "on = state(HS + LS), i_max = level(), i_min = level()";
    assert_eq!(value(&doc, "controller.outputs"), json!(outputs));
    let comparators = "upper = i(L) > i_max, lower = i(L) < i_min";
    assert_eq!(value(&doc, "controller.comparators"), json!(comparators));
    // The same text gives the same project.
    let same = edit(
        &doc,
        &[
            ("controller.outputs", json!(outputs)),
            ("controller.comparators", json!(comparators)),
        ],
    )
    .unwrap();
    assert_eq!(same.project, doc.project);
    let other = "on = state(HS + LS), i_max = level(), i_min = level(), f = frequency(S_step, 250, 1000), ph = phase(S_step, -0.25, 0.5)";
    let peak = "upper = i(L) > i_max slope -20000, lower = i(L) < i_min, z = v(sw, out) <> 0.5";
    let new = edit(
        &doc,
        &[
            ("controller.outputs", json!(other)),
            ("controller.comparators", json!(peak)),
            ("controller.t_comparator", json!(5e-8)),
        ],
    )
    .unwrap();
    assert_eq!(value(&new, "controller.outputs"), json!(other));
    assert_eq!(value(&new, "controller.comparators"), json!(peak));
    let c = study(&new).1.controller.as_ref().unwrap();
    assert_eq!((c.comparators[0].slope, c.t_comparator), (-2e4, 5e-8));
    for (key, text, message) in [
        ("controller.outputs", "f = frequency(HS)", "lowest, highest"),
        (
            "controller.outputs",
            "on = state(HS)",
            "no output \"i_max\"",
        ),
        (
            "controller.comparators",
            "u = i(L) = 5",
            "signal > threshold",
        ),
        ("controller.comparators", "u = i(X) > 5", "no element \"X\""),
        (
            "controller.comparators",
            "u = i(L) > on",
            "of the kind level",
        ),
    ] {
        let e = edit(&doc, &[(key, json!(text))]).unwrap_err().to_string();
        assert!(e.contains(message), "{text}: {e}");
    }
}

// --- Thyristors ----------------------------------------------------------------------------------

/// Mean voltage of the load with V̂ = 325.27 V, α = 45°, L_s = 0.3 mH and a smooth current I_d:
/// (2·V̂/π)·cos α − (2/π)·ω·L_s·I_d − 2·(V_T0 + r_T·I_d) with the example part (0.85 V, 6 mΩ), which
/// dissipates V_T0·I_d/2 + r_T·I_d²/2 per thyristor (N. Mohan et al., Power Electronics, 3rd ed., ch. 6).
#[test]
fn single_phase_bridge_has_the_ideal_voltage_and_loss() {
    let doc = ProjectDocument::from_json(BRIDGE).unwrap();
    let r = simulate(&doc).unwrap();
    let i_d = mean(&r, "I(R_d)");
    let drop = 0.85 + 6e-3 * i_d;
    let v = 2.0 * 325.27 / PI * (PI / 4.0).cos() - 2.0 / PI * TAU * 50.0 * 3e-4 * i_d - 2.0 * drop;
    close(8.0 * i_d, v, 3e-3);
    assert_eq!(r.devices.len(), 4);
    for d in &r.devices {
        // The ripple of the current adds a few per mille.
        close(d.conduction, 0.5 * i_d * drop, 0.01);
        assert_eq!(d.t_j_max, Some(125.0));
    }
    // The current ends after the overlap, then the line voltage is negative until its next zero.
    assert_eq!(r.run.thyristors.len(), 4);
    for t in &r.run.thyristors {
        let h = t.hold_off.unwrap();
        assert!(
            (t.t_q, t.violations) == (1.5e-4, 0) && h > 7.2e-3 && h < 7.5e-3,
            "{t:?}"
        );
    }
}

/// One firing angle sets the bridge: V_d = (3·√3·V̂/π)·cos α − (3/π)·ω·L_s·I_d − 2·(V_T0 + r_T·I_d).
#[test]
fn three_phase_bridge_follows_one_firing_angle() {
    let doc = ProjectDocument::from_json(BRIDGE_3).unwrap();
    for alpha in [0.0, PI / 6.0, PI / 3.0] {
        let doc = edit(&doc, &[("T1.alpha", json!(alpha))]).unwrap();
        let r = simulate(&doc).unwrap();
        let i_d = mean(&r, "I(R_d)");
        let v_0 = 3.0 * 3f64.sqrt() * 325.27 / PI;
        let v =
            v_0 * f64::cos(alpha) - 3.0 / PI * TAU * 50.0 * 3e-4 * i_d - 2.0 * (0.85 + 6e-3 * i_d);
        close(10.0 * i_d, v, 3e-3);
    }
}

#[test]
fn an_inverter_too_close_to_its_limit_violates_the_turn_off_time() {
    // α = 170° with a source of −300 V in the d.c. circuit: 10° less the overlap are left to recover.
    let gate = |natural: f64| {
        json!({ "r_on": 5e-3, "r_off": 1e6, "v_t0": 1.0, "t_q": 6e-4,
                "firing": { "f_line": 50.0, "natural": natural, "alpha": 170.0_f64.to_radians(), "width": 0.2 } })
    };
    let sine = json!({ "waveform": { "Sine": { "offset": 0.0, "amplitude": 325.0, "f": 50.0, "phase": 0.0 } } });
    let s = drawn(&[
        ("V1", "voltage_source", sine, &["x", "0"]),
        ("L_s", "inductor", json!({ "l": 1e-4 }), &["x", "a"]),
        ("T1", "thyristor", gate(0.0), &["a", "p"]),
        ("T2", "thyristor", gate(0.0), &["m", "0"]),
        ("T3", "thyristor", gate(PI), &["0", "p"]),
        ("T4", "thyristor", gate(PI), &["m", "a"]),
        ("I1", "current_source", dc(10.0), &["p", "m"]),
    ]);
    let a = json!({ "mode": "periodic_shooting", "t_stop": 0.02, "h_max": 2e-6, "period": 0.02 });
    // A constant current needs a path before the first pulse.
    let mut s = s;
    let r = drawn(&[("R1", "resistor", json!({ "r": 100.0 }), &["p", "m"])]);
    for mut y in r.symbols {
        y.position.y += 20;
        s.symbols.push(y);
    }
    let r = simulate(&document(&s, a)).unwrap();
    // cos α − cos(α + µ) = 2·ω·L_s·I_d/V̂ and hold-off (π − α − µ)/ω, less the time in
    // which the line voltage falls from the drop of the other thyristor (1.05 V) to 0.
    let alpha = 170.0_f64.to_radians();
    let end = (alpha.cos() - 2.0 * TAU * 50.0 * 1e-4 * 10.0 / 325.0).acos();
    for t in &r.run.thyristors {
        let h = t.hold_off.unwrap();
        assert!(
            (h - (PI - end - 1.05 / 325.0) / (TAU * 50.0)).abs() < 5e-6,
            "{h}"
        );
        assert_eq!(t.violations, 1);
    }
}

#[test]
fn thyristor_symbol_keeps_its_rules() {
    assert_eq!(pin_offsets(SymbolKind::Thyristor)[0].name, "anode");
    let doc = ProjectDocument::from_json(BRIDGE).unwrap();
    let s = study(&doc).0;
    // From the circuit and back: the angles come out in one.
    let n = s.to_circuit().unwrap();
    let again = Schematic::from_circuit(&n.circuit, "")
        .unwrap()
        .to_circuit()
        .unwrap();
    let kind = |c: &jouleon_core::circuit::Circuit| {
        c.elements
            .iter()
            .find(|e| e.name == "T3")
            .unwrap()
            .gate()
            .cloned()
            .unwrap()
    };
    let (a, b) = (kind(&n.circuit), kind(&again.circuit));
    assert!((a.phase - b.phase).abs() < 1e-12 && (a.phase - 0.625).abs() < 1e-12);
    // Followers show their own angle alone, and a chain is refused.
    let keys = |name: &str| {
        let y = s.symbols.iter().find(|y| y.name == name).unwrap();
        jouleon_io::schematic::symbol_parameters(y)
    };
    assert_eq!(keys("T1"), ["r_off", "natural", "f_line", "alpha", "width"]);
    assert_eq!(keys("T2"), ["r_off", "natural"]);
    let chain = |name: &str| {
        let mut s = s.clone();
        for y in &mut s.symbols {
            if let SymbolData::Thyristor { firing, .. } = &mut y.data {
                if y.name == "T3" {
                    firing.follows = Some(name.into());
                }
            }
        }
        s.validate()
            .iter()
            .any(|d| d.message.contains("firing angle follows"))
    };
    assert!(chain("T2") && chain("T3") && chain("L_d") && !chain("T1"));
    // Another part, and no part of another kind.
    let new = edit(&doc, &[("T1.part", json!("example-thyristor-1600v-300a"))]).unwrap();
    assert_eq!(
        new.project.parts[0].library_id,
        "example-thyristor-1600v-300a"
    );
    assert!(edit(&doc, &[("T1.part", json!("example-si-100v"))]).is_err());
    let e = jouleon_io::schematic::write_spice(&n.circuit, "bridge", None).unwrap_err();
    assert!(e.to_string().contains("no card"), "{e}");
}

/// The controller sets the firing angle: its phase shift is α/2π on top of the drawn angle.
#[test]
fn a_controller_sets_the_firing_angle() {
    let doc = ProjectDocument::from_json(BRIDGE).unwrap();
    let doc = edit(&doc, &[("T1.alpha", json!(0.0))]).unwrap();
    let doc = changed(&doc, |v| {
        let a = &mut v["study"]["analysis"];
        a["mode"] = json!("transient");
        a["t_stop"] = json!(0.2);
        a["controller"] = json!({
            "inputs": [{ "name": "i_d", "signal": "i(L_d)" }],
            "outputs": [{ "name": "shift", "kind": { "type": "phase", "min": 0.0, "max": 0.5 },
                          "gates": ["T1", "T2", "T3", "T4"], "initial": 0.125 }],
            "script": "fn control(m, p) { 0.125 }",
        });
    });
    let r = simulate(&doc).unwrap();
    let open = simulate(&ProjectDocument::from_json(BRIDGE).unwrap()).unwrap();
    // τ = 12.5 ms: settled after 0.18 s.
    close(mean(&r, "I(R_d)"), mean(&open, "I(R_d)"), 1e-3);
}

// --- Frequency response --------------------------------------------------------------------------

fn jw(f: f64) -> Complex {
    Complex::new(0.0, TAU * f)
}

fn same(got: Complex, want: Complex, tolerance: f64) {
    let e = (got + want * Complex::new(-1.0, 0.0)).abs() / want.abs();
    assert!(e < tolerance, "{got:?} instead of {want:?}");
}

/// V_s − R–L–C–R filter: G = Z/(R_s + jωL + Z) with Z = R ∥ 1/(jωC).
#[test]
fn filter_matches_its_closed_form() {
    let s = drawn(&[
        ("V1", "voltage_source", dc(5.0), &["a", "0"]),
        ("R1", "resistor", json!({ "r": 0.2 }), &["a", "b"]),
        ("L1", "inductor", json!({ "l": 1e-5 }), &["b", "out"]),
        ("C1", "capacitor", json!({ "c": 4.7e-6 }), &["out", "0"]),
        ("R2", "resistor", json!({ "r": 8.0 }), &["out", "0"]),
    ]);
    let doc = document(&s, json!({ "t_stop": 1e-3, "h_max": 1e-6 }));
    let z = |f: f64| (Complex::new(1.0 / 8.0, 0.0) + jw(f) * 4.7e-6).recip();
    let total = |f: f64| Complex::new(0.2, 0.0) + jw(f) * 1e-5 + z(f);
    let base = json!({ "f_min": 100.0, "f_max": 1e6, "points": 41 });
    let with = |q: Value| {
        let mut a = base.clone();
        a["quantity"] = q;
        frequency(&doc, a).unwrap()
    };
    let r = with(
        json!({ "type": "response", "input": { "type": "source", "symbol": "V1" },
                         "outputs": ["v(out)", "i(L1)"] }),
    );
    assert_eq!(
        (r.curves[0].unit.as_str(), r.curves[1].unit.as_str()),
        ("1", "S")
    );
    assert!(r.notes.is_empty());
    let (z_in, z_out) = (
        with(json!({ "type": "input_impedance", "source": "V1" })),
        with(json!({ "type": "output_impedance", "at": "v(out)" })),
    );
    for (k, &f) in r.f.iter().enumerate() {
        same(r.curves[0].values[k], z(f) * total(f).recip(), 1e-6);
        same(z_in.curves[0].values[k], total(f), 1e-6);
        let supply = Complex::new(0.2, 0.0) + jw(f) * 1e-5;
        same(
            z_out.curves[0].values[k],
            (z(f).recip() + supply.recip()).recip(),
            1e-6,
        );
    }
    // −180° above the resonance, without a jump, and −40 dB per decade.
    let (db, phase) = (r.curves[0].db(), r.curves[0].phase_deg());
    assert!(phase.windows(2).all(|w| (w[1] - w[0]).abs() < 90.0));
    assert!((phase[40] + 180.0).abs() < 2.0, "{}", phase[40]);
    assert!((db[40] - db[30] + 40.0).abs() < 0.6);
    let csv = r.to_csv();
    assert!(
        csv.starts_with("\"f (Hz)\",\"v(out) (dB)\",\"v(out) (phase °)\",\"i(L1) (dB re 1 S)\"")
    );
    assert_eq!(csv.lines().count(), 42);
}

/// Control to output of the ideal buck far below f_sw: V_in/(1 + jωL/R + (jω)²LC), here up to f_sw/20.
#[test]
fn buck_control_to_output_and_its_loop_gain() {
    let gate = |complementary: bool| {
        json!({ "r_on": 1e-3, "r_off": 1e9,
                "gate": { "f_sw": 2e5, "duty": 0.25, "phase": 0.0, "t_dead": 0.0, "complementary": complementary } })
    };
    let s = drawn(&[
        ("V1", "voltage_source", dc(48.0), &["in", "0"]),
        ("S1", "switch", gate(false), &["in", "sw"]),
        ("S2", "switch", gate(true), &["sw", "0"]),
        (
            "L1",
            "inductor",
            json!({ "l": 2.2e-5, "i0": 10.0 }),
            &["sw", "out"],
        ),
        (
            "C1",
            "capacitor",
            json!({ "c": 1e-4, "v0": 12.0 }),
            &["out", "0"],
        ),
        ("R1", "resistor", json!({ "r": 1.2 }), &["out", "0"]),
    ]);
    // Integral controller, one sample per period, one period of delay.
    let (k_i, t_s) = (40.0, 5e-6);
    let doc = document(
        &s,
        json!({ "t_stop": 3e-3, "h_max": 2.5e-7, "controller": {
            "inputs": [{ "name": "v_out", "signal": "v(out)" }],
            "outputs": [{ "name": "duty", "gates": ["S1", "S2"], "initial": 0.25 }],
            "parameters": [{ "name": "ki", "value": k_i }],
            "script": "fn init(p) { #{ i: 0.25 } }\nfn control(m, p) { this.i = clamp(this.i + p.ki * p.t_s * (12.0 - m.v_out), 0.0, 0.9); this.i }"
        }}),
    );
    let plant = |f: f64| {
        let w = jw(f);
        (Complex::ONE + w * (2.2e-5 / 1.2) + w * w * (2.2e-5 * 1e-4)).recip() * 48.0
    };
    let a = json!({ "f_min": 100.0, "f_max": 1e4, "points": 21, "quantity": { "type": "response",
        "input": { "type": "duty", "gates": ["S1", "S2"] }, "outputs": ["v(out)"] } });
    let r = frequency(&doc, a).unwrap();
    assert_eq!(r.curves[0].unit, "V");
    assert_eq!(r.notes, [FrequencyNote::ControllerIgnored]);
    for (k, &f) in r.f.iter().enumerate() {
        same(r.curves[0].values[k], plant(f), 0.02);
    }

    // L = K_i·T_s/(1 − z⁻¹)·z⁻¹·e^(−jω·D·T_s)·G: the falling edge follows the start of the period by D·T_s.
    let a = json!({ "f_min": 200.0, "f_max": 5e3, "points": 10, "quantity": { "type": "loop_gain",
        "output": "duty", "amplitude": 0.002 } });
    let r = frequency(&doc, a).unwrap();
    let delay = |f: f64, t: f64| {
        let x = -TAU * f * t;
        Complex::new(x.cos(), x.sin())
    };
    for (k, &f) in r.f.iter().enumerate() {
        let z1 = delay(f, t_s);
        let integral = (Complex::ONE + z1 * Complex::new(-1.0, 0.0)).recip() * (k_i * t_s);
        let want = integral * z1 * delay(f, 0.25 * t_s) * plant(f);
        same(r.curves[0].values[k], want, 0.03);
    }
    let m = r.margins.unwrap();
    assert!(m.phase_margin_deg.unwrap() > 60.0, "{m:?}");
    assert!(m.gain_margin.unwrap() > 1.0, "{m:?}");
}

#[test]
fn frequency_settings_are_checked() {
    let doc = ProjectDocument::from_json(HYSTERESIS).unwrap();
    let a = |q: Value| json!({ "f_min": 100.0, "f_max": 1e4, "points": 5, "quantity": q });
    for (q, message) in [
        (
            json!({ "type": "loop_gain", "output": "on", "amplitude": 0.1 }),
            "no output \"on\"",
        ),
        (
            json!({ "type": "loop_gain", "output": "i_max", "amplitude": 0.0 }),
            "amplitude > 0",
        ),
        (
            json!({ "type": "input_impedance", "source": "L" }),
            "no voltage source",
        ),
        (
            json!({ "type": "output_impedance", "at": "i(L)" }),
            "needs two nets",
        ),
        (
            json!({ "type": "response", "input": { "type": "duty", "gates": ["L"] }, "outputs": ["v(out)"] }),
            "not a switch",
        ),
        (
            json!({ "type": "response", "input": { "type": "source", "symbol": "HS" }, "outputs": ["v(out)"] }),
            "not a voltage or current source",
        ),
        (
            json!({ "type": "response", "input": { "type": "source", "symbol": "V_in" }, "outputs": ["v(x)"] }),
            "no net label",
        ),
        (
            json!({ "type": "response", "input": { "type": "source", "symbol": "V_in" }, "outputs": [] }),
            "at least one output",
        ),
    ] {
        let e = frequency(&doc, a(q)).unwrap_err();
        assert!(e.contains(message), "{e}");
    }
    let mut bad = a(json!({ "type": "input_impedance", "source": "V_in" }));
    bad["f_max"] = json!(50.0);
    assert!(frequency(&doc, bad).unwrap_err().contains("f_min < f_max"));
    let hot = changed(&ProjectDocument::from_json(BUCK).unwrap(), |v| {
        v["study"]["analysis"]["controller"]["inputs"][1]["signal"] = json!("t(HS)");
    });
    let q = json!({ "type": "loop_gain", "output": "duty", "amplitude": 0.002 });
    let e = frequency(&hot, a(q)).unwrap_err();
    assert!(e.contains("fixed junction temperatures"), "{e}");
    let none = analyse_document_frequency(&doc, None, &mut |_| Control::Continue).unwrap_err();
    assert!(none.to_string().contains("frequency_response"), "{none}");
}

/// The proposal runs as it is, with the on-state values of the library parts at their temperature.
#[test]
fn proposed_settings_run() {
    // The load step with 500 Hz would make the period 2 ms: that switch stays (almost) open.
    let doc = ProjectDocument::from_json(HYSTERESIS).unwrap();
    let doc = changed(&doc, |v| {
        let s = v["study"]["schematic"]["symbols"].as_array_mut().unwrap();
        let step = s.iter_mut().find(|y| y["name"] == "S_step").unwrap();
        step["params"]["gate"]["f_sw"] = json!(2e5);
        step["params"]["gate"]["duty"] = json!(1e-3);
    });
    let a = new_frequency_analysis(study(&doc).0);
    assert_eq!((a.f_min, a.f_max), (200.0, 9e4));
    let doc = changed(&doc, |v| {
        v["study"]["analysis"]["frequency_response"] = serde_json::to_value(&a).unwrap();
    });
    assert_eq!(study(&doc).1.frequency_response.as_ref(), Some(&a));
    let r = analyse_document_frequency(&doc, None, &mut |_| Control::Continue).unwrap();
    // V_in at low frequencies, less the loss in the switches (r/R = 0.4 %) and the slope of their drop.
    close(r.curves[0].values[0].abs(), 48.0, 0.01);
}

/// A switch that steps the load makes the loop gain useless: the result says so and has no margins.
#[test]
fn a_slow_switch_is_named() {
    let doc = ProjectDocument::from_json(BUCK).unwrap();
    let a = json!({ "f_min": 1e3, "f_max": 5e4, "points": 8, "quantity": { "type": "loop_gain",
        "output": "duty", "amplitude": 0.002 } });
    let r = frequency(&doc, a).unwrap();
    let slow = FrequencyNote::SlowSwitch {
        name: "S_step".into(),
        f_sw: 250.0,
    };
    assert_eq!(r.notes[0], slow);
    assert!(matches!(r.notes[1], FrequencyNote::NotSettled { .. }));
    assert_eq!(r.margins, None);
}

// --- File format ---------------------------------------------------------------------------------

#[test]
fn a_stored_v20_file_opens_and_is_written_as_the_current_version() {
    let p = Project::from_json(V20).unwrap();
    let text = p.to_json().unwrap();
    assert!(text.contains(&format!("\"format_version\": {FORMAT_VERSION},")));
    assert_eq!(Project::from_json(&text).unwrap(), p);
    let current = V20.replacen("\"format_version\": 20,", "\"format_version\": 23,", 1);
    assert_eq!(Project::from_json(&current).unwrap(), p);
}

/// Version 21 gave `event`, `comparators` and `t_comparator` a meaning. A controller of an older file may use
/// them for an input and for parameters, and it still calculates with its own values.
#[test]
fn a_v20_controller_keeps_names_that_version_21_uses() {
    let run = |text: &str| {
        let doc = ProjectDocument::from_json(text).unwrap();
        let again = ProjectDocument::from_json(&doc.to_json().unwrap()).unwrap();
        assert_eq!(study(&again), study(&doc));
        simulate(&doc).unwrap()
    };
    // The same file with other names.
    let plain = (V20_NAMES.replace("event", "v_out"))
        .replace("t_comparator", "t_f")
        .replace("comparators", "kd");
    let (a, b) = (run(V20_NAMES), run(&plain));
    let duty = |r: &CircuitProjectRun| r.run.controller.as_ref().unwrap().outputs[0].values.clone();
    assert!(duty(&a).len() > 40);
    assert_eq!(duty(&a), duty(&b));

    // The value of Jouleon goes first when a key means both.
    let doc = ProjectDocument::from_json(V20_NAMES).unwrap();
    let t_f = study(&doc)
        .1
        .controller
        .as_ref()
        .unwrap()
        .parameters
        .clone();
    let doc = edit(&doc, &[("controller.t_comparator", json!(1e-7))]).unwrap();
    let c = study(&doc).1.controller.as_ref().unwrap();
    assert_eq!((c.t_comparator, &c.parameters), (1e-7, &t_f));

    // With a comparator the name is taken.
    let mut c = study(&ProjectDocument::from_json(HYSTERESIS).unwrap())
        .1
        .controller
        .clone()
        .unwrap();
    c.inputs[0].name = "event".into();
    let e = c.validate().unwrap_err().to_string();
    assert!(e.contains("\"event\": this name is taken"), "{e}");
}

/// A loop gain ends below half the sampling frequency: the proposal does, and another range is refused before
/// the simulation.
#[test]
fn proposed_frequencies_of_a_loop_gain() {
    // 140 kHz, sampled with 50 kHz.
    let doc = ProjectDocument::from_json(CLLC).unwrap();
    let (s, a) = study(&doc);
    let c = a.controller.as_ref().unwrap();
    assert_eq!(c.t_sample, Some(2e-5));
    let loops = new_loop_frequencies(s, c);
    close(loops.f_max, 0.45 * 5e4, 1e-9);
    assert!(loops.f_min < 1e3 && new_frequency_analysis(s).f_max > 6e4);
    let q = json!({ "f_min": 1e3, "f_max": 6e4, "points": 5, "quantity": {
        "type": "loop_gain", "output": c.outputs[0].name, "amplitude": 100.0 } });
    let e = frequency(&doc, q).unwrap_err();
    assert!(e.contains("below half the sampling frequency"), "{e}");
}

/// The proposal for a rectifier: the common firing angle of all thyristors to the current of the load.
#[test]
fn proposed_settings_of_a_thyristor_bridge() {
    let doc = ProjectDocument::from_json(BRIDGE).unwrap();
    let a = new_frequency_analysis(study(&doc).0);
    let want = json!({ "type": "response", "outputs": ["i(L_d)"], "input": {
        "type": "phase", "gates": ["T1", "T4", "T3", "T2"], "sampling": "natural" } });
    assert_eq!(serde_json::to_value(&a.quantity).unwrap(), want);
    let doc = changed(&doc, |v| {
        v["study"]["analysis"]["frequency_response"] = serde_json::to_value(&a).unwrap();
    });
    let r = analyse_document_frequency(&doc, None, &mut |_| Control::Continue).unwrap();
    // V_d = (2/π)·V̂·cos α − (2·ω·L_s/π)·I_d − 2·V_T0 − 2·r_T·I_d; so dI_d/dα = −(2/π)·V̂·sin α/(R + …).
    // Per period of the line: times 2π, at a frequency far below R/(2π·L) = 13 Hz.
    let (v, alpha, l_s) = (325.27, std::f64::consts::FRAC_PI_4, 3e-4);
    let r_c = 2.0 * std::f64::consts::TAU * 50.0 * l_s / std::f64::consts::PI;
    let want = 4.0 * v * alpha.sin() / (8.0 + r_c + 2.0 * 0.006);
    close(r.curves[0].values[0].abs(), want, 0.02);
}

#[test]
fn version_21_keys_are_rejected_in_older_versions() {
    let rejected = |doc: &ProjectDocument, what: &str| {
        let text = doc.to_json().unwrap();
        let old = text.replacen("\"format_version\": 23,", "\"format_version\": 20,", 1);
        assert_ne!(old, text);
        match ProjectDocument::from_json(&old).unwrap_err() {
            IoError::Invalid(m) => {
                assert!(m.contains(what) && m.contains("added in version 21"), "{m}")
            }
            e => panic!("{e}"),
        }
    };
    rejected(
        &ProjectDocument::from_json(HYSTERESIS).unwrap(),
        "controller outputs",
    );
    rejected(
        &ProjectDocument::from_json(BRIDGE).unwrap(),
        "\"thyristor\"",
    );
    let doc = ProjectDocument::from_json(V20).unwrap();
    let a = json!({ "f_min": 1.0, "f_max": 10.0, "quantity": { "type": "input_impedance", "source": "V" } });
    let with = changed(&doc, |v| v["study"]["analysis"]["frequency_response"] = a);
    rejected(&with, "frequency_response");
}

#[test]
fn examples_are_canonical() {
    for text in [HYSTERESIS, CLLC, DAB, BRIDGE, BRIDGE_3] {
        let doc = ProjectDocument::from_json(text).unwrap();
        assert_eq!(doc.to_json().unwrap(), text);
        assert!(study(&doc).0.validate().is_empty());
    }
}
