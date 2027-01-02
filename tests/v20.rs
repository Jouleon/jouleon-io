//! Format version 20: inductors that saturate and capacitors whose capacitance depends on the voltage
//! (jouleon/jouleon#423, #424), a thermal network in the schematic (#422), junction temperatures over
//! time and the load profile of an own circuit (#421).
//!
//! The expected values are hand calculations; the models themselves are checked in `jouleon-core`.
//! `tests/data/v19_radiated.jouleon` is `v18_radiated.jouleon` with the current of a loop from the
//! schematic.

use jouleon_core::circuit::Control;
use jouleon_core::losses::AirGap;
use jouleon_io::emc::{analyse_project_emission, EmcSettings, EmissionNote};
use jouleon_io::schematic::{inductor_from_core, CapacitorBias, Saturation, Schematic, SymbolData};
use jouleon_io::{
    apply_edits, evaluate_mission, heating_end_time, load_profile_csv_for, parse_load_profile_csv,
    parse_load_profile_csv_for, simulate_circuit_project, simulate_schematic_at,
    CircuitAnalysisMode, CircuitProjectRun, CircuitRun, Edit, IoError, JunctionStart, Project,
    ProjectDocument, Study, ThermalSetup, FORMAT_VERSION,
};
use serde_json::{json, Value};

const V19: &str = include_str!("data/v19_radiated.jouleon");
const HALF_BRIDGE: &str = include_str!("data/v16_emc_half_bridge.jouleon");

/// A part: name, kind, params, library part and nets ("0": ground, "": open).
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
        assert_eq!(pins.len(), nets.len(), "{name}");
        s.symbols.push(symbol);
        for (p, net) in pins.iter().zip(*nets) {
            let position = json!({ "x": p.x, "y": p.y });
            let label = match *net {
                "" => continue,
                "0" => json!({ "name": "", "kind": "ground", "position": position }),
                net => json!({ "name": "", "kind": "net_label", "params": { "net": net },
                               "position": position }),
            };
            s.symbols.push(serde_json::from_value(label).unwrap());
        }
    }
    s
}

/// Two placements of the generic 100 V MOSFET: R_DS(on) = 4 mΩ at 25 °C, +0.7 %/K,
/// Z_th,jc = 0.15 K/W (0.2 ms) + 0.35 K/W (5 ms).
fn project(schematic: &Schematic, analysis: Value) -> Project {
    let part = |id: &str| json!({ "id": id, "library_id": "example-si-100v", "kind": "mosfet" });
    let v = json!({
        "format_version": 24, "name": "test", "units": "si", "parts": [part("p1"), part("p2")],
        "thermal": { "type": "per_device", "t_ambient": 25.0, "devices": [] },
        "study": { "type": "circuit", "schematic": schematic, "analysis": analysis },
        "simulation": { "mode": "analytic" },
    });
    Project::from_json(&v.to_string()).unwrap()
}

fn simulate(p: &Project) -> Result<CircuitProjectRun, String> {
    simulate_circuit_project(p, &Default::default(), &mut |_| Control::Continue)
        .map_err(|e| e.to_string())
}

fn close(got: f64, want: f64, tolerance: f64) {
    assert!(
        (got / want - 1.0).abs() < tolerance,
        "{got} instead of {want}"
    );
}

fn dc(value: f64) -> Value {
    json!({ "waveform": { "Dc": { "value": value } } })
}

fn last(r: &CircuitProjectRun, signal: &str) -> f64 {
    *r.run.signal(signal).unwrap().0.last().unwrap()
}

// --- Non-linear inductors and capacitors -------------------------------------------------------

/// 10 V for 25 µs give 250 µWb. With ψ(i) = L_min·i + (L − L_min)·i_k·tanh(i/i_k) and
/// i_k = i_sat/arcosh(1/√x), x = ((1 − drop)·L − L_min)/(L − L_min), that is a current far above the
/// 25 A of the linear inductor.
#[test]
fn a_voltage_pulse_drives_the_inductor_into_saturation() {
    let saturation = json!({ "type": "soft_knee", "i_sat": 20.0, "drop": 0.2, "l_min": 2e-6 });
    let inductor = json!({ "l": 1e-5, "i0": 0.0, "saturation": saturation });
    let s = drawn(&[
        ("V1", "voltage_source", dc(10.0), None, &["a", "0"]),
        ("L1", "inductor", inductor, None, &["a", "0"]),
    ]);
    let r = simulate(&project(&s, json!({ "t_stop": 2.5e-5, "h_max": 1e-7 }))).unwrap();
    let i = last(&r, "I(L1)");
    let x: f64 = (0.8 * 1e-5 - 2e-6) / 8e-6;
    let i_k = 20.0 / (1.0 / x.sqrt()).acosh();
    let psi = 2e-6 * i + 8e-6 * i_k * (i / i_k).tanh();
    close(psi, 250e-6, 1e-3);
    assert!(i > 28.0, "{i} A");
}

/// 1 A into 22 µF with C(v)/C falling linearly from 1 to 0.8 at 6 V and to 0.5 at 12 V: the charge at
/// 12 V is C·(6·0.9 + 6·0.65) V.
#[test]
fn a_current_charges_the_ceramic_capacitor() {
    let bias =
        json!({ "type": "derating", "v": [0.0, 6.0, 12.0, 25.0], "ratio": [1.0, 0.8, 0.5, 0.2] });
    let capacitor = json!({ "c": 2.2e-5, "v0": 0.0, "bias": bias });
    let s = drawn(&[
        ("I1", "current_source", dc(1.0), None, &["0", "a"]),
        ("C1", "capacitor", capacitor, None, &["a", "0"]),
    ]);
    let t = 2.2e-5 * 9.3;
    let r = simulate(&project(&s, json!({ "t_stop": t, "h_max": 1e-6 }))).unwrap();
    close(last(&r, "V(a)"), 12.0, 1e-3);
}

