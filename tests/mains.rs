//! Mains current of a drawn circuit (jouleon/jouleon#449, #420) against closed forms.

use std::f64::consts::{PI, SQRT_2};

use jouleon_core::circuit::Control;
use jouleon_io::mains::{
    analyse_mains, fundamental_frequency, MainsAnalysis, MainsNote, MainsPhase, MainsSettings,
};
use jouleon_io::schematic::Schematic;
use jouleon_io::{simulate_schematic, CircuitAnalysis, CircuitRun};
use jouleon_library::find_harmonic_limit;
use serde_json::{json, Value};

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

/// Load current of the rectifier in A.
const I_D: f64 = 10.0;

fn source(amplitude: f64, phase: f64) -> Value {
    json!({ "waveform": { "Sine": { "offset": 0.0, "amplitude": amplitude, "f": 50.0,
                                    "phase": phase } } })
}

fn simulated(s: &Schematic) -> CircuitRun {
    let analysis = CircuitAnalysis {
        t_stop: 60e-3,
        h_max: 20e-6,
        ..CircuitAnalysis::default()
    };
    simulate_schematic(s, &analysis, &mut |_| Control::Continue).unwrap()
}

fn settings(limit: Option<&str>) -> MainsSettings {
    MainsSettings {
        range: [0.0, 60e-3],
        f_1: Some(50.0),
        limit: limit.map(|id| find_harmonic_limit(id).unwrap()),
        r_sce: None,
    }
}

/// Bridge rectifier with a smooth direct current at 325 V, 50 Hz. The source counts its current into its
/// positive end, so that of the device is −I(V1).
fn rectifier() -> CircuitRun {
    let diode = json!({ "r_on": 1e-3, "v_f0": 0.0, "r_off": 1e7 });
    simulated(&drawn(&[
        ("V1", "voltage_source", source(325.0, 0.0), &["a", "0"]),
        ("D1", "diode", diode.clone(), &["a", "p"]),
        ("D2", "diode", diode.clone(), &["0", "p"]),
        ("D3", "diode", diode.clone(), &["m", "a"]),
        ("D4", "diode", diode, &["m", "0"]),
        (
            "I1",
            "current_source",
            json!({ "waveform": { "Dc": { "value": I_D } } }),
            &["p", "m"],
        ),
    ]))
}

fn analysed(run: &CircuitRun, s: &MainsSettings) -> MainsAnalysis {
    let v = run.signal("V(a)").unwrap().0;
    let i = run.signal("-1*I(V1)").unwrap().0;
    analyse_mains(&run.waveforms.times, &[MainsPhase { v: &v, i: &i }], s).unwrap()
}

/// The line current is a square wave of ±I_d (Mohan, Undeland, Robbins, *Power Electronics*, 3rd ed.,
/// section 5-3): I_n = 2·√2/π·I_d/n for odd n, THD = √(π²/8 − 1) = 48.34 % (47.3 % up to the order 40),
/// cos φ_1 = 1, λ = 2·√2/π = 0.900, P = 2/π·V̂·I_d.
#[test]
fn a_bridge_rectifier_with_a_smooth_current() {
    let run = rectifier();
    let r = analysed(&run, &settings(Some("iec61000-3-2-class-a")));
    let p = &r.phases[0];
    let fundamental = 2.0 * SQRT_2 / PI * I_D;
    for (k, i) in p.current.harmonics.iter().enumerate() {
        let n = k + 1;
        let want = if n % 2 == 1 {
            fundamental / n as f64
        } else {
            0.0
        };
        assert!((i - want).abs() < 2e-3 * I_D, "{n}: {i} {want}");
    }
    let near = |got: f64, want: f64| assert!((got / want - 1.0).abs() < 3e-3, "{got} {want}");
    let sum: f64 = (3..=39).step_by(2).map(|n| 1.0 / (n * n) as f64).sum();
    near(p.power.thd_i.unwrap(), sum.sqrt());
    near(p.power.cos_phi_1.unwrap(), 1.0);
    near(p.power.power_factor.unwrap(), 2.0 * SQRT_2 / PI);
    near(r.total.p, 2.0 / PI * 325.0 * I_D);

    // Order 3: 3.00 A against 2.30 A of class A.
    let c = p.comparison.as_ref().unwrap();
    near(c.orders[1].current, fundamental / 3.0);
    assert_eq!(c.orders[1].limit, Some(2.30));
    assert!(c.orders[1].margin.unwrap() < 0.0);
    assert!(r.notes.is_empty(), "{:?}", r.notes);
}

