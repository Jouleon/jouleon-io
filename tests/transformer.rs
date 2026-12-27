//! Transformer symbol, netlist, auto-placement and SPICE mapping (V23-CORE-01; four windings
//! V23-CORE-07): data mapping only; the expected circuits are written out by hand.

use jouleon_core::circuit::{Circuit, ElementKind, NodeId, TransformerWinding, Waveform};
use jouleon_io::schematic::write_spice;
use jouleon_io::schematic::{
    pin_offsets, set_symbol_parameter, symbol_parameters, transformer_pin_offsets, GridPoint,
    Rotation, Schematic, Severity, Symbol, SymbolData, SymbolKind, SymbolWinding, Wire,
};
use jouleon_io::spice::parse;

const G: NodeId = NodeId::GROUND;

fn p(x: i32, y: i32) -> GridPoint {
    GridPoint::new(x, y)
}

fn sym(name: &str, data: SymbolData, x: i32, y: i32) -> Symbol {
    Symbol {
        name: name.into(),
        data,
        position: p(x, y),
        rotation: Rotation::R0,
        mirror: false,
        part: None,
        parasitics: Default::default(),
    }
}

fn wire(a: GridPoint, b: GridPoint) -> Wire {
    Wire { points: vec![a, b] }
}

fn sw(turns: f64, r: f64, l_leak: f64) -> SymbolWinding {
    SymbolWinding {
        turns,
        r,
        l_leak,
        i0: 0.0,
    }
}

/// A 20:5 transformer in a circuit with an isolated (ungrounded) secondary.
fn two_winding_circuit() -> Circuit {
    let mut c = Circuit::new();
    let (inp, pri, s1, s2) = (
        c.add_node("in"),
        c.add_node("pri"),
        c.add_node("s1"),
        c.add_node("s2"),
    );
    c.voltage_source(
        "V1",
        inp,
        G,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 10.0,
            f: 1e3,
            phase: 0.0,
        },
    )
    .resistor("R1", inp, pri, 0.5)
    .transformer(
        "T1",
        2e-3,
        &[
            TransformerWinding::new(pri, G, 20.0, 0.05, 2e-6),
            TransformerWinding {
                i0: 0.25,
                ..TransformerWinding::new(s1, s2, 5.0, 0.0, 1e-7)
            },
        ],
        None,
    )
    .resistor("RL", s1, s2, 4.0);
    c
}

/// A centre-tapped 3-winding transformer: windings 2 and 3 share the tap `ct`.
fn centre_tap_circuit() -> Circuit {
    let mut c = Circuit::new();
    let (inp, a2, ct, b3) = (
        c.add_node("in"),
        c.add_node("a2"),
        c.add_node("ct"),
        c.add_node("b3"),
    );
    c.voltage_source("V1", inp, G, Waveform::Dc { value: 1.0 })
        .transformer(
            "TX",
            1e-3,
            &[
                TransformerWinding::new(inp, G, 10.0, 0.1, 1e-6),
                TransformerWinding::new(a2, ct, 2.0, 0.02, 1e-7),
                TransformerWinding::new(ct, b3, 2.0, 0.03, 2e-7),
            ],
            None,
        )
        .resistor("RA", a2, ct, 1.0)
        .resistor("RB", ct, b3, 1.0)
        .resistor("RG", ct, G, 1e3);
    c
}

