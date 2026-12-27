//! Controlled symbols of the schematic (VCVS, VCCS, ideal operational amplifier): net
//! extraction into the core's controlled elements, the DC operating point of drawn circuits
//! against closed forms, the design-rule checks of the control pins and the JSON round trip.

use jouleon_core::circuit::{ElementKind, NodeId, OpAmpModel, Waveform};
use jouleon_io::schematic::{
    GridPoint, Rotation, Schematic, Severity, Symbol, SymbolData, SymbolKind, Wire,
};

fn p(x: i32, y: i32) -> GridPoint {
    GridPoint::new(x, y)
}

fn sym(name: &str, data: SymbolData, x: i32, y: i32, rotation: Rotation) -> Symbol {
    Symbol {
        name: name.into(),
        data,
        position: p(x, y),
        rotation,
        mirror: false,
        part: None,
        parasitics: Default::default(),
    }
}

fn r(name: &str, v: f64, x: i32, y: i32, rotation: Rotation) -> Symbol {
    sym(name, SymbolData::Resistor { r: v }, x, y, rotation)
}

fn dc(name: &str, v: f64, x: i32, y: i32) -> Symbol {
    sym(
        name,
        SymbolData::VoltageSource {
            waveform: Waveform::Dc { value: v },
        },
        x,
        y,
        Rotation::R0,
    )
}

fn ground(x: i32, y: i32) -> Symbol {
    sym("", SymbolData::Ground, x, y, Rotation::R0)
}

fn probe(name: &str, x: i32, y: i32) -> Symbol {
    sym(name, SymbolData::Probe, x, y, Rotation::R0)
}

fn wire(points: &[(i32, i32)]) -> Wire {
    Wire {
        points: points.iter().map(|&(x, y)| p(x, y)).collect(),
    }
}

/// Inverting amplifier: V1 = `v_in` → R1 → inverting input, R2 from the inverting input to
/// the output, non-inverting input and output reference on ground, load RL at the output.
fn inverting(v_in: f64, r1: f64, r2: f64) -> Schematic {
    Schematic {
        title: "inverting amplifier".into(),
        symbols: vec![
            sym("U1", SymbolData::OpAmp { model: None }, 0, 0, Rotation::R0),
            ground(0, 2),
            ground(-3, 1),
            dc("V1", v_in, -10, 2),
            ground(-10, 4),
            // R90: pin a at (+2, 0), pin b at (−2, 0).
            r("R1", r1, -6, -1, Rotation::R90),
            r("R2", r2, 0, -4, Rotation::R90),
            r("RL", 1e3, 6, 2, Rotation::R0),
            ground(6, 4),
            probe("out", 3, 0),
            probe("sum", -3, -1),
        ],
        wires: vec![
            wire(&[(-10, 0), (-10, -1), (-8, -1)]),
            wire(&[(-4, -1), (-3, -1)]),
            wire(&[(-3, -1), (-3, -4), (-2, -4)]),
            wire(&[(2, -4), (3, -4), (3, 0)]),
            wire(&[(3, 0), (6, 0)]),
        ],
        junctions: vec![],
    }
}

/// A controlled source `data` (VCVS or VCCS) at the origin, its control pins on V1 =
/// `v_c` (ctrl_plus) and ground (ctrl_minus), output pin 2 on ground, load RL from output
/// pin 1 to ground.
fn controlled(data: SymbolData, v_c: f64, r_l: f64) -> Schematic {
    Schematic {
        title: "controlled source".into(),
        symbols: vec![
            sym("X1", data, 0, 0, Rotation::R0),
            ground(0, 2),
            ground(-2, 1),
            dc("V1", v_c, -5, 0),
            ground(-5, 2),
            r("RL", r_l, 3, 0, Rotation::R0),
            ground(3, 2),
            probe("out", 0, -2),
        ],
        wires: vec![
            wire(&[(-5, -2), (-5, -1), (-2, -1)]),
            wire(&[(0, -2), (3, -2)]),
        ],
        junctions: vec![],
    }
}

fn probe_voltage(s: &Schematic, name: &str) -> f64 {
    let n = s.to_circuit().unwrap();
    let op = n.circuit.dc_operating_point().unwrap();
    let node = n.probes.iter().find(|q| q.name == name).unwrap().node;
    if node == NodeId::GROUND {
        0.0
    } else {
        op.node_voltages[node.0 - 1]
    }
}

fn errors_of(s: &Schematic) -> Vec<(Option<usize>, String)> {
    s.validate()
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.symbol, d.message))
        .collect()
}

