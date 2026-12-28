//! Format version 17: common-mode choke, losses of passive parts, EMC filter with its assistant, and
//! disturbance against switching losses (jouleon/jouleon#442 to #447).
//!
//! The expected values are closed forms that are written out at each test.

use std::f64::consts::PI;

use jouleon_core::circuit::Control;
use jouleon_core::emc::SeriesImpedance;
use jouleon_io::emc::{
    analyse_emission, analyse_filter, analyse_project_emission, apply_trade_off, emission_circuit,
    propose_project_filter, trade_off_project, AssistantSettings, EmcSettings, EmissionContext,
    EmissionNote, FilterSettings, SupplyPower, TradeOffSettings, YLimit,
};
use jouleon_io::schematic::{Schematic, SymbolData};
use jouleon_io::{
    simulate_circuit_project, CircuitProjectRun, PassiveLoss, Project, ProjectDocument, Study,
};
use serde_json::{json, Value};

const HALF_BRIDGE: &str = include_str!("data/v16_emc_half_bridge.jouleon");

/// A schematic of parts whose pins lie on the named nets; "0" is the ground.
fn drawn(parts: &[(&str, &str, Value, &[&str])]) -> Schematic {
    let mut s = Schematic::default();
    for (k, (name, kind, params, nets)) in parts.iter().enumerate() {
        let symbol = json!({ "name": name, "kind": kind, "params": params,
                             "position": { "x": 20 * k, "y": 0 } });
        let symbol: jouleon_io::schematic::Symbol = serde_json::from_value(symbol).unwrap();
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

fn project(schematic: &Schematic, analysis: Value) -> Project {
    let v = json!({
        "format_version": 17, "name": "test", "units": "si", "parts": [],
        "thermal": { "type": "per_device", "t_ambient": 25.0, "devices": [] },
        "study": { "type": "circuit", "schematic": schematic, "analysis": analysis },
        "simulation": { "mode": "analytic" },
    });
    Project::from_json(&v.to_string()).unwrap()
}

fn sine(offset: f64, amplitude: f64) -> Value {
    json!({ "waveform": { "Sine": { "offset": offset, "amplitude": amplitude, "f": 1e5,
                                    "phase": 0.0 } } })
}

fn close(got: f64, want: f64, tolerance: f64) {
    assert!(
        (got / want - 1.0).abs() < tolerance,
        "{got} instead of {want}"
    );
}

/// 100 V with 10 V of 100 kHz drives an inductor of 10 µH, both windings of a choke and 10 Ω in
/// series; a second source of 10 V drives 1 µF through 1 Ω.
fn passive_run(passives: Value) -> CircuitProjectRun {
    let choke = json!({ "l_m": 1e-3, "l_leak": 2e-6, "r": 0.05,
                        "core": { "turns": 10, "a_e": 5e-5, "b_sat": 0.4 } });
    let s = drawn(&[
        ("V1", "voltage_source", sine(100.0, 10.0), &["in", "0"]),
        (
            "L1",
            "inductor",
            json!({ "l": 10e-6, "i0": 9.9 }),
            &["in", "a"],
        ),
        ("L2", "cm_choke", choke, &["a", "b", "0", "c"]),
        ("R1", "resistor", json!({ "r": 10.0 }), &["b", "c"]),
        ("V2", "voltage_source", sine(0.0, 10.0), &["d", "0"]),
        ("R2", "resistor", json!({ "r": 1.0 }), &["d", "e"]),
        (
            "C1",
            "capacitor",
            json!({ "c": 1e-6, "v0": 0.0 }),
            &["e", "0"],
        ),
    ]);
    let analysis = json!({ "mode": "transient", "t_stop": 5e-4, "h_max": 2e-8, "period": 1e-5,
                           "dc_start": false, "passives": passives });
    simulate_circuit_project(&project(&s, analysis), &Default::default(), &mut |_| {
        Control::Continue
    })
    .unwrap()
}

fn loss<'a>(r: &'a CircuitProjectRun, name: &str) -> &'a PassiveLoss {
    r.passives.iter().find(|p| p.symbol == name).unwrap()
}

