//! SPICE subset import: suffix table, every supported card, errors with line numbers, and an
//! imported RC netlist simulated by the core against the closed-form reference case
//! `tests/reference/transient/rc-step` (expected values read from its case.json).

use jouleon_core::circuit::{
    Circuit, ElementKind, InitialCondition, IntegrationMethod, NodeId, Pwm, Waveform,
};
use jouleon_io::spice::{parse, parse_value, SpiceError, Tran};
use serde_json::Value;

const RC_CASE: &str = include_str!("shared/reference/transient/rc-step/case.json");

fn err(text: &str) -> SpiceError {
    parse(text).unwrap_err()
}

#[test]
fn suffix_table() {
    let table: &[(&str, f64)] = &[
        ("1", 1.0),
        ("-2.5", -2.5),
        ("+.5", 0.5),
        ("3.", 3.0),
        ("1e3", 1e3),
        ("1E-3", 1e-3),
        ("2.5e+2", 250.0),
        ("1f", 1e-15),
        ("1p", 1e-12),
        ("1n", 1e-9),
        ("1u", 1e-6),
        ("1µ", 1e-6),
        // The Greek letter U+03BC instead of the micro sign U+00B5.
        ("10\u{3bc}F", 1e-5),
        ("10\u{b5}F", 1e-5),
        ("1m", 1e-3),
        ("1k", 1e3),
        ("1meg", 1e6),
        ("1MEG", 1e6),
        ("1Meg", 1e6),
        ("1g", 1e9),
        ("1t", 1e12),
        ("1M", 1e-3),  // SPICE: M is milli
        ("1F", 1e-15), // SPICE: F is femto
        ("10uF", 10e-6),
        ("2.2mH", 2.2e-3),
        ("4.7kOhm", 4.7e3),
        ("1megohm", 1e6),
        ("5V", 5.0),
        ("10ms", 10e-3),
        ("1e3k", 1e6),
        ("100nF", 100e-9),
    ];
    for &(s, want) in table {
        let got = parse_value(s).unwrap_or_else(|| panic!("{s}"));
        assert!(
            (got - want).abs() <= 1e-15 * want.abs(),
            "{s}: {got} != {want}"
        );
    }
    for bad in [
        "", "k", "-", ".", "1mil", "1u5", "1e999", "abc", "1.2.3", "1k-",
    ] {
        assert_eq!(parse_value(bad), None, "{bad}");
    }
}

#[test]
fn passive_cards_comments_continuation_and_case() {
    let n = parse(
        "RC test netlist\n\
         * a comment line\n\
         V1 IN 0 DC 10 ; inline comment\n\
         r1 in out\n\
         + 1k\n\
         C1 out GND 1uF IC=2.5\n\
         L1 out x 2.2mH ic = -1\n\
         R2 x 0 10\n\
         \n\
         .TRAN 10u 5m 0 1u UIC\n\
         .end\n\
         this line is after .end and ignored\n",
    )
    .unwrap();
    assert_eq!(n.title, "RC test netlist");
    let mut c = Circuit::new();
    let (inp, out, x) = (c.add_node("in"), c.add_node("out"), c.add_node("x"));
    c.voltage_source("V1", inp, NodeId::GROUND, Waveform::Dc { value: 10.0 })
        .resistor("r1", inp, out, 1e3)
        .capacitor("C1", out, NodeId::GROUND, 1e-6, 2.5)
        .inductor("L1", out, x, 2.2e-3, -1.0)
        .resistor("R2", x, NodeId::GROUND, 10.0);
    assert_eq!(n.circuit, c);
    assert_eq!(
        n.tran,
        Some(Tran {
            t_step: 10e-6,
            t_stop: 5e-3,
            t_start: 0.0,
            t_max: Some(1e-6),
            uic: true,
        })
    );
    let t = n.tran.unwrap();
    let o = t.transient_options(IntegrationMethod::Trapezoidal).unwrap();
    assert_eq!(
        (o.t_stop, o.h, o.initial),
        (5e-3, 1e-6, InitialCondition::Elements)
    );
    let s = t.switching_options();
    assert_eq!((s.t_stop, s.h_max, s.record_from), (5e-3, 1e-6, 0.0));
}