/// The drawn inverting amplifier is the core's ideal amplifier with its inputs on the right
/// nodes, and its output is the closed form v_out = −(R2/R1)·v_in with a virtual ground at
/// the inverting input (ideal amplifier, e.g. Sedra/Smith, Microelectronic Circuits, ch. 2).
#[test]
fn inverting_amplifier_gives_minus_r2_over_r1() {
    let s = inverting(1.5, 1e3, 4.7e3);
    assert!(errors_of(&s).is_empty(), "{:?}", errors_of(&s));
    let n = s.to_circuit().unwrap();
    let u1 = n.circuit.elements.iter().find(|e| e.name == "U1").unwrap();
    let ElementKind::OpAmp { inputs } = u1.kind else {
        panic!("U1 is {:?}", u1.kind)
    };
    assert_eq!(u1.b, NodeId::GROUND, "output reference");
    assert_eq!(inputs[0], NodeId::GROUND, "non-inverting input");
    let out = n.probes.iter().find(|q| q.name == "out").unwrap().node;
    let sum = n.probes.iter().find(|q| q.name == "sum").unwrap().node;
    assert_eq!((u1.a, inputs[1]), (out, sum));

    let expected = -4.7e3 / 1e3 * 1.5;
    let v_out = probe_voltage(&s, "out");
    assert!((v_out - expected).abs() < 1e-9 * expected.abs(), "{v_out}");
    assert!(probe_voltage(&s, "sum").abs() < 1e-12);
}

/// VCVS: v_out = gain·v_c, independent of the load (ideal voltage source).
#[test]
fn vcvs_output_is_gain_times_control_voltage() {
    for r_l in [10.0, 1e4] {
        let s = controlled(SymbolData::Vcvs { gain: 5.0 }, 2.0, r_l);
        assert!(errors_of(&s).is_empty(), "{:?}", errors_of(&s));
        let v = probe_voltage(&s, "out");
        assert!((v - 10.0).abs() < 1e-9, "RL {r_l}: {v}");
    }
}

/// VCCS: g_m·v_c flows from pin a through the source to ground, so KCL at the output node
/// gives v_out/R_L + g_m·v_c = 0, v_out = −g_m·v_c·R_L.
#[test]
fn vccs_output_is_minus_gm_vc_rl() {
    let s = controlled(SymbolData::Vccs { gm: 1e-3 }, 2.0, 1.5e3);
    assert!(errors_of(&s).is_empty(), "{:?}", errors_of(&s));
    let v = probe_voltage(&s, "out");
    assert!((v + 3.0).abs() < 1e-9, "{v}");
}

/// Control pins on one net, a floating control pin and a control net without a path to
/// ground are errors at the symbol; the amplifier output on a voltage source is a loop of
/// voltage sources.
#[test]
fn control_pin_errors_name_the_symbol() {
    // Both control pins on ground.
    let mut s = controlled(SymbolData::Vcvs { gain: 1.0 }, 1.0, 1e3);
    s.wires.push(wire(&[(-2, -1), (-2, 1)]));
    let e = errors_of(&s);
    assert!(
        e.iter()
            .any(|(k, m)| *k == Some(0) && m.contains("ctrl_plus and ctrl_minus")),
        "{e:?}"
    );

    // ctrl_plus not connected to anything.
    let mut s = controlled(SymbolData::Vccs { gm: 1e-3 }, 1.0, 1e3);
    s.wires.remove(0);
    let e = errors_of(&s);
    assert!(
        e.iter()
            .any(|(k, m)| *k == Some(0) && m.contains("pin ctrl_plus is not connected")),
        "{e:?}"
    );

    // ctrl_plus on an island of two resistors that touches nothing else.
    let mut s = controlled(SymbolData::Vcvs { gain: 1.0 }, 1.0, 1e3);
    s.wires.remove(0);
    s.symbols.push(r("RA", 1e3, -8, 2, Rotation::R0));
    s.symbols.push(r("RB", 1e3, -11, 2, Rotation::R0));
    s.wires.push(wire(&[(-8, 0), (-8, -1), (-2, -1)]));
    s.wires.push(wire(&[(-8, 0), (-11, 0)]));
    s.wires.push(wire(&[(-8, 4), (-11, 4)]));
    let e = errors_of(&s);
    assert!(
        e.iter().any(|(_, m)| m.contains("no path to ground")),
        "{e:?}"
    );

    // Amplifier output straight on a voltage source: loop of voltage sources.
    let mut s = inverting(1.0, 1e3, 1e3);
    s.symbols.push(dc("V2", 1.0, 8, 2));
    s.symbols.push(ground(8, 4));
    s.wires.push(wire(&[(6, 0), (8, 0)]));
    let e = errors_of(&s);
    assert!(
        e.iter().any(|(_, m)| m.contains("loop of voltage sources")),
        "{e:?}"
    );
}