/// A push-pull transformer with centre-tapped primary (tap `in`) and secondary (tap `m`,
/// grounded through RG), 4 windings in the order of `PushPullTemplate`.
fn push_pull_circuit() -> Circuit {
    let mut c = Circuit::new();
    let (inp, da, db, sb, m, sa) = (
        c.add_node("in"),
        c.add_node("da"),
        c.add_node("db"),
        c.add_node("sb"),
        c.add_node("m"),
        c.add_node("sa"),
    );
    c.voltage_source("V1", inp, G, Waveform::Dc { value: 1.0 })
        .transformer(
            "TP",
            1e-3,
            &[
                TransformerWinding::new(da, inp, 3.0, 0.01, 1e-7),
                TransformerWinding::new(inp, db, 3.0, 0.02, 2e-7),
                TransformerWinding {
                    i0: -0.5,
                    ..TransformerWinding::new(sb, m, 2.0, 0.03, 3e-8)
                },
                TransformerWinding {
                    i0: 0.5,
                    ..TransformerWinding::new(m, sa, 2.0, 0.04, 4e-8)
                },
            ],
            None,
        )
        .resistor("RDA", da, G, 10.0)
        .resistor("RDB", db, G, 20.0)
        .resistor("RSA", sa, m, 1.0)
        .resistor("RSB", sb, m, 2.0)
        .resistor("RG", m, G, 1e3);
    c
}

#[test]
fn pin_tables() {
    let names = |t: &[jouleon_io::schematic::PinDef]| {
        t.iter().map(|p| (p.name, p.x, p.y)).collect::<Vec<_>>()
    };
    assert_eq!(
        names(pin_offsets(SymbolKind::Transformer)),
        [("a1", -2, -2), ("b1", -2, 2), ("a2", 2, -2), ("b2", 2, 2)]
    );
    assert_eq!(
        names(transformer_pin_offsets(3)),
        [
            ("a1", -2, -2),
            ("b1", -2, 2),
            ("a2", 2, -4),
            ("b2", 2, -2),
            ("a3", 2, 2),
            ("b3", 2, 4)
        ]
    );
    assert_eq!(
        names(transformer_pin_offsets(4)),
        [
            ("a1", -2, -4),
            ("b1", -2, -2),
            ("a2", -2, 2),
            ("b2", -2, 4),
            ("a3", 2, -4),
            ("b3", 2, -2),
            ("a4", 2, 2),
            ("b4", 2, 4)
        ]
    );
}

/// Hand-drawn schematic with an isolated secondary: no "no path to ground" error (the core
/// references it through the transformer), elements T1 and T1.2 with the pin nodes.
#[test]
fn schematic_to_circuit_and_json() {
    let data = SymbolData::Transformer {
        l_m: 1e-3,
        windings: vec![sw(10.0, 0.1, 1e-6), sw(5.0, 0.0, 2e-7)],
        core: None,
    };
    // T at (0, 0): a1 (−2, −2), b1 (−2, 2), a2 (2, −2), b2 (2, 2).
    let s = Schematic {
        title: "t".into(),
        symbols: vec![
            sym(
                "V1",
                SymbolData::VoltageSource {
                    waveform: Waveform::Dc { value: 1.0 },
                },
                -6,
                0,
            ),
            sym("T1", data, 0, 0),
            sym("RL", SymbolData::Resistor { r: 2.0 }, 6, 0),
            sym("", SymbolData::Ground, -6, 2),
        ],
        wires: vec![
            wire(p(-6, -2), p(-2, -2)),
            wire(p(-6, 2), p(-2, 2)),
            wire(p(2, -2), p(6, -2)),
            wire(p(2, 2), p(6, 2)),
        ],
        junctions: vec![],
    };
    let errors: Vec<_> = s
        .validate()
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let n = s.to_circuit().unwrap().circuit;
    let names: Vec<&str> = n.elements.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["V1", "T1", "T1.2", "RL"]);
    let t1 = &n.elements[1];
    let t2 = &n.elements[2];
    assert_eq!((t1.a, t1.b), (NodeId(1), G));
    assert_eq!((t2.a, t2.b), (NodeId(2), NodeId(3)));
    assert!(matches!(
        &t2.kind,
        ElementKind::Winding { transformer, turns, .. } if transformer == "T1" && *turns == 5.0
    ));
    // JSON round trip with the documented shape.
    let back = Schematic::from_json(&s.to_json()).unwrap();
    assert_eq!(back, s);
    let v: serde_json::Value = serde_json::from_str(&s.to_json()).unwrap();
    let t = &v["symbols"][1];
    assert_eq!(t["kind"], "transformer");
    assert_eq!(t["params"]["l_m"], 1e-3);
    assert_eq!(t["params"]["windings"][1]["turns"], 5.0);
    // Shorted winding and a 5-winding symbol are errors.
    let mut bad = s.clone();
    bad.wires.push(wire(p(2, -2), p(2, 2)));
    assert!(bad
        .validate()
        .iter()
        .any(|d| d.severity == Severity::Error && d.message.contains("winding 2 is shorted")));
    let mut five = s;
    five.symbols[1].data = SymbolData::Transformer {
        l_m: 1e-3,
        windings: vec![sw(1.0, 0.0, 1e-6); 5],
        core: None,
    };
    assert!(five
        .validate()
        .iter()
        .any(|d| d.severity == Severity::Error && d.message.contains("2, 3 or 4 windings")));
}