/// Resistor and inductor at a sine: I = V/|Z|, φ = atan(ωL/R), three phases carry three times the power.
#[test]
fn three_phases_with_a_lagging_current() {
    let parts = |k: usize| {
        let names = [["V1", "R1", "L1"], ["V2", "R2", "L2"], ["V3", "R3", "L3"]][k];
        let nets = [["a", "x"], ["b", "y"], ["c", "z"]][k];
        let phase = -2.0 * PI / 3.0 * k as f64;
        [
            (
                names[0],
                "voltage_source",
                source(325.0, phase),
                vec![nets[0], "0"],
            ),
            (
                names[1],
                "resistor",
                json!({ "r": 10.0 }),
                vec![nets[0], nets[1]],
            ),
            (
                names[2],
                "inductor",
                json!({ "l": 10e-3, "i0": 0.0 }),
                vec![nets[1], "0"],
            ),
        ]
    };
    let all: Vec<_> = (0..3).flat_map(parts).collect();
    let all: Vec<(&str, &str, Value, &[&str])> = all
        .iter()
        .map(|(n, k, v, p)| (*n, *k, v.clone(), p.as_slice()))
        .collect();
    let run = simulated(&drawn(&all));
    assert_eq!(fundamental_frequency(&run.netlist.circuit), Some(50.0));
    let y: Vec<_> = [("V(a)", "I(R1)"), ("V(b)", "I(R2)"), ("V(c)", "I(R3)")]
        .map(|(v, i)| (run.signal(v).unwrap().0, run.signal(i).unwrap().0))
        .into();
    let phases: Vec<MainsPhase> = y.iter().map(|(v, i)| MainsPhase { v, i }).collect();
    let s = MainsSettings {
        range: [40e-3, 60e-3],
        ..settings(None)
    };
    let r = analyse_mains(&run.waveforms.times, &phases, &s).unwrap();
    let x = 2.0 * PI * 50.0 * 10e-3;
    let z = 10f64.hypot(x);
    let i = 325.0 / SQRT_2 / z;
    let near = |got: f64, want: f64| assert!((got / want - 1.0).abs() < 2e-3, "{got} {want}");
    for p in &r.phases {
        near(p.power.i_1, i);
        near(p.power.cos_phi_1.unwrap(), 10.0 / z);
        assert!(p.comparison.is_none());
    }
    near(r.total.p, 3.0 * i * i * 10.0);
    near(r.total.q_1, 3.0 * i * i * x);
    near(r.total.power_factor.unwrap(), 10.0 / z);
}

#[test]
fn notes_and_errors() {
    let run = rectifier();
    // 10 A is outside the range of IEC 61000-3-12, and no short-circuit ratio is given.
    let r = analysed(&run, &settings(Some("iec61000-3-12-single-phase")));
    assert!(matches!(
        r.notes[..],
        [MainsNote::OtherCurrentRange { .. }, MainsNote::LowestRatio { r_sce }] if r_sce == 33.0
    ));
    let mut s = settings(Some("iec61000-3-12-single-phase"));
    s.r_sce = Some(120.0);
    assert_eq!(analysed(&run, &s).notes.len(), 1);

    let t = &run.waveforms.times;
    assert!(analyse_mains(t, &[], &settings(None)).is_err());
    let v = run.signal("V(a)").unwrap().0;
    // A current that grows by 10 % per period, and a supply with 5 % of the 5th harmonic.
    let i: Vec<f64> = t.iter().zip(&v).map(|(t, v)| v * (1.0 + 5.0 * t)).collect();
    let bad: Vec<f64> = t
        .iter()
        .zip(&v)
        .map(|(t, v)| v + 16.0 * (500.0 * PI * t).sin())
        .collect();
    let r = analyse_mains(t, &[MainsPhase { v: &bad, i: &i }], &settings(None)).unwrap();
    assert!(matches!(
        r.notes[..],
        [
            MainsNote::NotSettled { .. },
            MainsNote::DistortedSupply { .. }
        ]
    ));
    // An inrush in the first period only, and the same run without it.
    let start = t[0] + 0.02;
    let inrush: Vec<f64> = t
        .iter()
        .zip(&v)
        .map(|(t, v)| if *t < start { 5.0 * v } else { *v })
        .collect();
    let mut s = settings(None);
    s.range = [t[0], t[t.len() - 1]];
    let notes = |i: &[f64]| {
        analyse_mains(t, &[MainsPhase { v: &v, i }], &s)
            .unwrap()
            .notes
    };
    assert!(
        matches!(notes(&inrush)[..], [MainsNote::NotSettled { change }] if (change - 4.0).abs() < 0.01)
    );
    assert_eq!(notes(&v), []);
    assert!(run.signal("V(nothing)").is_err());
}