/// Mean and RMS value of the current in the closed form: R = 10.1 Ω, L = 10 µH + 2·2 µH.
fn line_current() -> (f64, f64, f64) {
    let w = 2.0 * PI * 1e5;
    let dc = 100.0 / 10.1;
    let peak = 10.0 / 10.1f64.hypot(w * 14e-6);
    (dc, peak, (dc * dc + peak * peak / 2.0).sqrt())
}

#[test]
fn losses_of_passive_parts_match_the_hand_calculation() {
    let (dc, peak, rms) = line_current();
    let r = passive_run(json!([
        { "symbol": "L1", "type": "inductor", "v_e": 5e-6, "a_e": 1e-4, "turns": 10,
          "core": { "type": "steinmetz", "k": 1.0, "alpha": 1.5, "beta": 2.5 },
          "winding": { "r_dc_20": 0.02, "alpha_t": 0.0 }, "thermal": { "r_th": 5.0 } },
        { "symbol": "L2", "type": "choke", "r_th": 4.0 },
        { "symbol": "C1", "type": "capacitor", "esr": 0.02, "r_th": 30.0 },
    ]));

    // Inductor: B̂ = L·Î/(N·A_e) with the sine alone, P = k·f^α·B̂^β·V_e.
    let l = loss(&r, "L1");
    let b = 10e-6 * peak / (10.0 * 1e-4);
    let core = 1e5f64.powf(1.5) * b.powf(2.5) * 5e-6;
    close(l.i_rms, rms, 1e-4);
    close(l.winding, 0.02 * rms * rms, 2e-4);
    close(l.core, core, 0.01);
    close(l.t.unwrap(), 25.0 + 5.0 * (l.winding + l.core), 1e-6);
    close(l.b_max.unwrap(), 10e-6 * (dc + peak) / (10.0 * 1e-4), 1e-3);
    assert_eq!(l.in_circuit, 0.0);

    // Choke: differential current only, so B = L_σ·i/(N·A_e), and 2·R·I² are in the circuit.
    let l = loss(&r, "L2");
    close(l.winding, 2.0 * 0.05 * rms * rms, 2e-4);
    assert!(l.core.abs() < 1e-9);
    close(l.in_circuit, l.winding, 1e-12);
    close(l.t.unwrap(), 25.0 + 4.0 * l.winding, 1e-6);
    close(l.b_max.unwrap(), 2e-6 * (dc + peak) / (10.0 * 5e-5), 1e-3);
    assert_eq!(l.b_sat, Some(0.4));
    assert!(!l.saturates());

    // Capacitor: I = 10 V/√2/|1 Ω + 1/(jωC)|, P = ESR·I².
    let c = loss(&r, "C1");
    let i = 10.0 / 2f64.sqrt() / 1f64.hypot(1.0 / (2.0 * PI * 1e5 * 1e-6));
    close(c.i_rms, i, 1e-3);
    close(c.esr, 0.02 * i * i, 2e-3);
    close(c.t.unwrap(), 25.0 + 30.0 * c.esr, 1e-6);
    close(
        r.passive_loss_outside(),
        loss(&r, "L1").total() + c.esr,
        1e-9,
    );
}

/// The sources give what the resistors and the windings of the choke take: 10 Ω and 2·50 mΩ at the
/// line current, 1 Ω at the current of the capacitor. The losses of a part that does not act back
/// are not in this balance.
#[test]
fn the_power_balance_closes() {
    let (_, _, rms) = line_current();
    let r = passive_run(json!([{ "symbol": "C1", "type": "capacitor", "esr": 0.02, "r_th": 0.0 }]));
    let i = 10.0 / 2f64.sqrt() / 1f64.hypot(1.0 / (2.0 * PI * 1e5 * 1e-6));
    let resistors = 10.0 * rms * rms + i * i;
    let choke: f64 = r.passives.iter().map(|p| p.in_circuit).sum();
    close(r.p_sources, resistors + choke, 1e-3);
}