#[test]
fn sweep_parameters() {
    let mut s = sym(
        "T1",
        SymbolData::Transformer {
            l_m: 1e-3,
            windings: vec![sw(10.0, 0.1, 1e-6); 3],
            core: None,
        },
        0,
        0,
    );
    let keys = symbol_parameters(&s);
    assert_eq!(keys.len(), 1 + 3 * 4);
    assert_eq!(keys[0], "l_m");
    set_symbol_parameter(&mut s, "w3_l_leak", 5e-7).unwrap();
    set_symbol_parameter(&mut s, "l_m", 2e-3).unwrap();
    let SymbolData::Transformer { l_m, windings, .. } = &s.data else {
        unreachable!()
    };
    assert_eq!((*l_m, windings[2].l_leak), (2e-3, 5e-7));
    assert!(set_symbol_parameter(&mut s, "w4_turns", 1.0).is_err());
    // Four windings: keys w1_* … w4_*.
    let mut s4 = sym(
        "T4",
        SymbolData::Transformer {
            l_m: 1e-3,
            windings: vec![sw(10.0, 0.1, 1e-6); 4],
            core: None,
        },
        0,
        0,
    );
    assert_eq!(symbol_parameters(&s4).len(), 1 + 4 * 4);
    set_symbol_parameter(&mut s4, "w4_i0", 0.5).unwrap();
    let SymbolData::Transformer { windings, .. } = &s4.data else {
        unreachable!()
    };
    assert_eq!(windings[3].i0, 0.5);
    assert!(set_symbol_parameter(&mut s4, "w5_turns", 1.0).is_err());
}

/// Auto-placement gives the same circuit back (2, 3 and 4 windings, grounded pins, centre
/// taps).
#[test]
fn placement_round_trip() {
    for c in [
        two_winding_circuit(),
        centre_tap_circuit(),
        push_pull_circuit(),
    ] {
        let s = Schematic::from_circuit(&c, "t").unwrap();
        let errors: Vec<_> = s
            .validate()
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(s.to_circuit().unwrap().circuit, c);
    }
}