fn source(spec: &str) -> Waveform {
    let n = parse(&format!("t\nV1 a 0 {spec}\nR1 a 0 1\n")).unwrap();
    match &n.circuit.elements[0].kind {
        ElementKind::VoltageSource(w) => w.clone(),
        k => panic!("{k:?}"),
    }
}

#[test]
fn source_waveforms() {
    assert_eq!(source(""), Waveform::Dc { value: 0.0 });
    assert_eq!(source("5"), Waveform::Dc { value: 5.0 });
    assert_eq!(source("dc 12V"), Waveform::Dc { value: 12.0 });
    assert_eq!(
        source("PULSE(0 5 1u 0 0 2u 10u)"),
        Waveform::Pulse {
            v_low: 0.0,
            v_high: 5.0,
            delay: 1e-6,
            width: 2e-6,
            period: 10e-6,
        }
    );
    // Five values: pulse width and period default to TSTOP (ngspice manual), a step.
    assert_eq!(
        source("PULSE(-1 5 3u 0 0)"),
        Waveform::Step {
            v0: -1.0,
            v1: 5.0,
            t0: 3e-6,
        }
    );
    assert_eq!(
        source("sin(1 2 50 0 0 90)"),
        Waveform::Sine {
            offset: 1.0,
            amplitude: 2.0,
            f: 50.0,
            phase: std::f64::consts::FRAC_PI_2,
        }
    );
    assert_eq!(
        source("SIN 0 325 50"),
        Waveform::Sine {
            offset: 0.0,
            amplitude: 325.0,
            f: 50.0,
            phase: 0.0,
        }
    );
    assert_eq!(
        source("PWL(0 0 1m 1 2m 0)"),
        Waveform::Pwl {
            points: vec![(0.0, 0.0), (1e-3, 1.0), (2e-3, 0.0)],
        }
    );
    let n = parse("t\nI1 0 a PULSE 0 2 0 0 0 1m 2m\nR1 a 0 1\n").unwrap();
    assert!(matches!(
        n.circuit.elements[0].kind,
        ElementKind::CurrentSource(Waveform::Pulse { .. })
    ));
}

#[test]
fn switch_and_diode_cards() {
    let n = parse(
        "buck stage\n\
         Vin in 0 48\n\
         Vg g 0 PULSE(0 10 0 0 0 2.5u 10u)\n\
         S1 in sw g 0 SMOD\n\
         D1 0 sw DMOD\n\
         L1 sw out 10u\n\
         R1 out 0 1\n\
         .model SMOD SW(RON=10m ROFF=1meg VT=5 VH=1)\n\
         .model DMOD D(Ron=5m Roff=1meg Vfwd=0.7)\n",
    )
    .unwrap();
    let e = &n.circuit.elements;
    assert_eq!(
        e[2].kind,
        ElementKind::Switch {
            r_on: 10e-3,
            r_off: 1e6,
            gate: Pwm::new(1.0 / 10e-6, 2.5e-6 / 10e-6),
        }
    );
    assert_eq!(
        e[3].kind,
        ElementKind::Diode {
            r_on: 5e-3,
            r_off: 1e6,
            v_f0: 0.7,
        }
    );
    // Diode: anode 0, cathode sw.
    assert_eq!(
        (e[3].a, e[3].b),
        (NodeId::GROUND, n.circuit.node("sw").unwrap())
    );
    // The control source stays in the circuit.
    assert_eq!(e[1].name, "Vg");
}