/// The core loss sees the flux of the saturating inductor: B̂ = ψ/(N·A_e), not L·i/(N·A_e).
#[test]
fn the_flux_density_of_a_passive_part_follows_the_characteristic() {
    let run = |saturation: Value| {
        let mut l = json!({ "l": 1e-5, "i0": 0.0 });
        if !saturation.is_null() {
            l["saturation"] = saturation;
        }
        let sine = json!({ "waveform": { "Sine": { "offset": 0.0, "amplitude": 30.0, "f": 1e5,
                                                   "phase": 0.0 } } });
        let s = drawn(&[
            ("I1", "current_source", sine, None, &["0", "a"]),
            ("L1", "inductor", l, None, &["a", "0"]),
            ("R1", "resistor", json!({ "r": 1e4 }), None, &["a", "0"]),
        ]);
        let passives = json!([
            { "symbol": "L1", "type": "inductor", "v_e": 5e-6, "a_e": 1e-4, "turns": 10,
              "core": { "type": "steinmetz", "k": 1.0, "alpha": 1.5, "beta": 2.5 },
              "winding": { "r_dc_20": 0.02, "alpha_t": 0.0 }, "thermal": { "r_th": 5.0 } }]);
        let analysis =
            json!({ "t_stop": 2e-5, "h_max": 5e-8, "period": 1e-5, "passives": passives });
        let r = simulate(&project(&s, analysis)).unwrap();
        let x = r.passives[0].clone();
        (x.b_max.unwrap(), x.core)
    };
    let (b, core) = run(Value::Null);
    close(b, 1e-5 * 30.0 / 1e-3, 2e-3);
    // ψ = 150 µWb at 15 A and half the slope above: 225 µWb at 30 A.
    let flux = json!({ "type": "flux", "i": [0.0, 15.0, 30.0], "psi": [0.0, 1.5e-4, 2.25e-4] });
    let (b, saturated) = run(flux);
    close(b, 0.225, 2e-3);
    assert!(saturated < core, "{saturated} W, {core} W");
}

/// The EMC analysis is linear: it takes the part at its mean operating point and says so. For a
/// characteristic that is a straight line it gives the levels of the linear part.
#[test]
fn the_emc_analysis_linearises_the_parts() {
    let linear = Project::from_json(HALF_BRIDGE).unwrap();
    let mut p = linear.clone();
    let Study::Circuit { schematic, .. } = &mut p.study else {
        unreachable!()
    };
    let mut names = Vec::new();
    for s in &mut schematic.symbols {
        if let SymbolData::Capacitor { bias, .. } = &mut s.data {
            names.push(s.name.clone());
            *bias = Some(CapacitorBias::Derating {
                v: vec![0.0, 1000.0],
                ratio: vec![1.0, 1.0],
            });
        }
    }
    assert!(!names.is_empty());
    // Ideal switches, which are quick.
    let emc = EmcSettings {
        limits: vec!["cispr11-group1-class-a".into()],
        ..EmcSettings::default()
    };
    let run =
        |p: &Project| analyse_project_emission(p, Some(&emc), &mut |_| Control::Continue).unwrap();
    let (a, b) = (run(&linear), run(&p));
    let note = |n: &EmissionNote| match n {
        EmissionNote::LinearizedParts { parts } => Some(parts.clone()),
        _ => None,
    };
    assert_eq!(a.notes.iter().find_map(note), None);
    assert_eq!(b.notes.iter().find_map(note), Some(names));
    let levels = |x: &jouleon_io::emc::EmissionAnalysis| x.disturbance.clone();
    let (a, b) = (levels(&a), levels(&b));
    let text = |x| serde_json::to_value(x).unwrap();
    compare(&text(&a), &text(&b));
}

/// Numbers of two results within 0.01 %, or 0.01 around zero (dB).
fn compare(a: &Value, b: &Value) {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            assert!((x - y).abs() <= 1e-2 + 1e-4 * x.abs(), "{x} != {y}");
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len());
            x.iter().zip(y).for_each(|(x, y)| compare(x, y));
        }
        (Value::Object(x), Value::Object(y)) => {
            x.iter().zip(y).for_each(|((_, x), (_, y))| compare(x, y));
        }
        _ => assert_eq!(a, b),
    }
}

/// The toroid of the library (l_e and A_e from its data) with 20 turns: without current
/// L = N²·μ0·μ_r·A_e/l_e; far above saturation the flux density is that of air plus B_sat.
#[test]
fn an_inductor_from_core_material_turns_and_gap() {
    let core = jouleon_library::find_magnetic_core("example-toroid").unwrap();
    let ferrite = jouleon_library::find_magnetic_material("example-ferrite").unwrap();
    let (g, mu_r) = (&core.geometry, ferrite.mu_r.unwrap());
    let mu_0 = 4e-7 * std::f64::consts::PI;
    let no_gap = AirGap {
        l_g: 0.0,
        fringing: false,
    };
    let make = |core: &str, material: &str, i: f64| {
        inductor_from_core(core, material, 20, &no_gap, 25.0, i)
    };
    let x = make("example-toroid", "example-ferrite", 200.0).unwrap();
    close(x.l, 400.0 * mu_0 * mu_r * g.a_e / g.l_e, 1e-6);
    let psi = x.saturation.flux(x.l).unwrap().value(200.0);
    let b_sat = ferrite.design_material().unwrap().b_sat_at(25.0).unwrap();
    close(
        psi / (20.0 * g.a_e),
        b_sat + mu_0 * 20.0 * 200.0 / g.l_e,
        1e-3,
    );
    // The powder core has its own curve.
    let powder = make("example-toroid", "example-powder", 20.0).unwrap();
    assert!(matches!(
        powder.saturation,
        Saturation::Core { turns: 20, .. }
    ));
    for (core, material) in [
        ("nothing", "example-ferrite"),
        ("example-toroid", "nothing"),
    ] {
        let e = make(core, material, 20.0).unwrap_err().to_string();
        assert!(
            e.contains("unknown magnetic") && e.contains("nothing"),
            "{e}"
        );
    }
}

// --- Thermal network ---------------------------------------------------------------------------

/// Two MOSFETs as ideal synchronous rectifiers, so that they conduct all the time: 40 A and 60 A from
/// source to drain (6.4 W and 14.4 W at 25 °C).
fn two_switches() -> Vec<Part<'static>> {
    let mosfet = || {
        json!({ "r_on": 0.004, "r_off": 1e9,
                "gate": { "f_sw": 1e4, "duty": 0.5, "phase": 0.0, "t_dead": 0.0,
                          "complementary": false },
                "synchronous_rectifier": true })
    };
    vec![
        ("I1", "current_source", dc(40.0), None, &["0", "a"]),
        ("M1", "mosfet", mosfet(), Some("p1"), &["0", "a"]),
        ("I2", "current_source", dc(60.0), None, &["0", "b"]),
        ("M2", "mosfet", mosfet(), Some("p2"), &["0", "b"]),
    ]
}

fn r_th(r: f64) -> Value {
    json!({ "r_th": r })
}

fn heat(device: &str, at: &str) -> Value {
    json!({ "device": device, "at": at })
}

fn short() -> Value {
    json!({ "t_stop": 2e-4, "h_max": 1e-6 })
}