#[test]
fn passive_data_for_a_wrong_part_are_an_error() {
    let s = drawn(&[
        ("V1", "voltage_source", sine(0.0, 1.0), &["a", "0"]),
        ("R1", "resistor", json!({ "r": 1.0 }), &["a", "0"]),
    ]);
    for name in ["R1", "C7"] {
        let passives = json!([{ "symbol": name, "type": "capacitor", "esr": 0.1, "r_th": 1.0 }]);
        let p = project(
            &s,
            json!({ "t_stop": 2e-5, "h_max": 1e-7, "passives": passives }),
        );
        let e = simulate_circuit_project(&p, &Default::default(), &mut |_| Control::Continue)
            .unwrap_err()
            .to_string();
        assert!(e.contains("passives") && e.contains(name), "{e}");
    }
}

/// An LC filter: 10 µH in each line, 1 µF between the lines on the side of the network, 10 nF from
/// each converter line to the reference.
fn lc_filter() -> Schematic {
    let lisn = json!({ "l": 5e-6, "c_supply": 1e-6, "c_couple": 1e-7, "r_measure": 50.0,
                       "r_bleed": 1e6 });
    let l = json!({ "l": 10e-6, "i0": 0.0 });
    let c = |c: f64| json!({ "c": c, "v0": 0.0 });
    drawn(&[
        (
            "V1",
            "voltage_source",
            json!({ "waveform": { "Dc": { "value": 100.0 } } }),
            &["s1", "s2"],
        ),
        ("LISN1", "lisn", lisn, &["s1", "s2", "x1", "x2", "0"]),
        ("C1", "capacitor", c(1e-6), &["x1", "x2"]),
        ("L1", "inductor", l.clone(), &["x1", "y1"]),
        ("L2", "inductor", l, &["x2", "y2"]),
        ("C2", "capacitor", c(10e-9), &["y1", "0"]),
        ("C3", "capacitor", c(10e-9), &["y2", "0"]),
        ("R1", "resistor", json!({ "r": 10.0 }), &["y1", "y2"]),
    ])
}

/// Between 50 Ω and 50 Ω: insertion loss 20·lg|A·Z_L + B + C·Z_S·Z_L + D·Z_S|/(Z_S + Z_L) from the
/// chain matrix of a shunt admittance, a series impedance and a shunt admittance.
#[test]
fn a_drawn_filter_matches_the_closed_form() {
    let mut f = FilterSettings::new(["y1".into(), "y2".into()]);
    f.supply = SeriesImpedance::resistive(1.0);
    let supply = SupplyPower {
        v: 100.0,
        p: 1000.0,
    };
    let r = analyse_filter(&lc_filter(), &f, Some(supply)).unwrap();
    assert_eq!(r.parts, ["C1", "L1", "L2", "C2", "C3"]);
    assert!(r.link.is_empty());
    let il = |b1: f64, x: f64, b2: f64| {
        // Shunt jb1 (converter side), series jx, shunt jb2 (network side): A = 1 − x·b2, B = jx,
        // C = j(b1 + b2 − x·b1·b2), D = 1 − x·b1.
        let re = (1.0 - x * b2) * 50.0 + (1.0 - x * b1) * 50.0;
        let im = x + (b1 + b2 - x * b1 * b2) * 2500.0;
        20.0 * (re.hypot(im) / 100.0).log10()
    };
    let mut z_max = 0f64;
    for (k, &hz) in r.loss.f.iter().enumerate() {
        let w = 2.0 * PI * hz;
        // Common mode: both lines in parallel, no current in C1. Differential mode: in series.
        let cm = il(w * 20e-9, w * 5e-6, 0.0);
        let dm = il(w * 5e-9, w * 20e-6, w * 1e-6);
        assert!(
            (r.loss.cm[k] - cm).abs() < 1e-6,
            "{hz} Hz: {} {cm}",
            r.loss.cm[k]
        );
        assert!(
            (r.loss.dm[k] - dm).abs() < 1e-6,
            "{hz} Hz: {} {dm}",
            r.loss.dm[k]
        );
        // Output impedance: ((1 Ω ‖ C1) + 2·L) ‖ (C2 and C3 in series).
        let d = 1.0 + (w * 1e-6).powi(2);
        let (a, b) = (1.0 / d, -w * 1e-6 / d + w * 20e-6);
        let y = (a / (a * a + b * b), -b / (a * a + b * b) + w * 5e-9);
        let z = 1.0 / y.0.hypot(y.1);
        close(r.impedance.z[k].abs(), z, 1e-6);
        z_max = z_max.max(z);
    }
    // V²/P = 10 Ω; nothing switches, so the whole curve counts.
    let peak = r.impedance.largest();
    assert!(peak >= z_max);
    let margin = r.stability_margin.unwrap();
    let want = 20.0 * (10.0 / peak).log10();
    assert!(
        (margin - want).abs() < 0.1,
        "{margin} dB instead of {want} dB"
    );
}

