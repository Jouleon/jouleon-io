//! Format version 24: a resistor heats the thermal network drawn in the schematic (`device_heat` of a resistor)
//! and follows its temperature (`tc`, `t_ref`), jouleon/jouleon#474.
//!
//! The expected values are hand calculations: P = V²/R, T = T_a + R_th·P. The model itself is checked in
//! `jouleon-core` (`tests/resistor_heat.rs`). `tests/data/v23_inverter_leg_temperature.jouleon` is the example
//! of this name as it was in version 23.

use jouleon_core::circuit::Control;
use jouleon_io::schematic::{Schematic, Severity};
use jouleon_io::{
    analyse_frequency, controller_signals, evaluate_mission, heating_end_time,
    parse_load_profile_csv_for, simulate_circuit_project, simulate_schematic_at, sweep_project,
    CircuitProjectRun, IoError, Project, ProjectDocument, ProjectSweep, Study, SweepPointResult,
    FORMAT_VERSION,
};
use serde_json::{json, Value};

const V23: &str = include_str!("data/v23_inverter_leg_temperature.jouleon");

/// A part: name, kind, params, library part and nets ("0": ground).
type Part<'a> = (&'a str, &'a str, Value, Option<&'a str>, &'a [&'a str]);

/// A schematic of parts joined by net labels.
fn drawn(parts: &[Part]) -> Schematic {
    let mut s = Schematic::default();
    for (k, (name, kind, params, part, nets)) in parts.iter().enumerate() {
        let mut symbol = json!({ "name": name, "kind": kind, "params": params,
                                 "position": { "x": 20 * k, "y": 0 } });
        if params.is_null() {
            symbol.as_object_mut().unwrap().remove("params");
        }
        if let Some(p) = part {
            symbol["part"] = json!(p);
        }
        let symbol: jouleon_io::schematic::Symbol = serde_json::from_value(symbol).unwrap();
        let pins = symbol.pins();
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

fn heat(device: &str) -> Value {
    json!({ "device": device })
}

/// `V1` across `R1` (10 Ω at 25 °C), which sits on 5 K/W to ambient, with `c_th` (J/K) at its body.
fn heater(tc: f64, c_th: Option<f64>) -> Vec<Part<'static>> {
    let mut parts: Vec<Part> = vec![
        ("V1", "voltage_source", dc(10.0), None, &["a", "0"]),
        (
            "R1",
            "resistor",
            json!({ "r": 10.0, "tc": tc }),
            None,
            &["a", "0"],
        ),
        ("H1", "device_heat", heat("R1"), None, &["body"]),
        (
            "Rth1",
            "thermal_resistor",
            json!({ "r_th": 5.0 }),
            None,
            &["body", "air"],
        ),
        ("TA1", "thermal_ambient", Value::Null, None, &["air"]),
    ];
    if let Some(c) = c_th {
        parts.push((
            "Cth1",
            "thermal_capacitor",
            json!({ "c_th": c }),
            None,
            &["body", "air"],
        ));
    }
    parts
}

fn project(parts: &[Part], analysis: Value) -> Project {
    let library = json!({ "id": "p1", "library_id": "example-si-100v", "kind": "mosfet" });
    let v = json!({
        "format_version": FORMAT_VERSION, "name": "test", "units": "si", "parts": [library],
        "thermal": { "type": "per_device", "t_ambient": 25.0, "devices": [] },
        "study": { "type": "circuit", "schematic": drawn(parts), "analysis": analysis },
        "simulation": { "mode": "analytic" },
    });
    Project::from_json(&v.to_string()).unwrap()
}

fn simulate(p: &Project) -> Result<CircuitProjectRun, String> {
    simulate_circuit_project(p, &Default::default(), &mut |_| Control::Continue)
        .map_err(|e| e.to_string())
}

fn near(got: f64, want: f64, tolerance: f64) {
    assert!((got - want).abs() < tolerance, "{got} instead of {want}");
}

fn short() -> Value {
    json!({ "t_stop": 1e-3, "h_max": 1e-5 })
}

/// The temperature of `R1` at the end for 10 V: θ·(1 + α·θ) = 5 K/W · 10 W.
fn warm(tc: f64) -> f64 {
    if tc == 0.0 {
        return 75.0;
    }
    25.0 + (-1.0 + (1.0 + 4.0 * tc * 50.0).sqrt()) / (2.0 * tc)
}

#[test]
fn the_resistor_heats_the_drawn_network() {
    for tc in [0.0, 0.004] {
        let r = simulate(&project(&heater(tc, None), short())).unwrap();
        let theta = warm(tc) - 25.0;
        assert!(r.devices.is_empty());
        let [x] = &r.resistors[..] else {
            panic!("{:?}", r.resistors)
        };
        assert_eq!((x.name.as_str(), x.symbol), ("R1", 3));
        near(x.t, 25.0 + theta, 1e-3);
        near(x.p, theta / 5.0, 1e-3);
        near(x.r, 10.0 * (1.0 + tc * theta), 1e-3);
        assert_eq!(x.t_peak, None);
        // The node of its body, and the power balance: the loss of the resistor is that of its element.
        assert_eq!((r.device_loss(), r.t_ambient), (0.0, Some(25.0)));
        // (The iteration of the temperatures ends within 1e-3 K.)
        near(r.thermal_nodes[0].t, x.t, 1e-3);
        near(r.p_sources, x.p, 1e-3);
        let e = r.run.element_power.iter().find(|e| e.element == "R1");
        near(e.unwrap().p, x.p, 1e-3);
    }
}

/// τ = 5 K/W · 2 J/K = 10 s, after one τ 25 + 50·(1 − 1/e).
#[test]
fn the_body_warms_up() {
    let analysis = json!({ "t_stop": 10.0, "h_max": 0.02, "junction_over_time": {} });
    let p = project(&heater(0.0, Some(2.0)), analysis);
    let r = simulate(&p).unwrap();
    let want = 25.0 + 50.0 * (1.0 - (-1.0f64).exp());
    let (t, _) = r.run.signal("T(R1)").unwrap();
    near(t[0], 25.0, 1e-9);
    near(*t.last().unwrap(), want, 0.02);
    near(r.resistors[0].t_peak.unwrap(), want, 0.02);
    let (w, _) = r.run.signal("P(R1)").unwrap();
    near(*w.last().unwrap(), 10.0, 1e-6);

    // The schematic alone, without project, gives the same course, from an ambient temperature of 35 °C.
    let Study::Circuit {
        schematic,
        analysis,
        ..
    } = &p.study
    else {
        unreachable!()
    };
    let mut analysis = analysis.clone();
    analysis.junction_over_time = None;
    let run =
        simulate_schematic_at(schematic, &analysis, 35.0, &mut |_| Control::Continue).unwrap();
    let (t, _) = run.signal("T(R1)").unwrap();
    near(t[0], 35.0, 1e-9);
    near(*t.last().unwrap(), want + 10.0, 0.02);
    // The proposed end time is that of the network, not of the circuit.
    let end = heating_end_time(schematic).unwrap();
    assert!((30.0..=100.0).contains(&end), "{end} s");
}

/// 1 mΩ-range MOSFET and 10 Ω on one heat sink of 2 K/W: the sink carries both losses.
#[test]
fn a_resistor_and_a_semiconductor_share_a_heat_sink() {
    let on = json!({ "r_on": 0.004, "r_off": 1e7, "gate": { "f_sw": 1e4, "duty": 0.5, "phase": 0.0,
                     "t_dead": 0.0, "complementary": false } });
    let parts: Vec<Part> = vec![
        ("V1", "voltage_source", dc(20.0), None, &["a", "0"]),
        ("M1", "mosfet", on, Some("p1"), &["a", "b"]),
        ("R1", "resistor", json!({ "r": 10.0 }), None, &["b", "0"]),
        ("H1", "device_heat", heat("M1"), None, &["sink"]),
        ("H2", "device_heat", heat("R1"), None, &["body"]),
        (
            "Rth1",
            "thermal_resistor",
            json!({ "r_th": 1.0 }),
            None,
            &["body", "sink"],
        ),
        (
            "Rth2",
            "thermal_resistor",
            json!({ "r_th": 2.0 }),
            None,
            &["sink", "air"],
        ),
        ("TA1", "thermal_ambient", Value::Null, None, &["air"]),
    ];
    let r = simulate(&project(&parts, short())).unwrap();
    let (m, x) = (&r.devices[0], &r.resistors[0]);
    assert_eq!((m.name.as_str(), x.name.as_str()), ("M1", "R1"));
    // Half the time 20²/10 = 40 W, less the drop of the switch.
    near(x.p, 20.0, 0.05);
    assert!(m.total() > 0.0 && r.device_loss() == m.total());
    let sink = 25.0 + 2.0 * (x.p + m.total());
    near(x.t, sink + x.p, 0.01);
    near(m.t_j, sink + 0.5 * m.total(), 0.01);
}

/// 10 V, then 20 V: 75 °C and 25 + 5·40 = 225 °C.
#[test]
fn a_load_profile_with_a_resistor_alone() {
    let mut p = project(&heater(0.0, Some(0.02)), short());
    let csv = "time [s];V1.value [V]\n0;10\n2;20\n4;20\n";
    let mut profile = parse_load_profile_csv_for(csv, &p).unwrap();
    profile.h_max = Some(5e-3);
    p.load_profile = Some(profile);
    let m = evaluate_mission(&p.into()).unwrap();
    assert_eq!(m.devices, ["R1"]);
    let at = |t: f64| m.result.time.iter().position(|x| *x > t - 1e-6).unwrap();
    near(m.result.t_j[0][at(1.99)], 75.0, 0.05);
    near(m.result.t_j[0][at(4.0)], 225.0, 0.05);
}

/// The current follows R(T) at every operating point: θ·(1 + α·θ) = 5·V²/10.
#[test]
fn a_load_profile_with_a_changing_resistance() {
    let end = |tc: f64, v: f64| 25.0 + (-1.0 + (1.0 + 2.0 * tc * v * v).sqrt()) / (2.0 * tc);
    near(end(0.004, 14.0), 100.31, 0.01);
    near(end(-0.01, 5.0), 39.65, 0.01);
    for (tc, v) in [(0.004, [14.0, 10.0, 6.0]), (-0.01, [5.0, 3.0, 4.0])] {
        let mut p = project(&heater(tc, Some(0.02)), short());
        let csv = format!(
            "time [s];V1.value [V]\n0;{}\n3;{}\n6;{}\n9;{2}\n",
            v[0], v[1], v[2]
        );
        let mut profile = parse_load_profile_csv_for(&csv, &p).unwrap();
        profile.h_max = Some(5e-3);
        p.load_profile = Some(profile);
        let m = evaluate_mission(&p.into()).unwrap();
        let at = |t: f64| m.result.time.iter().position(|x| *x > t - 1e-6).unwrap();
        for (t, v) in [2.99, 5.99, 9.0].into_iter().zip(v) {
            near(m.result.t_j[0][at(t)], end(tc, v), 0.1);
        }
    }
}

/// The course over time ends at the same temperature, with the loss there.
#[test]
fn the_body_warms_up_with_a_changing_resistance() {
    let analysis = json!({ "t_stop": 100.0, "h_max": 0.2, "junction_over_time": {} });
    let r = simulate(&project(&heater(0.004, Some(2.0)), analysis)).unwrap();
    let last = |name: &str| *r.run.signal(name).unwrap().0.last().unwrap();
    near(last("T(R1)"), warm(0.004), 0.05);
    near(last("P(R1)"), 100.0 / (10.0 * 1.170_82), 0.01);
}

/// Z_in = R(T) + jωL at the temperature of the operating point, 10·(1 + 0.004·42.705) = 11.708 Ω.
#[test]
fn the_frequency_response_uses_the_warm_resistance() {
    let l = 1e-3;
    let mut parts = heater(0.004, None);
    parts[1].4 = &["b", "0"];
    parts.push(("L1", "inductor", json!({ "l": l }), None, &["a", "b"]));
    let p = project(
        &parts,
        json!({ "t_stop": 1e-2, "h_max": 1e-5, "dc_start": true }),
    );
    let a = json!({ "f_min": 100.0, "f_max": 1e4, "points": 3,
                    "quantity": { "type": "input_impedance", "source": "V1" } });
    let a = serde_json::from_value(a).unwrap();
    let r = analyse_frequency(&p, &Default::default(), &a, &mut |_| Control::Continue).unwrap();
    for (f, z) in r.f.iter().zip(&r.curves[0].values) {
        near(z.re, 11.708, 0.01);
        let x = std::f64::consts::TAU * f * l;
        near(z.im, x, 0.01 + 1e-3 * x);
    }
}

/// A thermostat: the controller switches R1 off above 50 °C. Without it the body would reach 75 °C.
#[test]
fn a_controller_keeps_the_temperature() {
    let mut parts = heater(0.0, Some(2e-3));
    parts[1].4 = &["b", "0"];
    let gate = json!({ "r_on": 1e-3, "r_off": 1e7, "gate": { "f_sw": 1e3, "duty": 0.5, "phase": 0.0,
                       "t_dead": 0.0, "complementary": false } });
    parts.push(("S1", "switch", gate, None, &["a", "b"]));
    let analysis = json!({ "t_stop": 0.06, "h_max": 2e-5, "junction_over_time": {}, "controller": {
        "inputs": [{ "name": "temp", "signal": "t(R1)" }],
        "outputs": [{ "name": "duty", "gates": ["S1"], "initial": 1.0 }],
        "script": "fn control(m, p) { if m.temp > 50.0 { 0.0 } else { 1.0 } }" } });
    let r = simulate(&project(&parts, analysis)).unwrap();
    let (t, _) = r.run.signal("T(R1)").unwrap();
    let late = t.len() / 2;
    let (low, high) =
        (t[late..].iter()).fold((f64::MAX, 0.0f64), |(a, b), x| (a.min(*x), b.max(*x)));
    // At 50 °C the body warms and cools by 5 W/2 mJ/K = 2.5 K/ms, and the controller answers within two periods.
    assert!(high > 50.0 && high < 55.1, "{high}");
    assert!(low < 50.0 && low > 44.9, "{low}");
}

#[test]
fn a_sweep_has_the_loss_and_the_temperature_of_the_resistor() {
    let p = project(&heater(0.0, None), short());
    let sweep = ProjectSweep::circuit_values("V1", "value", vec![10.0, 20.0]);
    let r = sweep_project(&p.into(), &sweep, &mut |_| Control::Continue).unwrap();
    for (point, want) in r.points.iter().zip([75.0, 225.0]) {
        let value = |key: &str| {
            let k = r.outputs.iter().position(|o| o.key == key).unwrap();
            point.values[k].unwrap()
        };
        near(value("t:R1"), want, 1e-6);
        near(value("loss:R1"), (want - 25.0) / 5.0, 1e-6);
        match &point.result {
            Some(SweepPointResult::Circuit(c)) => assert_eq!(c.resistors.len(), 1),
            x => panic!("{x:?}"),
        }
    }
}

#[test]
fn a_sweep_with_a_changing_resistance() {
    let p = project(&heater(0.004, None), short());
    let sweep = ProjectSweep::circuit_values("V1", "value", vec![10.0]);
    let r = sweep_project(&p.into(), &sweep, &mut |_| Control::Continue).unwrap();
    for (key, want) in [("t:R1", 67.705), ("loss:R1", 8.541)] {
        let k = r.outputs.iter().position(|o| o.key == key).unwrap();
        near(r.points[0].values[k].unwrap(), want, 2e-3);
    }
}

#[test]
fn a_controller_reads_the_temperature() {
    let s = drawn(&heater(0.0, Some(2.0)));
    let names = controller_signals(&s);
    assert!(
        names.iter().any(|n| format!("{n:?}").contains("t(R1)")),
        "{names:?}"
    );
}

#[test]
fn wrong_networks_are_errors() {
    let message = |parts: &[Part]| simulate(&project(parts, short())).unwrap_err();
    // No path to ambient.
    let mut p = heater(0.0, None);
    p.truncate(3);
    let e = message(&p);
    assert!(e.contains("H1") || e.contains("ambient"), "{e}");
    // No such part.
    let mut p = heater(0.0, None);
    p[2].2 = heat("R9");
    let e = message(&p);
    assert!(e.contains("no semiconductor or resistor \"R9\""), "{e}");
    // The body at a given temperature.
    let mut p = heater(0.0, None);
    p[2].4 = &["air"];
    let e = message(&p);
    assert!(e.contains("a resistor cannot sit"), "{e}");
    // Not a number: refused in the file already; an impossible reference temperature in the schematic.
    let mut p = heater(0.0, None);
    p[1].2 = json!({ "r": 10.0, "tc": 0.004, "t_ref": -300.0 });
    let e = message(&p);
    assert!(e.contains("t_ref"), "{e}");
    // 2.5 A through R(T) with more gain than the network carries away: 2.5²·10·5·0.004 > 1.
    let mut p = heater(0.004, None);
    p[0] = ("I1", "current_source", dc(2.5), None, &["0", "a"]);
    let e = message(&p);
    assert!(e.contains("runaway"), "{e}");

    // A coefficient without temperature has no effect, which the editor says.
    let mut p = heater(0.004, None);
    p.truncate(2);
    let d = drawn(&p).validate();
    assert!(
        d.iter()
            .any(|d| d.severity == Severity::Warning && d.message.contains("no effect")),
        "{d:?}"
    );
}

// --- File format -------------------------------------------------------------------------------

#[test]
fn a_stored_v23_file_opens_and_is_written_as_the_current_version() {
    let p = Project::from_json(V23).unwrap();
    let text = p.to_json().unwrap();
    assert!(text.contains(&format!("\"format_version\": {FORMAT_VERSION},")));
    assert_eq!(Project::from_json(&text).unwrap(), p);
    let current = V23.replacen("\"format_version\": 23,", "\"format_version\": 24,", 1);
    assert_eq!(Project::from_json(&current).unwrap(), p);
    // A resistor without coefficient is written as before.
    assert!(!text.contains("\"tc\"") && !text.contains("\"t_ref\""));
}

#[test]
fn version_24_keys_are_rejected_in_older_versions() {
    let rejected = |p: &Project, what: &str| {
        let text = p.to_json().unwrap();
        assert_eq!(&Project::from_json(&text).unwrap(), p);
        let old = text.replacen("\"format_version\": 24,", "\"format_version\": 23,", 1);
        match Project::from_json(&old).unwrap_err() {
            IoError::Invalid(m) => {
                assert!(m.contains(what) && m.contains("added in version 24"), "{m}")
            }
            e => panic!("{e}"),
        }
    };
    rejected(&project(&heater(0.0, None), short()), "device_heat");
    let mut alone = heater(0.004, None);
    alone.truncate(2);
    rejected(&project(&alone, short()), "\"tc\"");
    let doc: ProjectDocument = project(&heater(0.004, None), short()).into();
    assert_eq!(
        ProjectDocument::from_json(&doc.to_json().unwrap()).unwrap(),
        doc
    );
}