fn shared(p: &mut Project, c_case: &[(&str, f64)]) {
    p.thermal = serde_json::from_value(json!({
        "type": "shared_heatsink", "t_ambient": 25.0, "r_sink_ambient": 1.0,
        "devices": c_case.iter().map(|(part, r)| json!({ "part": part, "r_case_sink": r }))
                         .collect::<Vec<_>>(),
    }))
    .unwrap();
}

/// Both switches on a heat sink of 1 K/W, each through 0.3 K/W.
fn with_drawn_sink() -> Vec<Part<'static>> {
    let mut parts = two_switches();
    parts.extend([
        ("Q1", "device_heat", heat("M1", "case"), None, &["c1"][..]),
        ("Q2", "device_heat", heat("M2", "case"), None, &["c2"]),
        ("Rt1", "thermal_resistor", r_th(0.3), None, &["c1", "hs"]),
        ("Rt2", "thermal_resistor", r_th(0.3), None, &["hs", "c2"]),
        ("Rt3", "thermal_resistor", r_th(1.0), None, &["hs", "amb"]),
        ("TA", "thermal_ambient", Value::Null, None, &["amb"]),
    ]);
    parts
}

#[test]
fn a_drawn_heat_sink_gives_the_temperatures_of_the_built_in_one() {
    let mut built_in = project(&drawn(&two_switches()), short());
    shared(&mut built_in, &[("p1", 0.3), ("p2", 0.3)]);
    let a = simulate(&built_in).unwrap();
    let b = simulate(&project(&drawn(&with_drawn_sink()), short())).unwrap();
    for (x, y) in a.devices.iter().zip(&b.devices) {
        assert!((x.t_j - y.t_j).abs() < 1e-6, "{} != {}", x.t_j, y.t_j);
        // Closed form for the devices: P = I²·R(T_j), T_j = T_sink + 0.8 K/W·P.
        let i = if x.name == "M1" { 40.0 } else { 60.0 };
        close(
            x.total(),
            i * i * 0.004 * (1.0 + 0.007 * (x.t_j - 25.0)),
            1e-4,
        );
        close(x.t_j - a.t_sink.unwrap(), 0.8 * x.total(), 1e-4);
    }
    assert!(a.thermal_nodes.is_empty() && b.t_sink.is_none());
    let node = |name: &str| b.thermal_nodes.iter().find(|n| n.name == name).unwrap().t;
    assert!((node("hs") - a.t_sink.unwrap()).abs() < 1e-6);
    close(node("hs") - 25.0, b.device_loss(), 1e-6);
    close(node("c2") - node("hs"), 0.3 * b.devices[1].total(), 1e-6);
}

/// One switch on the drawn network, the other on the thermal setup of the project: both share nothing.
#[test]
fn drawn_network_and_thermal_setup_work_together() {
    let parts = with_drawn_sink();
    let without_second: Vec<Part> = (parts.into_iter())
        .filter(|p| p.0 != "Q2" && p.0 != "Rt2")
        .collect();
    let mut p = project(&drawn(&without_second), short());
    let e = simulate(&p).unwrap_err();
    assert!(e.contains("M2") && e.contains("no thermal entry"), "{e}");
    shared(&mut p, &[("p2", 0.5)]);
    let r = simulate(&p).unwrap();
    let (a, b) = (&r.devices[0], &r.devices[1]);
    close(a.t_j - 25.0, (0.5 + 0.3 + 1.0) * a.total(), 1e-4);
    close(b.t_j - 25.0, (0.5 + 0.5 + 1.0) * b.total(), 1e-4);
    close(r.t_sink.unwrap() - 25.0, b.total(), 1e-4);
}

/// Two chips that heat each other: 2 K/W and 3 K/W to a plate at 60 °C and 4 K/W between them; a heat
/// source of 5 W at the second one. With G = 1/2 + 1/4, H = 1/3 + 1/4 and g = 1/4:
/// θ1 = (H·P1 + g·(P2 + 5))/(G·H − g²), θ2 = (G·(P2 + 5) + g·P1)/(G·H − g²).
#[test]
fn two_chips_heat_each_other() {
    let mut parts = two_switches();
    parts.extend([
        (
            "Q1",
            "device_heat",
            heat("M1", "junction"),
            None,
            &["j1"][..],
        ),
        ("Q2", "device_heat", heat("M2", "junction"), None, &["j2"]),
        ("Rt1", "thermal_resistor", r_th(2.0), None, &["j1", "plate"]),
        ("Rt2", "thermal_resistor", r_th(3.0), None, &["j2", "plate"]),
        ("Rt3", "thermal_resistor", r_th(4.0), None, &["j1", "j2"]),
        (
            "P1",
            "heat_source",
            json!({ "p": 5.0 }),
            None,
            &["j2", "amb"],
        ),
        (
            "T1",
            "fixed_temperature",
            json!({ "t": 60.0 }),
            None,
            &["plate"],
        ),
    ]);
    let r = simulate(&project(&drawn(&parts), short())).unwrap();
    let (p1, p2) = (r.devices[0].total(), r.devices[1].total() + 5.0);
    let (g1, g2, g) = (0.75, 1.0 / 3.0 + 0.25, 0.25);
    let det = g1 * g2 - g * g;
    close(r.devices[0].t_j - 60.0, (g2 * p1 + g * p2) / det, 1e-4);
    close(r.devices[1].t_j - 60.0, (g1 * p2 + g * p1) / det, 1e-4);
}

/// Without a semiconductor: a heat source of 10 W over 2 K/W.
#[test]
fn a_network_without_semiconductor() {
    let s = drawn(&[
        ("V1", "voltage_source", dc(1.0), None, &["a", "0"]),
        ("R1", "resistor", json!({ "r": 1.0 }), None, &["a", "0"]),
        (
            "P1",
            "heat_source",
            json!({ "p": 10.0 }),
            None,
            &["n", "amb"],
        ),
        ("Rt1", "thermal_resistor", r_th(2.0), None, &["n", "amb"]),
        ("TA", "thermal_ambient", Value::Null, None, &["amb"]),
    ]);
    let r = simulate(&project(&s, short())).unwrap();
    assert_eq!(r.thermal_nodes.len(), 1);
    close(r.thermal_nodes[0].t, 45.0, 1e-9);
}