/// 2 × 47 µH with 470 µF and 10 mΩ at the converter resonate at 757 Hz. |jωL ‖ (ESR + 1/jωC)| at
/// ω₀ = 1/√(LC) is √((L/(C·ESR))² + L/C) = 20.0 Ω, V²/P = 48²/240 = 9.6 Ω: margin
/// 20·lg(9.6/20.0) = −6.4 dB. Tolerance 0.1 dB: ω₀ is not exactly the maximum (Q = 45).
#[test]
fn a_resonance_below_1_khz_counts_for_the_stability() {
    let lisn = json!({ "l": 5e-6, "c_supply": 1e-6, "c_couple": 1e-7, "r_measure": 50.0,
                       "r_bleed": 1e6 });
    let coil = json!({ "l": 47e-6, "i0": 0.0 });
    let dc = json!({ "waveform": { "Dc": { "value": 48.0 } } });
    let bulk = json!({ "c": 470e-6, "v0": 48.0 });
    #[rustfmt::skip]
    let mut s = drawn(&[
        ("V1", "voltage_source", dc, &["s1", "s2"]),
        ("LISN1", "lisn", lisn, &["s1", "s2", "x1", "x2", "0"]),
        ("C1", "capacitor", json!({ "c": 1e-6, "v0": 48.0 }), &["x1", "x2"]),
        ("L1", "inductor", coil.clone(), &["x1", "y1"]),
        ("L2", "inductor", coil, &["x2", "y2"]),
        ("C2", "capacitor", bulk, &["y1", "y2"]),
    ]);
    let c2 = s.symbols.iter_mut().find(|s| s.name == "C2").unwrap();
    c2.parasitics.esr = Some(0.01);
    let f = FilterSettings::new(["y1".into(), "y2".into()]);
    let r = analyse_filter(&s, &f, Some(SupplyPower { v: 48.0, p: 240.0 })).unwrap();
    let z02 = 94e-6f64 / 470e-6;
    let peak = ((z02 / 0.01).powi(2) + z02).sqrt();
    close(
        r.stability_margin.unwrap(),
        20.0 * (9.6 / peak).log10(),
        0.1,
    );
    assert!((r.impedance.maxima[0].f / 757.2 - 1.0).abs() < 0.01);
    // The insertion loss keeps its range.
    assert_eq!(r.loss.f[0], 1e3);
}

fn half_bridge() -> (Project, EmcSettings) {
    let p = Project::from_json(HALF_BRIDGE).unwrap();
    let Study::Circuit { analysis, .. } = &p.study else {
        unreachable!()
    };
    let emc = analysis.emc.clone().unwrap();
    (p, emc)
}

/// The parallel resistance of an inductor is in the circuit of the EMC analysis and not in that of
/// the losses.
#[test]
fn r_par_acts_in_the_emc_analysis_only() {
    let mut s = lc_filter();
    let l = s.symbols.iter_mut().find(|y| y.name == "L1").unwrap();
    jouleon_io::schematic::set_parasitic_parameter(l, "r_par", 5e3).unwrap();
    let has = |c: &jouleon_core::circuit::Circuit| c.elements.iter().any(|e| e.name == "L1.r_par");
    assert!(has(&emission_circuit(&s).unwrap().circuit));
    assert!(!has(&s.to_circuit().unwrap().circuit));
}