/// The controlled symbols survive the JSON file, the kinds are elements and controlled, and
/// their parameter keys can be swept.
#[test]
fn json_round_trip_and_kinds() {
    let mut s = inverting(1.0, 1e3, 2e3);
    s.symbols.push(sym(
        "E1",
        SymbolData::Vcvs { gain: -3.0 },
        20,
        0,
        Rotation::R90,
    ));
    s.symbols.push(sym(
        "G1",
        SymbolData::Vccs { gm: 2e-3 },
        30,
        0,
        Rotation::R270,
    ));
    let text = s.to_json();
    assert!(text.contains("\"kind\": \"op_amp\""));
    assert!(text.contains("\"kind\": \"vcvs\""));
    assert!(text.contains("\"kind\": \"vccs\""));
    assert_eq!(Schematic::from_json(&text).unwrap(), s);
    for k in [SymbolKind::Vcvs, SymbolKind::Vccs, SymbolKind::OpAmp] {
        assert!(k.is_element() && k.is_controlled());
        assert!(SymbolKind::ALL.contains(&k));
    }
    let e1 = s.symbols.iter().find(|y| y.name == "E1").unwrap();
    assert_eq!(jouleon_io::schematic::symbol_parameters(e1), vec!["gain"]);
    let g1 = s.symbols.iter().find(|y| y.name == "G1").unwrap();
    assert_eq!(jouleon_io::schematic::symbol_parameters(g1), vec!["gm"]);
}

/// The single-pole amplifier through the schematic: with the finite open-loop gain A the
/// inverting amplifier gives v_out = −(R2/R1)·v_in / (1 + (1 + R2/R1)/A) at DC (Sedra & Smith,
/// Microelectronic Circuits, 7th ed., eq. 2.5), and its parts and internal node belong to the
/// symbol.
#[test]
fn single_pole_amplifier_has_the_finite_gain_closed_form() {
    let mut s = inverting(1.0, 1e3, 1e4);
    s.symbols[0].data = SymbolData::OpAmp {
        model: Some(OpAmpModel {
            a_ol: 100.0,
            gbw: 1e6,
            r_out: 0.0,
        }),
    };
    assert!(errors_of(&s).is_empty(), "{:?}", errors_of(&s));
    let n = s.to_circuit().unwrap();
    for part in ["U1.gm", "U1.r", "U1.c", "U1.buf"] {
        assert!(n.circuit.elements.iter().any(|e| e.name == part), "{part}");
    }
    assert!(n.circuit.nodes.iter().any(|x| x == "U1.x"));
    let expected = -10.0 / (1.0 + 11.0 / 100.0);
    let v = probe_voltage(&s, "out");
    assert!((v - expected).abs() < 1e-9, "{v} vs {expected}");
    // The ideal amplifier would give −10 V: the model is really used.
    assert!((v + 10.0).abs() > 0.5);

    // Round trip of the model and its sweep keys.
    assert_eq!(Schematic::from_json(&s.to_json()).unwrap(), s);
    assert_eq!(
        jouleon_io::schematic::symbol_parameters(&s.symbols[0]),
        vec!["a_ol", "gbw", "r_out"]
    );

    // A model out of range and a net label on an internal node are errors at the symbol.
    let mut bad = s.clone();
    bad.symbols[0].data = SymbolData::OpAmp {
        model: Some(OpAmpModel {
            a_ol: 100.0,
            gbw: 0.0,
            r_out: 0.0,
        }),
    };
    let e = errors_of(&bad);
    assert!(
        e.iter().any(|(k, m)| *k == Some(0) && m.contains("gbw")),
        "{e:?}"
    );
    let mut clash = s.clone();
    clash.symbols.push(sym(
        "",
        SymbolData::NetLabel { net: "U1.x".into() },
        3,
        0,
        Rotation::R0,
    ));
    let e = errors_of(&clash);
    assert!(
        e.iter()
            .any(|(k, m)| *k == Some(0) && m.contains("internal node")),
        "{e:?}"
    );
}