#[test]
fn wrong_thermal_networks_are_reported() {
    let message = |change: &dyn Fn(&mut Vec<Part<'static>>)| {
        let mut parts = with_drawn_sink();
        change(&mut parts);
        let s = drawn(&parts);
        s.to_circuit()
            .expect_err("the network is wrong")
            .to_string()
    };
    let at = |parts: &[Part], name: &str| parts.iter().position(|p| p.0 == name).unwrap();
    // No path to ambient.
    let e = message(&|p| {
        p.remove(at(p, "TA"));
        p.remove(at(p, "Rt3"));
    });
    assert!(e.contains("no path to ambient"), "{e}");
    // A thermal part at a net of the circuit, and at ground.
    let e = message(&|p| p.push(("Rt4", "thermal_resistor", r_th(1.0), None, &["hs", "a"])));
    assert!(
        e.contains("connects a thermal part with the circuit"),
        "{e}"
    );
    let e = message(&|p| p.push(("Rt4", "thermal_resistor", r_th(1.0), None, &["hs", "0"])));
    assert!(e.contains("a thermal net has no ground"), "{e}");
    // Heat of an unknown device and of one used twice.
    let e = message(&|p| p.push(("Q3", "device_heat", heat("M7", "case"), None, &["hs"])));
    assert!(e.contains("no semiconductor or resistor \"M7\""), "{e}");
    let e = message(&|p| p.push(("Q3", "device_heat", heat("M1", "case"), None, &["hs"])));
    assert!(e.contains("M1 is already used by"), "{e}");
    // Without library part.
    let e = message(&|p| {
        let k = at(p, "M1");
        p[k].3 = None;
    });
    assert!(e.contains("M1 needs a library part"), "{e}");
    // Two temperatures at one net, and values out of range.
    let e = message(&|p| {
        p.push((
            "T1",
            "fixed_temperature",
            json!({ "t": 40.0 }),
            None,
            &["amb"],
        ));
    });
    assert!(e.contains("another given temperature"), "{e}");
    let e = message(&|p| {
        p.push((
            "Ct",
            "thermal_capacitor",
            json!({ "c_th": 0.0 }),
            None,
            &["hs", "amb"],
        ))
    });
    assert!(e.contains("c_th = 0 J/K must be finite and > 0"), "{e}");
    // Two nets with the same temperature signal.
    let e = message(&|p| p.push(("hs", "probe", Value::Null, None, &["c1"])));
    assert!(
        e.contains("another net of the thermal network has the name"),
        "{e}"
    );
}

/// 10 W into 3 J/K with 2 K/W to ambient: τ = 6 s and T = 25 °C + 20 K·(1 − e^(−t/τ)). `end` is the net of
/// the second pins; "" leaves them open.
fn heated_plate(end: &'static str) -> Vec<Part<'static>> {
    let ends: &'static [&'static str] = match end {
        "" => &["n", ""],
        _ => &["n", "amb"],
    };
    vec![
        ("P1", "heat_source", json!({ "p": 10.0 }), None, ends),
        (
            "C1",
            "thermal_capacitor",
            json!({ "c_th": 3.0 }),
            None,
            ends,
        ),
        ("Rt1", "thermal_resistor", r_th(2.0), None, &["n", "amb"]),
        ("TA", "thermal_ambient", Value::Null, None, &["amb"]),
    ]
}

/// Largest distance in K of `T(n)` from `want`(t in s).
fn distance(run: &CircuitRun, want: impl Fn(f64) -> f64) -> f64 {
    let t = run.signal("T(n)").unwrap().0;
    assert_eq!(t.len(), run.waveforms.times.len());
    (run.waveforms.times.iter().zip(&t))
        .map(|(&x, t)| (t - want(x)).abs())
        .fold(0.0, f64::max)
}

/// The default steps of an electrical circuit (1 µs) are no obstacle for a run of 12 s.
#[test]
fn a_thermal_network_alone_heats_up() {
    let analysis = json!({ "t_stop": 12.0, "h_max": 1e-6 });
    let heating = |t: f64| 25.0 + 20.0 * (1.0 - (-t / 6.0).exp());
    for (end, open) in [("amb", 0), ("", 2)] {
        let s = drawn(&heated_plate(end));
        let warnings: Vec<_> = s.validate();
        assert_eq!(warnings.len(), open, "{warnings:?}");
        assert!(warnings.iter().all(|w| {
            w.severity == jouleon_io::schematic::Severity::Warning
                && w.message.contains("ref is open")
        }));
        let r = simulate(&project(&s, analysis.clone())).unwrap();
        assert!(distance(&r.run, heating) < 1e-9);
        assert_eq!(r.run.t_end, 12.0);
        close(r.thermal_nodes[0].t, 45.0, 1e-12);
        // The same without a project.
        let settings = serde_json::from_value(analysis.clone()).unwrap();
        let at = |t| simulate_schematic_at(&s, &settings, t, &mut |_| Control::Continue).unwrap();
        assert!(distance(&at(25.0), heating) < 1e-9);
        assert!(distance(&at(40.0), |t| heating(t) + 15.0) < 1e-9);
    }
}

/// Five times 6 s, and only for a network without semiconductor that has a heat capacity.
#[test]
fn the_end_time_of_a_thermal_network_alone() {
    let mut parts = heated_plate("amb");
    assert_eq!(heating_end_time(&drawn(&parts)), Some(50.0));
    parts[1].2 = json!({ "c_th": 2.0 });
    assert_eq!(heating_end_time(&drawn(&parts)), Some(20.0));
    parts.remove(1);
    assert_eq!(heating_end_time(&drawn(&parts)), None);
    assert_eq!(heating_end_time(&drawn(&with_drawn_sink())), None);
    assert_eq!(heating_end_time(&Schematic::default()), None);
    // Next to an electrical circuit such a run would need far too many steps.
    let mut parts = heated_plate("amb");
    parts.push(("R1", "resistor", json!({ "r": 1.0 }), None, &["a", "0"]));
    parts.push(("V1", "voltage_source", dc(1.0), None, &["a", "0"]));
    assert_eq!(heating_end_time(&drawn(&parts)), None);
}

/// 200 W out of 2 K/W would end 400 K below ambient, also if the run stops long before that.
#[test]
fn no_temperatures_below_absolute_zero() {
    let mut parts = heated_plate("amb");
    parts[0].2 = json!({ "p": -200.0 });
    let p = project(&drawn(&parts), json!({ "t_stop": 0.1, "h_max": 1e-6 }));
    let e = simulate(&p).unwrap_err().to_string();
    assert!(e.contains("-375 °C") && e.contains("absolute zero"), "{e}");
}