/// The example lies 50 dB above the limit. The calculation of the drawn filter with real edges keeps
/// the reserve, and the project that takes the filter over gives the same levels.
#[test]
fn the_assistant_brings_the_half_bridge_below_the_limit() {
    let (mut p, emc) = half_bridge();
    let mut x = AssistantSettings::new(YLimit::Capacitance(47e-9));
    x.stages = Some(2);
    let go = &mut |_| Control::Continue;
    let r = propose_project_filter(&p, Some(&emc), &x, go).unwrap();
    assert!(r.before.smallest_margin().unwrap() < -45.0);
    assert!(r.after.smallest_margin().unwrap() >= 6.0);
    assert!(r.keeps(6.0) && !r.keeps(60.0));
    assert_eq!(r.values.stages, 2);
    // C3 and C4 of the converter take 4.7 nF per line of the 47 nF.
    assert!((r.c_y_drawn - 4.7e-9).abs() < 1e-15 && r.c_y_max == 47e-9);
    // The capacitance of the switching node to the heat sink is not at a line.
    assert_eq!(r.c_y_elsewhere, ["Q2"]);
    assert!(2.0 * r.values.c_y <= 47e-9 - 4.7e-9);
    assert!(r.response.stability_margin.unwrap() >= 6.0);
    // The converter draws the same power within 1 %, and its transistors have the same losses.
    let supply = |a: &jouleon_io::emc::EmissionAnalysis| a.supply.unwrap().p;
    close(supply(&r.after), supply(&r.before), 0.01);
    close(r.after.device_loss(), r.before.device_loss(), 0.03);
    // Every new part is drawn once, and the drawing has no errors.
    for name in &r.parts {
        let n = r.schematic.symbols.iter().filter(|s| s.name == *name);
        assert_eq!(n.count(), 1, "{name}");
    }
    let chokes = r.after.passives.iter().map(|p| p.symbol.as_str());
    assert_eq!(chokes.collect::<Vec<_>>().len(), 2);
    // The networks of the chokes take their core loss from the circuit.
    for l in &r.after.passives {
        assert!(l.core > 0.0);
        close(l.in_circuit, l.winding + l.core, 1e-12);
    }

    r.apply(&mut p, &emc).unwrap();
    let text = p.to_json().unwrap();
    let stored = Project::from_json(&text).unwrap();
    assert_eq!(stored.to_json().unwrap(), text);
    let again = analyse_project_emission(&stored, None, go).unwrap();
    for (a, b) in again
        .disturbance
        .line_1
        .iter()
        .zip(&r.after.disturbance.line_1)
    {
        assert!((a - b).abs() < 0.01, "{a} {b}");
    }
    let Study::Circuit {
        schematic,
        analysis,
        ..
    } = &stored.study
    else {
        unreachable!()
    };
    let filter = analysis.emc.as_ref().unwrap().filter.as_ref().unwrap();
    let f = analyse_filter(schematic, filter, r.before.supply).unwrap();
    assert_eq!(f.loss, r.response.loss);
}

#[test]
fn the_assistant_refuses_what_it_cannot_do() {
    let (p, emc) = half_bridge();
    let go = &mut |_| Control::Continue;
    let x = AssistantSettings::new(YLimit::Capacitance(47e-9));
    let none = EmcSettings {
        limits: vec![],
        own_limits: vec![],
        ..emc.clone()
    };
    let e = propose_project_filter(&p, Some(&none), &x, go).unwrap_err();
    assert!(e.to_string().contains("needs a limit"), "{e}");
    let ideal = EmcSettings { edges: None, ..emc };
    for bad in [
        AssistantSettings {
            q_self: 0.0,
            ..x.clone()
        },
        AssistantSettings {
            esl_x: -1.0,
            ..x.clone()
        },
        AssistantSettings {
            reserve: f64::NAN,
            ..x.clone()
        },
        AssistantSettings {
            y_limit: YLimit::Leakage {
                i: 0.0,
                v: 230.0,
                f: 50.0,
            },
            ..x.clone()
        },
        AssistantSettings {
            y_limit: YLimit::Capacitance(0.0),
            ..x.clone()
        },
        // The drawn capacitors have 4.7 nF.
        AssistantSettings {
            y_limit: YLimit::Capacitance(4e-9),
            ..x.clone()
        },
        AssistantSettings {
            c_x: 0.0,
            ..x.clone()
        },
        AssistantSettings {
            leakage_ratio: 2.0,
            ..x.clone()
        },
        AssistantSettings {
            material: "no-such-material".into(),
            ..x.clone()
        },
        AssistantSettings {
            stages: Some(3),
            ..x.clone()
        },
        AssistantSettings {
            stages: Some(0),
            ..x.clone()
        },
    ] {
        // Before the first calculation, which would call this.
        let go = &mut |_| panic!("calculates with {bad:?}");
        assert!(propose_project_filter(&p, Some(&ideal), &bad, go).is_err());
    }
}