#[test]
fn switch_gate_mapping_variants() {
    let gate = |vg: &str, ctrl: &str, model: &str| {
        let n = parse(&format!(
            "t\nV1 a 0 1\nVg g 0 {vg}\nS1 a b {ctrl} M\nR1 b 0 1\n.model M SW({model})\n"
        ))?;
        Ok::<_, SpiceError>(match &n.circuit.elements[2].kind {
            ElementKind::Switch { gate, .. } => gate.clone(),
            k => panic!("{k:?}"),
        })
    };
    // Delay → phase; defaults RON = 1, VT = 0.
    let g = gate("PULSE(0 1 2u 0 0 3u 10u)", "g 0", "").unwrap();
    assert_eq!(
        g,
        Pwm {
            phase: 2e-6 / 10e-6,
            ..Pwm::new(1.0 / 10e-6, 3e-6 / 10e-6)
        }
    );
    // Inverted pulse (on outside the pulse): complementary.
    let g = gate("PULSE(5 0 0 0 0 4u 10u)", "g 0", "VT=2.5").unwrap();
    assert_eq!(g, Pwm::new(1.0 / 10e-6, 4e-6 / 10e-6).complement());
    // Reversed control nodes negate the control voltage.
    let g = gate("PULSE(0 5 0 0 0 4u 10u)", "0 g", "VT=-2.5").unwrap();
    assert_eq!(g, Pwm::new(1.0 / 10e-6, 4e-6 / 10e-6).complement());
    // Not crossing the thresholds, td + pw > per, no PULSE source: errors on the S line.
    for (vg, model) in [
        ("PULSE(0 5 0 0 0 4u 10u)", "VT=6"),
        ("PULSE(0 5 0 0 0 4u 10u)", "VT=2.5 VH=3"),
        ("PULSE(0 5 7u 0 0 4u 10u)", ""),
        ("DC 5", ""),
    ] {
        let e = gate(vg, "g 0", model).unwrap_err();
        assert_eq!(e.line, 4, "{vg} {model}: {e}");
    }
    let e = gate("PULSE(0 5 0 0 0 4u 10u)", "a 0", "").unwrap_err();
    assert!(e.message.contains("control nodes"), "{e}");
}

#[test]
fn errors_name_the_line() {
    let cases: &[(&str, usize, &str)] = &[
        ("t\nR1 a 0 1\nQ1 c b e NPN\n", 3, "unsupported card"),
        (
            "t\nR1 a 0 1\n.include models.lib\n",
            3,
            "unsupported directive",
        ),
        ("t\nX1 a b sub\n", 2, "unsupported card"),
        ("t\nR1 a 0 1k2\n", 2, "not a number"),
        ("t\nR1 a 0\n", 2, "fields"),
        ("t\nR1 a 0 1 2\n", 2, "fields"),
        ("t\n+ 1k\n", 2, "continuation"),
        ("t\nR1 a 0 1\nr1 a 0 2\n", 3, "used twice"),
        ("t\nD1 a 0 NOPE\nR1 a 0 1\n", 2, "unknown model"),
        (
            "t\nD1 a 0 M\n.model M D(IS=1e-14)\n",
            3,
            "unsupported D model parameter",
        ),
        ("t\n.model M NPN(BF=100)\n", 2, "unsupported model type"),
        ("t\n.model M D()\n.model m D()\n", 3, "defined twice"),
        ("t\nV1 a 0 PULSE(0 1 0 1n 1n 1u 2u)\n", 2, "rise and fall"),
        ("t\nV1 a 0 PULSE(0 1 0 0 0 1u)\n", 2, "PULSE"),
        ("t\nV1 a 0 PULSE(0 1 -1u 0 0)\n", 2, "td >= 0"),
        ("t\nV1 a 0 PULSE(0 1 0 1n 0)\n", 2, "rise and fall"),
        ("t\nV1 a 0 PULSE(0 1 0 0)\n", 2, "PULSE"),
        ("t\nV1 a 0 DC 1 SIN(0 1 50)\n", 2, "either a DC value"),
        ("t\nV1 a 0 AC 1\n", 2, "unsupported source"),
        ("t\nV1 a 0 SIN(0 1 50 1m)\n", 2, "SIN delay"),
        ("t\nV1 a 0 PWL(0 1 1m)\n", 2, "PWL"),
        ("t\nC1 a 0 1u TC=1\n", 2, "unsupported parameter"),
        ("t\nC1 a 0 1u IC\n", 2, "key=value"),
        ("t\n.tran 1u\n", 2, ".tran"),
        ("t\n.tran 1u 1m\n.tran 1u 2m\n", 3, "second .tran"),
        // Values the core rejects, reported on the element's line.
        ("t\nR1 a 0 1\nR2 a 0 -5\n", 3, "R2.r"),
        ("t\nR1 a a 1\n", 2, "terminals"),
        ("t\nV1 a 0 PWL(1 0 0 1)\n", 2, "strictly increasing"),
    ];
    for &(text, line, needle) in cases {
        let e = parse(text).expect_err(text);
        assert_eq!(e.line, line, "{text:?}: {e}");
        assert!(e.message.contains(needle), "{text:?}: {e}");
    }
    // Column of the offending token.
    let e = err("t\nR1 a 0 1k2\n");
    assert_eq!(e.column, 8);
    assert_eq!(e.to_string(), "line 2, column 8: \"1k2\" is not a number");
    let e = err("t\nR1 a 0\n+ 1k 2\n");
    assert_eq!((e.line, e.column), (3, 6));
}