/// The start temperature counts without a semiconductor too, and a fixed junction temperature does not
/// matter. In the periodic steady state the temperature is constant.
#[test]
fn starts_and_analyses_of_a_thermal_network_alone() {
    let s = drawn(&heated_plate("amb"));
    let run = |analysis: Value, t_j: Option<f64>| {
        let mut p = project(&s, analysis);
        if let Study::Circuit {
            junction_temperature,
            ..
        } = &mut p.study
        {
            *junction_temperature = t_j;
        }
        simulate(&p).unwrap().run
    };
    let from = |start: Value| json!({ "t_stop": 12.0, "h_max": 1e-6, "junction_over_time": { "start": start } });
    let r = run(from(json!({ "type": "temperature", "t": 95.0 })), None);
    assert!(distance(&r, |t| 45.0 + 50.0 * (-t / 6.0).exp()) < 1e-9);
    let r = run(from(json!({ "type": "steady_state" })), None);
    assert!(distance(&r, |_| 45.0) < 1e-9);
    let r = run(from(json!({ "type": "ambient" })), Some(100.0));
    assert!(distance(&r, |t| 25.0 + 20.0 * (1.0 - (-t / 6.0).exp())) < 1e-9);
    let periodic =
        json!({ "mode": "periodic_shooting", "t_stop": 1.0, "h_max": 1e-6, "period": 1e-3 });
    let r = run(periodic, None);
    assert!(distance(&r, |_| 45.0) < 1e-9);
    assert_eq!((r.t_end, r.residual), (1e-3, Some(0.0)));
}

/// Next to a circuit without library parts the temperatures have the times of its waveforms.
#[test]
fn a_thermal_network_next_to_a_circuit() {
    let mut parts = heated_plate("amb");
    parts.extend([
        ("V1", "voltage_source", dc(1.0), None, &["a", "0"][..]),
        ("R1", "resistor", json!({ "r": 1.0 }), None, &["a", "0"]),
    ]);
    let r = simulate(&project(
        &drawn(&parts),
        json!({ "t_stop": 6.0, "h_max": 0.1 }),
    ))
    .unwrap();
    assert!(distance(&r.run, |t| 25.0 + 20.0 * (1.0 - (-t / 6.0).exp())) < 1e-9);
    close(last(&r, "V(a)"), 1.0, 1e-9);
}

/// A heat source between two nets takes from one what it gives to the other, e.g. a Peltier element:
/// 25 °C − 10 W · 1 K/W and 25 °C + 10 W · 2 K/W.
#[test]
fn a_heat_source_between_two_nets() {
    let s = drawn(&[
        (
            "P1",
            "heat_source",
            json!({ "p": 10.0 }),
            None,
            &["hot", "cold"],
        ),
        ("Rt1", "thermal_resistor", r_th(2.0), None, &["hot", "amb"]),
        ("Rt2", "thermal_resistor", r_th(1.0), None, &["cold", "amb"]),
        ("TA", "thermal_ambient", Value::Null, None, &["amb"]),
    ]);
    let r = simulate(&project(&s, short())).unwrap();
    let t = |name: &str| (r.thermal_nodes.iter().find(|n| n.name == name).unwrap()).t;
    close(t("hot"), 45.0, 1e-9);
    close(t("cold"), 15.0, 1e-9);
}

#[test]
fn wrong_second_pins_are_reported() {
    let message = |part: Part<'static>| {
        let mut parts = heated_plate("amb");
        parts.push(("Rt2", "thermal_resistor", r_th(1.0), None, &["m", "amb"]));
        parts.push(part);
        let e = drawn(&parts).to_circuit();
        e.expect_err("the network is wrong").to_string()
    };
    let c = || json!({ "c_th": 1.0 });
    let e = message(("C2", "thermal_capacitor", c(), None, &["n", "m"]));
    assert!(e.contains("C2: a heat capacity stores heat against"), "{e}");
    let e = message(("C2", "thermal_capacitor", c(), None, &["n", "n"]));
    assert!(e.contains("both pins are on the same thermal net"), "{e}");
    let e = message(("C2", "thermal_capacitor", c(), None, &["n", "0"]));
    assert!(e.contains("a thermal net has no ground"), "{e}");
    let e = message(("C2", "thermal_capacitor", c(), None, &["", "amb"]));
    assert!(e.contains("pin t"), "{e}");
    let p = json!({ "p": 1.0 });
    let e = message(("P2", "heat_source", p, None, &["n", "n"]));
    assert!(e.contains("both pins are on the same thermal net"), "{e}");
}

/// Names of the temperature signals are unique, and parts without effect are reported.
#[test]
fn names_and_parts_without_effect_in_the_thermal_network() {
    let mut parts = with_drawn_sink();
    parts.push(("Pa", "probe", Value::Null, None, &["amb"]));
    let c = json!({ "c_th": 1.0 });
    parts.push(("Ct", "thermal_capacitor", c, None, &["amb", ""]));
    let found = drawn(&parts).validate();
    for name in ["Pa", "Ct"] {
        let of = |d: &&jouleon_io::schematic::Diagnostic| d.message.contains(name);
        let d = found
            .iter()
            .filter(of)
            .find(|d| d.message.contains("no effect"));
        assert_eq!(
            d.unwrap().severity,
            jouleon_io::schematic::Severity::Warning
        );
    }
    // The name of the shared heat sink of the thermal setup is taken while a device sits on it.
    let mut parts = two_switches();
    parts.push((
        "P1",
        "heat_source",
        json!({ "p": 1.0 }),
        None,
        &["sink", "amb"],
    ));
    parts.push(("Rt", "thermal_resistor", r_th(1.0), None, &["sink", "amb"]));
    parts.push(("TA", "thermal_ambient", Value::Null, None, &["amb"]));
    let mut p = project(&drawn(&parts), short());
    shared(&mut p, &[("p1", 0.5), ("p2", 0.5)]);
    let e = simulate(&p).unwrap_err();
    assert!(e.contains("another name"), "{e}");
}

// --- Temperatures over time --------------------------------------------------------------------

/// The transient of `parts` with temperatures over time.
fn over_time(parts: &[Part], t_stop: f64, settings: Value) -> Project {
    let analysis = json!({ "t_stop": t_stop, "h_max": t_stop / 1e3, "period": t_stop / 10.0,
                           "junction_over_time": settings });
    project(&drawn(parts), analysis)
}