/// Every point is the EMC analysis of the project that takes its values over.
#[test]
fn a_trade_off_point_is_the_single_calculation() {
    let (p, emc) = half_bridge();
    let x = TradeOffSettings {
        r_g_on: vec![5.0, 20.0],
        f_sw: vec![2e5],
    };
    let go = &mut |_| Control::Continue;
    let points = trade_off_project(&p, Some(&emc), &x, go, &mut |_, _| Control::Continue).unwrap();
    assert_eq!(points.len(), 2);
    let values: Vec<_> = points.iter().map(|q| q.result.clone().unwrap()).collect();
    // Slower edges cost more. Here they do not help either: the worst line at 1 MHz comes from the
    // wave shape and not from the edges, so the slow point is not on the front.
    assert!(values[1].p_devices > values[0].p_devices);
    assert!(values[1].worst.margin < values[0].worst.margin);
    assert_eq!(
        points.iter().map(|q| q.pareto).collect::<Vec<_>>(),
        [true, false]
    );
    let mut one = p.clone();
    apply_trade_off(&mut one, Some(&emc), &points[1]).unwrap();
    let r = analyse_project_emission(&one, None, go).unwrap();
    close(r.device_loss(), values[1].p_devices, 1e-9);
    assert!((r.smallest_margin().unwrap() - values[1].worst.margin).abs() < 1e-9);
    assert!((r.disturbance.f_0 - 2e5).abs() < 1e-3);
}

#[test]
fn a_choke_without_a_curve_or_winding_capacitance_is_noted() {
    let (p, emc) = half_bridge();
    let mut s = lc_filter();
    let choke = drawn(&[(
        "L9",
        "cm_choke",
        json!({ "l_m": 1e-3, "l_leak": 2e-6, "r": 0.05 }),
        &["x1", "z1", "x2", "z2"],
    )]);
    s.symbols.extend(choke.symbols.into_iter().map(|mut y| {
        y.position.y += 100;
        y
    }));
    // The converter of the example is not needed: ideal edges and a switched load.
    let Study::Circuit { schematic, .. } = &p.study else {
        unreachable!()
    };
    let gate = schematic.symbols.iter().find_map(|y| match &y.data {
        SymbolData::Mosfet { gate, .. } => Some(gate.clone()),
        _ => None,
    });
    let load = drawn(&[
        (
            "S1",
            "switch",
            json!({ "r_on": 0.01, "r_off": 1e7, "gate": gate }),
            &["y1", "w"],
        ),
        ("R9", "resistor", json!({ "r": 10.0 }), &["w", "y2"]),
        ("R8", "resistor", json!({ "r": 100.0 }), &["z1", "z2"]),
    ]);
    s.symbols.extend(load.symbols.into_iter().map(|mut y| {
        y.position.y += 200;
        y
    }));
    let ideal = EmcSettings { edges: None, ..emc };
    let r = jouleon_io::emc::analyse_emission(&s, &ideal, &Default::default(), &mut |_| {
        Control::Continue
    })
    .unwrap();
    let has = |f: &dyn Fn(&EmissionNote) -> bool| r.notes.iter().any(f);
    assert!(has(
        &|n| matches!(n, EmissionNote::ConstantPermeability { parts } if parts == &["L9"])
    ));
    assert!(has(
        &|n| matches!(n, EmissionNote::NoWindingCapacitance { parts }
        if parts.contains(&"L9".to_string()))
    ));
    assert!(has(
        &|n| matches!(n, EmissionNote::SaturationUnknown { parts } if parts == &["L9"])
    ));
}

