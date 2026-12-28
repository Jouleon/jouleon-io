//! EMC analysis of converters with a low repetition frequency: sine PWM and the AC mains, read by a
//! calculated CISPR 16 receiver (jouleon/jouleon#448). The receiver itself is checked in `jouleon-core`
//! (`tests/emc_receiver.rs`).

use jouleon_core::circuit::Control;
use jouleon_core::emc::{DetectorKind, Trace};
use jouleon_io::emc::{analyse_emission, Detector, EmcSettings, EmissionAnalysis, EmissionContext};
use jouleon_io::schematic::Schematic;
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

fn lisn(l: f64) -> Value {
    json!({ "l": l, "c_supply": 1e-6, "c_couple": 1e-7, "r_measure": 50.0, "r_bleed": 1e6 })
}

fn capacitor(c: f64) -> Value {
    json!({ "c": c, "v0": 0.0 })
}

fn run(s: &Schematic, limit: &str) -> EmissionAnalysis {
    let emc = EmcSettings {
        limits: vec![limit.into()],
        ..EmcSettings::default()
    };
    let context = EmissionContext::default();
    analyse_emission(s, &emc, &context, &mut |_| Control::Continue).unwrap()
}

/// Half bridge of 10 kHz on 400 V with sine PWM of 500 Hz, or with a constant duty cycle.
fn half_bridge(sine: Value) -> Schematic {
    let gate = |complementary: bool| {
        json!({ "r_on": 0.02, "r_off": 1e7, "gate": { "f_sw": 10e3, "duty": 0.5, "phase": 0.0,
                "t_dead": 0.0, "complementary": complementary, "sine": sine } })
    };
    drawn(&[
        (
            "V1",
            "voltage_source",
            json!({ "waveform": { "Dc": { "value": 400.0 } } }),
            &["s1", "0"],
        ),
        ("LISN1", "lisn", lisn(50e-6), &["s1", "0", "p", "n", "0"]),
        ("C1", "capacitor", capacitor(100e-6), &["p", "n"]),
        ("Q1", "switch", gate(false), &["p", "sw"]),
        ("Q2", "switch", gate(true), &["sw", "n"]),
        (
            "L1",
            "inductor",
            json!({ "l": 1e-3, "i0": 0.0 }),
            &["sw", "out"],
        ),
        ("R1", "resistor", json!({ "r": 20.0 }), &["out", "n"]),
        ("C2", "capacitor", capacitor(1e-10), &["sw", "0"]),
    ])
}

/// Sine PWM of 500 Hz repeats with it: the detectors read different levels, and every limit line gets that of
/// its own detector.
#[test]
fn sine_pwm_is_read_by_a_receiver() {
    let sine = json!({ "amplitude": 0.4, "f_m": 500.0, "angle": 0.0 });
    let r = run(&half_bridge(sine), "cispr11-group1-class-a");
    let receiver = r.receiver.as_ref().unwrap();
    assert!((receiver.f_0 - 500.0).abs() < 1e-6);
    assert_eq!(r.disturbance, receiver.disturbance(DetectorKind::Peak));
    let quasi_peak = r.reading(Detector::QuasiPeak);
    let average = r.reading(Detector::Average);
    let of = |d: &jouleon_core::emc::Disturbance| d.levels(Trace::Line1).to_vec();
    let (p, q, a) = (of(&r.disturbance), of(&quasi_peak), of(&average));
    assert!((0..p.len()).all(|k| p[k] >= q[k] - 0.01 && q[k] >= a[k] - 0.01));
    // Sine PWM spreads every multiple of 10 kHz into side lines, whose sum changes over the 2 ms: the
    // average is below the peak.
    let middle: Vec<usize> = (0..p.len())
        .filter(|&k| (1e6..1e7).contains(&r.disturbance.f[k]))
        .collect();
    let mean = middle.iter().map(|&k| p[k] - a[k]).sum::<f64>() / middle.len() as f64;
    assert!(mean > 1.0, "{mean} dB");

    // Class A above 500 kHz: 73 dBµV quasi-peak, 60 dBµV average.
    for (m, reading, limit) in [(&r.margins[0], &q, 73.0), (&r.margins[1], &a, 60.0)] {
        let find = |w: &&jouleon_core::emc::Margin| w.trace == Trace::Line1 && w.f > 6e5;
        let Some(w) = m.worst.iter().find(find) else {
            continue;
        };
        let k = r.disturbance.f.iter().position(|f| *f == w.f).unwrap();
        assert!((w.margin - (limit - reading[k])).abs() < 1e-9, "{w:?}");
    }
    assert_eq!(r.repeat_change, 0.0);
}

/// A modulation of 1 ppm changes nothing, but the period is that of 500 Hz instead of 10 kHz: both ways
/// of the calculation give the same readings.
#[test]
fn a_long_period_gives_the_readings_of_a_short_one() {
    let long = json!({ "amplitude": 1e-6, "f_m": 500.0, "angle": 0.0 });
    let [long, short] = [long, Value::Null].map(|s| run(&half_bridge(s), "fcc15-class-b"));
    assert!((short.receiver.as_ref().unwrap().f_0 - 10e3).abs() < 1e-3);
    let mut worst = 0.0f64;
    let mut n = 0;
    for detector in [Detector::QuasiPeak, Detector::Average] {
        let [l, s] = [&long, &short].map(|r| r.reading(detector));
        for (k, f) in s.f.iter().enumerate() {
            // On a harmonic of 10 kHz with a high level.
            let on = (f / 10e3 - (f / 10e3).round()).abs() < 1e-6;
            let level = s.levels(Trace::Line1)[k];
            let Some(j) = l.f.iter().position(|x| (x / f - 1.0).abs() < 1e-6) else {
                continue;
            };
            if on && level > 40.0 {
                let e = (l.levels(Trace::Line1)[j] - level).abs();
                worst = worst.max(e);
                n += 1;
            }
        }
    }
    println!("{n} readings, largest deviation {worst} dB");
    assert!(n > 100 && worst < 0.2, "{n} {worst}");
}

/// A bridge rectifier at 230 V and 50 Hz, where only diodes switch.
#[test]
fn a_rectifier_at_the_mains() {
    let mains = json!({ "waveform": { "Sine": { "offset": 0.0, "amplitude": 325.0, "f": 50.0,
                                                 "phase": 0.0 } } });
    let diode = json!({ "r_on": 0.02, "v_f0": 0.8, "r_off": 1e7 });
    let s = drawn(&[
        ("V1", "voltage_source", mains, &["s1", "0"]),
        ("LISN1", "lisn", lisn(50e-6), &["s1", "0", "l", "n", "0"]),
        (
            "L1",
            "inductor",
            json!({ "l": 2e-3, "i0": 0.0 }),
            &["l", "a"],
        ),
        ("D1", "diode", diode.clone(), &["a", "p"]),
        ("D2", "diode", diode.clone(), &["n", "p"]),
        ("D3", "diode", diode.clone(), &["m", "a"]),
        ("D4", "diode", diode, &["m", "n"]),
        ("C1", "capacitor", capacitor(470e-6), &["p", "m"]),
        ("R1", "resistor", json!({ "r": 100.0 }), &["p", "m"]),
        ("C2", "capacitor", capacitor(1e-9), &["m", "0"]),
    ]);
    let r = run(&s, "cispr11-group1-class-b");
    assert!((r.receiver.as_ref().unwrap().f_0 - 50.0).abs() < 1e-6);
    let levels = r.disturbance.levels(Trace::Line1);
    assert!(levels.iter().all(|l| l.is_finite()));
}