/// The on-state resistance stays that of 25 °C during the run, so the loss is I²·R and the temperature
/// follows Z_th,jc, on a plate at the ambient temperature: T_j = 25 °C + P·Σ R·(1 − e^(−t/τ)).
#[test]
fn a_constant_loss_gives_the_step_response() {
    let mut parts = two_switches();
    parts.extend([
        ("Q1", "device_heat", heat("M1", "case"), None, &["amb"][..]),
        ("Q2", "device_heat", heat("M2", "case"), None, &["amb"]),
        ("TA", "thermal_ambient", Value::Null, None, &["amb"]),
    ]);
    let p = over_time(&parts, 3e-3, json!({ "update_interval": 3e-3 }));
    let r = simulate(&p).unwrap();
    let (t_j, unit) = r.run.signal("T(M2)").unwrap();
    let (loss, watt) = r.run.signal("P(M2)").unwrap();
    assert_eq!((unit.as_str(), watt.as_str()), ("°C", "W"));
    let times = &r.run.waveforms.times;
    assert_eq!((t_j.len(), loss.len()), (times.len(), times.len()));
    let p2 = 60.0 * 60.0 * 0.004;
    let z = |t: f64| 0.15 * (1.0 - (-t / 2e-4).exp()) + 0.35 * (1.0 - (-t / 5e-3).exp());
    for (t, x) in times.iter().zip(&t_j) {
        assert!((x - 25.0 - p2 * z(*t)).abs() < 2e-2, "{x} °C at {t} s");
    }
    close(*loss.last().unwrap(), p2, 1e-3);
    let d = &r.devices[1];
    let peak = d.t_j_peak.unwrap();
    assert!((peak - t_j.last().unwrap()).abs() < 1e-9 && d.t_j < peak);
}

/// From the steady state nothing changes, from ambient the temperatures reach it. The slowest time
/// constant, of the heat sink of 0.005 J/K with the chips on it, is about 50 ms.
#[test]
fn the_start_temperatures() {
    let mut parts = with_drawn_sink();
    parts.push((
        "Ct",
        "thermal_capacitor",
        json!({ "c_th": 0.005 }),
        None,
        &["hs", "amb"],
    ));
    let run = |start: Value, t_stop: f64| {
        let settings = json!({ "update_interval": 1e-3, "start": start });
        simulate(&over_time(&parts, t_stop, settings)).unwrap()
    };
    let steady = simulate(&project(&drawn(&parts), short())).unwrap();
    let r = run(json!({ "type": "steady_state" }), 5e-3);
    for (a, b) in steady.devices.iter().zip(&r.devices) {
        assert!((a.t_j - b.t_j).abs() < 0.01, "{} != {}", a.t_j, b.t_j);
    }
    let r = run(json!({ "type": "ambient" }), 0.8);
    let (t, _) = r.run.signal("T(M1)").unwrap();
    assert!((t[0] - 25.0).abs() < 1e-9);
    let (end, want) = (t.last().unwrap(), steady.devices[0].t_j);
    assert!((end - want).abs() < 0.05, "{end} != {want}");
    let (hs, _) = r.run.signal("T(hs)").unwrap();
    let want = steady
        .thermal_nodes
        .iter()
        .find(|n| n.name == "hs")
        .unwrap();
    assert!((hs.last().unwrap() - want.t).abs() < 0.05);
    let r = run(json!({ "type": "temperature", "t": 80.0 }), 5e-3);
    assert_eq!(r.run.signal("T(M2) ").unwrap().0[0], 80.0);
    // The setting reads back.
    let p = over_time(&parts, 1e-3, json!({ "start": { "type": "steady_state" } }));
    let Study::Circuit { analysis, .. } = &p.study else {
        unreachable!()
    };
    let start = analysis.junction_over_time.unwrap().start;
    assert_eq!(start, JunctionStart::SteadyState);
}

/// 60 A and 6 A for 5 ms each in the periodic steady state: the mean is the coupled temperature, and the
/// ripple for the difference ΔP of the losses is ΔP·R·tanh(T/(4·τ)) = ΔP·0.35 K/W·tanh(0.5) from the slow
/// part of Z_th; the fast part adds ΔP·0.15 K/W. The case has the ambient temperature.
#[test]
fn the_periodic_steady_state_has_its_temperature_ripple() {
    let pulse = json!({ "waveform": { "Pulse": { "v_low": 60.0, "v_high": 6.0, "delay": 2.5e-3,
                                             "width": 5e-3, "period": 1e-2 } } });
    let mut parts = two_switches();
    parts[2].2 = pulse;
    let analysis = json!({ "mode": "periodic_shooting", "t_stop": 1e-2, "h_max": 1e-6,
                           "period": 1e-2 });
    let mut p = project(&drawn(&parts), analysis);
    p.thermal = serde_json::from_value(json!({ "type": "per_device", "t_ambient": 25.0,
        "devices": [{ "part": "p1", "r_case_ambient": 1e-6 }, { "part": "p2", "r_case_ambient": 1e-6 }] }))
    .unwrap();
    let r = simulate(&p).unwrap();
    let d = &r.devices[1];
    let (t, _) = r.run.signal("T(M2)").unwrap();
    assert_eq!(t.len(), r.run.waveforms.times.len());
    let (lo, hi) = t
        .iter()
        .fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(*x), b.max(*x)));
    let step = 2.0 * d.total() * (3600.0 - 36.0) / (3600.0 + 36.0);
    close(hi - lo, step * (0.35 * 0.5f64.tanh() + 0.15), 1e-3);
    assert!((d.t_j_peak.unwrap() - hi).abs() < 1e-9);
    assert!((t[0] - t.last().unwrap()).abs() < 1e-3);
    // M1 carries a constant current: no ripple.
    let m1 = &r.devices[0];
    assert!((m1.t_j_peak.unwrap() - m1.t_j).abs() < 1e-3);

    // A transient from the steady state starts on this waveform, not at its mean: every
    // period is the same. Its averaging window does not start at a multiple of the period.
    let Study::Circuit { analysis, .. } = &mut p.study else {
        unreachable!()
    };
    *analysis = serde_json::from_value(json!({ "t_stop": 2.5e-2, "h_max": 1e-5, "period": 1e-2,
        "junction_over_time": { "start": { "type": "steady_state" }, "update_interval": 1e-4 } }))
    .unwrap();
    let r = simulate(&p).unwrap();
    let (y, _) = r.run.signal(" t(M2)").unwrap();
    assert_eq!(r.run.signal("t(M2)").unwrap().1, "°C");
    let at = |time: f64| y[r.run.waveforms.times.partition_point(|&x| x < time)];
    assert!((d.t_j - t[0]).abs() > 1.0, "{} {}", d.t_j, t[0]);
    for (time, want) in [(0.0, t[0]), (1e-2, t[0]), (2e-2, t[0])] {
        assert!(
            (at(time) - want).abs() < 0.1,
            "{time}: {} != {want}",
            at(time)
        );
    }
}