/// SPICE export → import gives the same circuit, for 2 windings (R = 0 and R > 0, initial
/// current, isolated secondary) and the centre-tapped 3-winding case; the documented cards
/// are written.
#[test]
fn spice_round_trip() {
    let c = two_winding_circuit();
    let text = write_spice(&c, "xfmr", None).unwrap();
    assert!(text.contains("R_T1.r1 pri t1.x1 0.05\n"), "{text}");
    assert!(text.contains("L_T1.s1 t1.x1 t1.y1 2e-6 IC=0\n"), "{text}");
    assert!(
        text.contains("L_T1.m1 t1.y1 0 0.002 NT=20 IC=0\n"),
        "{text}"
    );
    // Winding 2: n = 5/20, L = n²·L_m = 1.25e-4 H.
    assert!(
        text.contains("L_T1.m2 t1.y2 s2 1.25e-4 NT=5 IC=0.25\n"),
        "{text}"
    );
    assert!(text.contains("K_T1 L_T1.m1 L_T1.m2 1\n"), "{text}");
    assert_eq!(parse(&text).unwrap().circuit, c);

    let c3 = centre_tap_circuit();
    let text = write_spice(&c3, "ct", None).unwrap();
    for k in ["K_TX.12", "K_TX.13", "K_TX.23"] {
        assert!(text.contains(k), "{text}");
    }
    assert_eq!(parse(&text).unwrap().circuit, c3);
    // And through the schematic.
    let s = Schematic::from_spice(&text).unwrap();
    assert_eq!(s.to_circuit().unwrap().circuit, c3);

    // Four windings: one coupling card per pair (6), and back.
    let c4 = push_pull_circuit();
    let text = write_spice(&c4, "pp", None).unwrap();
    for k in [
        "K_TP.12", "K_TP.13", "K_TP.14", "K_TP.23", "K_TP.24", "K_TP.34",
    ] {
        assert!(text.contains(k), "{text}");
    }
    assert_eq!(parse(&text).unwrap().circuit, c4);
    let s = Schematic::from_spice(&text).unwrap();
    assert_eq!(s.to_circuit().unwrap().circuit, c4);
}

/// A usual coupled-inductor pair with k < 1 (L_1 = 1 mH, L_2 = 4 mH, k = 0.99): n = √(L_2/L_1)
/// = 2, L_m = k·√(L_1·L_2)/n = k·L_1 = 0.99 mH, L_σ1 = (1 − k)·L_1 = 10 µH,
/// L_σ2 = (1 − k)·L_2 = 40 µH (closed form of the inductance matrix).
#[test]
fn spice_import_of_k_below_one() {
    let n = parse("t\nV1 a 0 1\nL1 a 0 1m\nL2 b 0 4m IC=0.5\nR2 b 0 10\nK1 L1 L2 0.99\n")
        .unwrap()
        .circuit;
    let names: Vec<&str> = n.elements.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["V1", "K1", "K1.2", "R2"]);
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-12 * b.abs();
    match &n.elements[1].kind {
        ElementKind::Transformer {
            turns,
            l_m,
            r,
            l_leak,
            i0,
            core,
        } => {
            assert!(close(*turns, 1.0) && close(*l_m, 0.99e-3) && close(*l_leak, 1e-5));
            assert!(*r == 0.0 && *i0 == 0.0 && core.is_none());
        }
        k => panic!("{k:?}"),
    }
    match &n.elements[2].kind {
        ElementKind::Winding {
            turns, l_leak, i0, ..
        } => assert!(close(*turns, 2.0) && close(*l_leak, 4e-5) && *i0 == 0.5),
        k => panic!("{k:?}"),
    }
}

#[test]
fn spice_coupling_errors() {
    let e = |t: &str| parse(t).unwrap_err().message;
    // k = 1 without a series leakage inductor.
    assert!(e("t\nV1 a 0 1\nL1 a 0 1m\nL2 b 0 4m\nR2 b 0 1\nK1 L1 L2 1\n").contains("leakage"));
    // Not an inductor; coefficient out of range; three inductors with k < 1.
    assert!(e("t\nR1 a 0 1\nL2 a 0 1m\nK1 R1 L2 0.9\n").contains("not an inductor"));
    assert!(e("t\nL1 a 0 1m\nL2 a 0 1m\nK1 L1 L2 1.5\n").contains("(0, 1]"));
    assert!(
        e("t\nL1 a 0 1m\nL2 b 0 1m\nL3 c 0 1m\nK1 L1 L2 L3 0.9\nR1 a b 1\nR2 b c 1\n")
            .contains("two inductors")
    );
    // NT inconsistent with the inductance values (k = 1).
    let t = "t\nV1 a 0 1\nLs1 a y1 1u\nL1 y1 0 1m NT=10\nLs2 b y2 1u\nL2 y2 0 1m NT=20\nR2 b 0 1\nK1 L1 L2 1\n";
    assert!(e(t).contains("NT="));
}