/// A permeability curve that ends early, one that no network of R, L and C follows, and a core near
/// its saturation are noted.
#[test]
fn a_doubtful_choke_is_noted() {
    let note = |curve: Value| {
        let choke = json!({ "l_m": 1e-3, "l_leak": 1e-5, "r": 0.01, "permeability": curve });
        let mut s = lc_filter();
        s.symbols
            .retain(|s| !["L1", "L2"].contains(&s.name.as_str()));
        let choke = drawn(&[("L9", "cm_choke", choke, &["x1", "y1", "x2", "y2"])]);
        s.symbols.extend(choke.symbols.into_iter().map(|mut y| {
            y.position.y += 100;
            y
        }));
        let f = FilterSettings::new(["y1".into(), "y2".into()]);
        analyse_filter(&s, &f, None).unwrap().notes
    };
    let point = |f: f64, re: f64, im: f64| json!({ "f": f, "mu_re": re, "mu_im": im });
    let good = json!([point(1e4, 1000.0, 1.0), point(1e8, 1000.0, 1.0)]);
    assert_eq!(note(good), []);
    let short = note(json!([point(1e4, 1000.0, 1.0), point(1e6, 1000.0, 1.0)]));
    assert!(matches!(&short[..], [EmissionNote::PermeabilityRange { parts }] if parts == &["L9"]));
    // Above a resonance µ' is negative without a loss: no passive network of this form does that.
    let bad = note(json!([point(1e4, 1000.0, 1.0), point(1e8, -1000.0, 1.0)]));
    let [EmissionNote::PermeabilityFit { part, error }] = &bad[..] else {
        panic!("{bad:?}")
    };
    assert!(part == "L9" && *error > 0.5, "{error}");

    let mut p = passive_run(json!([])).passives[0].clone();
    (p.b_max, p.b_sat) = (Some(0.3), Some(0.4));
    assert!(!p.nearly_saturates() && !p.saturates());
    p.b_max = Some(0.33);
    assert!(p.nearly_saturates() && !p.saturates());
    p.b_max = Some(0.41);
    assert!(p.nearly_saturates() && p.saturates());
}

/// The new keys are errors in a file of version 16, not silently ignored.
#[test]
fn version_17_keys_are_rejected_in_older_versions() {
    let base = || -> Value { serde_json::from_str(HALF_BRIDGE).unwrap() };
    let set = |path: &str, value: Value| {
        let mut v = base();
        let (parent, key) = path.rsplit_once('/').unwrap();
        v.pointer_mut(parent).unwrap()[key] = value;
        v
    };
    let symbols = "/study/schematic/symbols";
    let index = |kind: &str| {
        let v = base();
        let all = v.pointer(symbols).unwrap().as_array().unwrap().clone();
        all.iter().position(|s| s["kind"] == kind).unwrap()
    };
    let mut choke = base();
    let new = json!({ "name": "L9", "kind": "cm_choke", "position": { "x": 200, "y": 200 },
                      "params": { "l_m": 1e-3, "l_leak": 1e-6, "r": 0.01 } });
    choke
        .pointer_mut(symbols)
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(new);
    let mut coil = base();
    let new = json!({ "name": "L9", "kind": "inductor", "position": { "x": 200, "y": 200 },
                      "params": { "l": 1e-3, "i0": 0.0 }, "parasitics": { "r_par": 1e3 } });
    coil.pointer_mut(symbols)
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(new);
    let passive = json!([{ "symbol": "C1", "type": "capacitor", "esr": 0.1, "r_th": 1.0 }]);
    let filter = json!({ "converter": ["a", "b"] });
    let _ = index("capacitor");
    for (mut v, what) in [
        (choke, "cm_choke"),
        (coil, "r_par"),
        (set("/study/analysis/passives", passive), "passives"),
        (set("/study/analysis/emc/filter", filter), "filter"),
        (set("/study/analysis/emc/edges/r_th", json!(2.0)), "edges"),
    ] {
        let e = Project::from_json(&v.to_string()).unwrap_err().to_string();
        assert!(e.contains(what) && e.contains("added in version 17"), "{e}");
        v["format_version"] = json!(17);
        let doc = ProjectDocument::from_json(&v.to_string()).unwrap();
        let text = doc.to_json().unwrap();
        assert_eq!(ProjectDocument::from_json(&text).unwrap(), doc);
    }
}