#[test]
fn malformed_input_does_not_panic() {
    let text = "t\nV1 in 0 PULSE(0 10 0 0 0 1u 2u)\nS1 in a in 0 M\nD1 0 a D\nC1 a 0 1u IC=1\n\
                .model M SW(RON=1 ROFF=1meg)\n.model D D(VF=0.7)\n.tran 1u 1m UIC\n";
    for (k, _) in text.char_indices() {
        let _ = parse(&text[..k]);
    }
    for bad in [
        "", "\n", "t", "t\n=", "t\n= = =", "t\n.", "t\n+", "t\n(((", "\u{feff}",
    ] {
        let _ = parse(bad);
    }
    assert!(parse("").unwrap().circuit.elements.is_empty());
}

#[test]
fn transient_options_reject_a_start_time() {
    let n = parse("t\nR1 a 0 1\n.tran 1u 1m 0.5m\n").unwrap();
    let t = n.tran.unwrap();
    assert!(t.transient_options(IntegrationMethod::Bdf2).is_err());
    assert_eq!(t.switching_options().record_from, 0.5e-3);
    let o = parse("t\nR1 a 0 1\n.tran 1u 1m\n").unwrap().tran.unwrap();
    let o = o.transient_options(IntegrationMethod::Bdf2).unwrap();
    assert_eq!((o.h, o.initial), (1e-6, InitialCondition::OperatingPoint));
}

/// `transient/rc-step`: 10 V DC, R = 1 kΩ, C = 1 µF (τ = 1 ms), v_c(0) = 0 (`UIC`),
/// t_stop = 5 ms, largest step = dt_max = 10 µs from the case. The imported circuit is
/// simulated by the core's adaptive transient (`Circuit::switching_transient` with
/// `Tran::switching_options`, h_max = dt_max, the core default rel_tol 1e-4); probes and
/// expected values from the case.json. (The fixed-step `Circuit::transient` at h = τ/100 is
/// not used: its first backward-Euler step alone leaves an error of about (h/τ)²/2·V = 5e-4 V,
/// above the case's rel 1e-4 at t = 0.1 ms.)
#[test]
fn rc_netlist_matches_reference_case() {
    let n = parse(
        "RC step (tests/reference/transient/rc-step)\n\
         V1 in 0 DC 10\n\
         R1 in out 1k\n\
         C1 out 0 1uF IC=0\n\
         .tran 10u 5m 0 10u UIC\n\
         .end\n",
    )
    .unwrap();
    let case: Value = serde_json::from_str(RC_CASE).unwrap();
    let input = &case["input"];
    let tran = n.tran.unwrap();
    assert!(tran.uic);
    assert_eq!(tran.t_stop, input["t_stop"].as_f64().unwrap());
    assert_eq!(tran.h(), input["dt_max"].as_f64().unwrap());
    let r = n
        .circuit
        .switching_transient(&tran.switching_options(), None)
        .unwrap();
    let v_c = r.voltage(n.circuit.node("out").unwrap());
    let i_r = n
        .circuit
        .elements
        .iter()
        .position(|e| e.name == "R1")
        .map(|j| r.element_currents[j].clone())
        .unwrap();
    let times: Vec<f64> = input["sample_times"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_f64().unwrap())
        .collect();
    for e in case["expected"].as_array().unwrap() {
        let path = e["path"].as_str().unwrap();
        let mut parts = path.trim_start_matches("/samples/").split('/');
        let probe = parts.next().unwrap();
        let k: usize = parts.next().unwrap().parse().unwrap();
        let got = match probe {
            "v_c" => r.value_at(&v_c, times[k]),
            "i_r" => r.value_at(&i_r, times[k]),
            p => panic!("{p}"),
        };
        let want = e["value"].as_f64().unwrap();
        let tol = match (e["rel_tol"].as_f64(), e["abs_tol"].as_f64()) {
            (Some(rel), _) => rel * want.abs(),
            (None, Some(abs)) => abs,
            _ => panic!("{e}"),
        };
        assert!(
            (got - want).abs() <= tol,
            "{path}: {got} vs {want} (±{tol})"
        );
    }
}