#[test]
fn the_settings_can_be_edited_by_key() {
    let mut p = project(&drawn(&two_switches()), short());
    let Study::Circuit { analysis, .. } = &mut p.study else {
        unreachable!()
    };
    analysis.mode = CircuitAnalysisMode::PeriodicShooting;
    let doc = ProjectDocument::from(p);
    let settings = |edits: &[Edit]| {
        let r = apply_edits(&doc, edits, &Default::default())?;
        match r.document.project.study {
            Study::Circuit { analysis, .. } => Ok((analysis.mode, analysis.junction_over_time)),
            _ => unreachable!(),
        }
    };
    let (mode, j) = settings(&[
        Edit::new("junction_over_time", "steady_state"),
        Edit::new("t_j_update_interval", 1e-4),
        Edit::new("c_sink", 50.0),
    ])
    .unwrap();
    let j = j.unwrap();
    assert_eq!(mode, CircuitAnalysisMode::Transient);
    assert_eq!(j.start, JunctionStart::SteadyState);
    assert_eq!((j.update_interval, j.c_sink), (Some(1e-4), Some(50.0)));
    let (mode, j) = settings(&[Edit::new("t_j_start", 90.0)]).unwrap();
    assert_eq!(mode, CircuitAnalysisMode::Transient);
    assert_eq!(j.unwrap().start, JunctionStart::Temperature { t: 90.0 });
    let (_, j) = settings(&[Edit::new("junction_over_time", "none")]).unwrap();
    assert_eq!(j, None);
    let e: IoError = settings(&[Edit::new("junction_over_time", "temperature")]).unwrap_err();
    assert!(e.to_string().contains("t_j_start"), "{e}");
}

// --- Load profile ------------------------------------------------------------------------------

fn profile_project() -> ProjectDocument {
    let mut p = project(&drawn(&with_drawn_sink()), short());
    let csv = "time [s];I1.value [A];ambient_temperature [degC]\n0;40;25\n0.8;10;35\n1.6;10;35\n";
    let mut profile = parse_load_profile_csv_for(csv, &p).unwrap();
    profile.h_max = Some(5e-3);
    p.load_profile = Some(profile);
    p.into()
}

/// Each step lasts long enough for the steady state: the temperatures at its end are those of a run at
/// this operating point.
#[test]
fn a_load_profile_reaches_the_steady_states() {
    let doc = profile_project();
    let m = evaluate_mission(&doc).unwrap();
    assert_eq!(m.devices, ["M1", "M2"]);
    assert_eq!(m.result.names, ["ambient_temperature", "I1.value"]);
    for (end, i1, t_a) in [(0.8, 40.0, 25.0), (1.6, 10.0, 35.0)] {
        let mut p = doc.project.clone();
        p.load_profile = None;
        let Study::Circuit { schematic, .. } = &mut p.study else {
            unreachable!()
        };
        let source = schematic.symbols.iter_mut().find(|s| s.name == "I1");
        source.unwrap().data = serde_json::from_value(json!({ "kind": "current_source",
                                                              "params": dc(i1) }))
        .unwrap();
        match &mut p.thermal {
            ThermalSetup::PerDevice { t_ambient, .. } => *t_ambient = t_a,
            _ => unreachable!(),
        }
        let r = simulate(&p).unwrap();
        let k = m.result.time.iter().position(|t| *t > end - 1e-6).unwrap();
        for (d, t) in r.devices.iter().zip(&m.result.t_j) {
            assert!(
                (d.t_j - t[k]).abs() < 0.05,
                "{}: {} != {}",
                d.name,
                d.t_j,
                t[k]
            );
        }
    }
}

// --- Repeated steady states --------------------------------------------------------------------

/// Buck converter with one MOSFET that heats up, 48 V to about 24 V at 100 kHz, in the periodic steady state.
fn buck(i_load: f64) -> Project {
    let gate =
        json!({ "f_sw": 1e5, "duty": 0.5, "phase": 0.0, "t_dead": 0.0, "complementary": false });
    let parts = [
        ("V1", "voltage_source", dc(48.0), None, &["in", "0"][..]),
        (
            "M1",
            "mosfet",
            json!({ "r_on": 0.004, "r_off": 1e7, "gate": gate }),
            Some("p1"),
            &["in", "sw"],
        ),
        (
            "D1",
            "diode",
            json!({ "r_on": 0.01, "r_off": 1e7, "v_f0": 0.7 }),
            None,
            &["0", "sw"],
        ),
        (
            "L1",
            "inductor",
            json!({ "l": 47e-6 }),
            None,
            &["sw", "out"],
        ),
        ("C1", "capacitor", json!({ "c": 1e-3 }), None, &["out", "0"]),
        ("I1", "current_source", dc(i_load), None, &["out", "0"]),
        ("R1", "resistor", json!({ "r": 10.0 }), None, &["out", "0"]),
    ];
    let analysis =
        json!({ "mode": "periodic_shooting", "t_stop": 1e-5, "h_max": 1e-7, "period": 1e-5 });
    let mut p = project(&drawn(&parts), analysis);
    p.thermal = serde_json::from_value(json!({ "type": "per_device", "t_ambient": 40.0,
        "devices": [{ "part": "p1", "r_case_ambient": 5.0 }] }))
    .unwrap();
    p
}

/// The passes of the electro-thermal iteration start from the periodic state of the last one: they need
/// fewer periods than the first, and the result is that of a single search at the final temperature.
#[test]
fn the_passes_of_the_thermal_iteration_start_from_the_last_state() {
    let mut p = buck(20.0);
    // Periods of each search.
    let mut searches: Vec<usize> = vec![];
    let coupled = simulate_circuit_project(&p, &Default::default(), &mut |x| {
        match searches.last_mut() {
            Some(n) if x.period + 1 >= *n => *n = x.period + 1,
            _ => searches.push(x.period + 1),
        }
        Control::Continue
    })
    .unwrap();
    assert!(searches.len() > 1, "{searches:?}");
    assert!(
        searches[1..].iter().all(|n| *n < searches[0]),
        "{searches:?}"
    );
    let d = &coupled.devices[0];
    assert!(d.t_j > 50.0, "{}", d.t_j);
    let Study::Circuit {
        junction_temperature,
        ..
    } = &mut p.study
    else {
        unreachable!()
    };
    *junction_temperature = Some(d.t_j);
    let single = simulate(&p).unwrap();
    // R_DS(on) changes by 0.7 %/K, and the iteration ends within 1e-3 K.
    close(d.total(), single.devices[0].total(), 1e-5);
    close(
        coupled.run.waveforms.final_state[0],
        single.run.waveforms.final_state[0],
        1e-5,
    );
}