/// The half bridge with IGBTs of the library instead of its MOSFETs.
fn igbt_bridge() -> (Schematic, EmcSettings) {
    let (p, mut emc) = half_bridge();
    let Study::Circuit { mut schematic, .. } = p.study else {
        unreachable!()
    };
    for s in &mut schematic.symbols {
        if let SymbolData::Mosfet { gate, .. } = &s.data {
            let igbt = json!({ "r_on": 0.03, "r_off": 1e8, "v_ce0": 0.9, "gate": gate,
                               "diode": { "r_on": 0.02, "v_f0": 1.3 } });
            let mut new = serde_json::to_value(&*s).unwrap();
            new["kind"] = json!("igbt");
            new["params"] = igbt;
            *s = serde_json::from_value(new).unwrap();
        }
    }
    let edges = emc.edges.as_mut().unwrap();
    edges.device = None;
    edges.igbt = jouleon_library::find_detailed_igbt("example-detailed-igbt-1200v");
    (schematic, emc)
}

/// Real edges of IGBTs: the losses heat the junctions as entered, the supply covers them, and a record
/// without a diode cannot replace a drawn one.
#[test]
fn igbts_with_real_edges() {
    let (schematic, mut emc) = igbt_bridge();
    let run = |emc: &EmcSettings| {
        let context = EmissionContext::default();
        analyse_emission(&schematic, emc, &context, &mut |_| Control::Continue)
    };
    emc.edges.as_mut().unwrap().r_th = Some(0.5);
    let r = run(&emc).unwrap();
    assert_eq!(r.devices.len(), 2);
    for d in &r.devices {
        // 15 A for half of the time cost at least 15 A·0.9 V/2 in the switch or its diode.
        assert!(d.p > 6.0 && d.p < 300.0, "{d:?}");
        assert!((d.t_j - 25.0 - 0.5 * d.p).abs() < 1.0, "{d:?}");
    }
    let edges = emc.edges.as_mut().unwrap();
    edges.igbt.as_mut().unwrap().diode = None;
    let e = run(&emc).unwrap_err().to_string();
    assert!(e.contains("has no diode"), "{e}");
}

/// The circuit of the EMC analysis contains the core loss of a choke and the drawn series
/// resistance of a capacitor; the input power counts only what is missing.
#[test]
fn losses_in_the_circuit_do_not_count_twice() {
    let (p, emc) = half_bridge();
    let Study::Circuit { mut schematic, .. } = p.study.clone() else {
        unreachable!()
    };
    let ideal = EmcSettings { edges: None, ..emc };
    let is_c =
        |s: &&mut jouleon_io::schematic::Symbol| matches!(s.data, SymbolData::Capacitor { .. });
    let c = schematic.symbols.iter_mut().find(is_c).unwrap();
    c.parasitics.esr = Some(0.01);
    let name = c.name.clone();
    let run = |esr: f64| {
        let parts: Vec<jouleon_io::PassivePart> = serde_json::from_value(json!([
            { "symbol": name, "type": "capacitor", "esr": esr, "r_th": 0.0 }
        ]))
        .unwrap();
        let context = EmissionContext {
            passives: &parts,
            t_ambient: 25.0,
        };
        let go = &mut |_| Control::Continue;
        analyse_emission(&schematic, &ideal, &context, go).unwrap()
    };
    let r = run(0.04);
    let l = r.passives.iter().find(|l| l.symbol == name).unwrap();
    close(l.esr, 0.04 * l.i_rms * l.i_rms, 1e-12);
    close(l.in_circuit, 0.01 * l.i_rms * l.i_rms, 1e-12);
    let supply = r.supply.unwrap().p;
    close(r.input_power().unwrap(), supply + 0.75 * l.esr, 1e-12);
    close(r.total_loss(), l.esr, 1e-12);
    close(
        r.loss_share().unwrap(),
        l.esr / r.input_power().unwrap(),
        1e-12,
    );
    // All of a smaller loss is in the circuit.
    let r = run(0.005);
    close(r.passives[0].in_circuit, r.passives[0].esr, 1e-12);
    close(r.input_power().unwrap(), r.supply.unwrap().p, 1e-12);
}