/// A load profile that returns to its operating points: each step ends at the temperature of a run at
/// this load alone, whatever came before.
#[test]
fn a_load_profile_between_two_periodic_states() {
    let mut p = buck(20.0);
    let csv = "time [s];I1.value [A]\n0;20\n1;2\n2;20\n3;2\n4;2\n";
    let mut profile = parse_load_profile_csv_for(csv, &p).unwrap();
    profile.h_max = Some(0.05);
    p.load_profile = Some(profile);
    let m = evaluate_mission(&p.into()).unwrap();
    for (end, i) in [(1.0, 20.0), (2.0, 2.0), (3.0, 20.0), (4.0, 2.0)] {
        let want = simulate(&buck(i)).unwrap().devices[0].t_j;
        let k = m.result.time.iter().position(|t| *t > end - 1e-6).unwrap();
        let got = m.result.t_j[0][k];
        assert!((got - want).abs() < 0.05, "{end}: {got} != {want}");
    }
}

#[test]
fn load_profile_channels_of_an_own_circuit() {
    let doc = profile_project();
    let p = &doc.project;
    let profile = p.load_profile.as_ref().unwrap();
    // The file is written with the project's parameters first and reads back.
    let mut profile = profile.clone();
    let csv = load_profile_csv_for(&profile, p);
    assert!(csv.starts_with("time [s];ambient_temperature [°C];I1.value [A]\n0.0;25.0;40.0\n"));
    profile.h_max = None;
    assert_eq!(parse_load_profile_csv_for(&csv, p).unwrap(), profile);
    let text = doc.to_json().unwrap();
    assert_eq!(ProjectDocument::from_json(&text).unwrap(), doc);
    for (header, what) in [
        ("I1.value [mA]", "expected [A]"),
        ("I1.value", "needs its unit"),
        ("I1.gain [1]", "no parameter"),
        ("I9.value [A]", "no symbol named"),
        ("I1.value [A];I1.value [A]", "listed twice"),
    ] {
        let csv = format!("time [s];{header}\n0;1\n1;1\n");
        let e = parse_load_profile_csv_for(&csv, p).unwrap_err().to_string();
        assert!(e.contains(what), "{e}");
    }
    let e = parse_load_profile_csv(&csv).unwrap_err().to_string();
    assert!(e.contains("unknown parameter `I1.value`"), "{e}");

    let error = |change: &dyn Fn(&mut Project)| {
        let mut doc = doc.clone();
        change(&mut doc.project);
        evaluate_mission(&doc).unwrap_err().to_string()
    };
    let set = |p: &mut Project, csv: &str| {
        p.load_profile = Some(parse_load_profile_csv_for(csv, p).unwrap());
    };
    let e = error(&|p| set(p, "time [s];load_current [A]\n0;1\n1;1\n"));
    assert!(e.contains("no parameter load_current"), "{e}");
    let e = error(&|p| set(p, "time [s];Rt1.r_th [K/W]\n0;1\n1;1\n"));
    assert!(e.contains("does not change with time"), "{e}");
    let e = error(&|p| match &mut p.study {
        Study::Circuit {
            junction_temperature,
            ..
        } => *junction_temperature = Some(100.0),
        _ => unreachable!(),
    });
    assert!(e.contains("fixed junction temperature"), "{e}");
    let e = error(&|p| p.load_profile.as_mut().unwrap().circuit_channels[0].symbol = "X".into());
    assert!(e.contains("load_profile.circuit_channels[0]"), "{e}");
    // A symbol that was deleted after the profile was made: the project still saves and opens.
    let mut p = doc.project.clone();
    p.load_profile.as_mut().unwrap().circuit_channels[0].symbol = "X".into();
    assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
    p.load_profile.as_mut().unwrap().circuit_channels[0].symbol = " ".into();
    assert!(p.to_json().unwrap_err().to_string().contains("is blank"));
}

// --- File format -------------------------------------------------------------------------------

#[test]
fn a_stored_v19_file_opens_and_is_written_as_the_current_version() {
    let p = Project::from_json(V19).unwrap();
    let text = p.to_json().unwrap();
    assert!(text.contains(&format!("\"format_version\": {FORMAT_VERSION},")));
    assert_eq!(Project::from_json(&text).unwrap(), p);
    let current = V19.replacen("\"format_version\": 19,", "\"format_version\": 24,", 1);
    assert_eq!(Project::from_json(&current).unwrap(), p);
}

#[test]
fn version_20_keys_are_rejected_in_older_versions() {
    let rejected = |p: &Project, what: &str| {
        let text = p.to_json().unwrap();
        let old = text.replacen("\"format_version\": 24,", "\"format_version\": 19,", 1);
        assert_ne!(old, text);
        match Project::from_json(&old).unwrap_err() {
            IoError::Invalid(m) => {
                assert!(m.contains(what) && m.contains("added in version 20"), "{m}")
            }
            e => panic!("{e}"),
        }
    };
    rejected(&profile_project().project, "load_profile.circuit_channels");
    let p = over_time(&two_switches(), 1e-3, json!({}));
    rejected(&p, "junction_over_time");
    rejected(
        &project(&drawn(&with_drawn_sink()), short()),
        "thermal network",
    );
    let knee = json!({ "type": "soft_knee", "i_sat": 20.0, "drop": 0.2, "l_min": 2e-6 });
    let l = json!({ "l": 1e-5, "i0": 0.0, "saturation": knee });
    let s = drawn(&[("L1", "inductor", l, None, &["a", "0"])]);
    rejected(&project(&s, short()), "saturation");
    let c = json!({ "c": 1e-5, "v0": 0.0,
                    "bias": { "type": "charge", "v": [0.0, 1.0], "q": [0.0, 1e-5] } });
    let s = drawn(&[("C1", "capacitor", c, None, &["a", "0"])]);
    rejected(&project(&s, short()), "bias");
}

#[test]
fn settings_out_of_range_are_errors() {
    for (settings, what) in [
        (json!({ "update_interval": 0.0 }), "update_interval"),
        (json!({ "c_sink": -1.0 }), "c_sink"),
        (
            json!({ "start": { "type": "temperature", "t": -300.0 } }),
            "start.t",
        ),
    ] {
        let mut v: Value = serde_json::from_str(
            &over_time(&two_switches(), 1e-3, json!({}))
                .to_json()
                .unwrap(),
        )
        .unwrap();
        v["study"]["analysis"]["junction_over_time"] = settings;
        let e = Project::from_json(&v.to_string()).unwrap_err().to_string();
        assert!(e.contains(what), "{e}");
    }
}
