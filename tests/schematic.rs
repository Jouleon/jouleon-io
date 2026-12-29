//! Schematic format (`*.jsch.json`): net extraction against the core buck template, the pin
//! table under rotation and mirror, diagnostics that name the symbol, automatic placement and
//! the SPICE round trip on the netlists of `tests/spice.rs`.

use jouleon_core::circuit::templates::{
    BuckLoad, BuckTemplate, HalfBridgeTemplate, PeriodicTemplate, TemplateDevice,
};
use jouleon_core::circuit::{Circuit, ElementKind, NodeId, Pwm, SwitchingOptions, Waveform};
use jouleon_core::losses::MosfetParams;
use jouleon_io::schematic::{
    pin_offsets, transform, write_spice, GridPoint, Rotation, Schematic, SchematicError, Severity,
    Symbol, SymbolData, SymbolKind, Wire, SCHEMATIC_FORMAT_VERSION,
};
use jouleon_io::spice::parse;

const BUCK: &str = include_str!("data/schematic_buck.jsch.json");

fn p(x: i32, y: i32) -> GridPoint {
    GridPoint::new(x, y)
}

/// The buck of the fixture as a core template: 48 V → D = 0.25, 100 kHz, L = 22 µH,
/// C = 100 µF, 10 A current sink, MOSFETs 10 mΩ at 25 °C without body diodes.
fn buck_template() -> PeriodicTemplate {
    let m = MosfetParams {
        r_ds_on_25: 0.01,
        r_ds_on_tc: 0.005,
        e_on_ref: 1e-6,
        e_off_ref: 1e-6,
        i_ref: 10.0,
        v_ref: 48.0,
        e_on_tc: 0.0,
        e_off_tc: 0.0,
        freewheel: Default::default(),
    };
    let fet = TemplateDevice::Mosfet {
        params: m,
        body_diode: None,
    };
    PeriodicTemplate::Buck(BuckTemplate {
        v_in: 48.0,
        duty: 0.25,
        f_sw: 100e3,
        t_dead: 0.0,
        l: 22e-6,
        r_l: 0.0,
        c_out: 100e-6,
        esr: 0.0,
        load: BuckLoad::CurrentSink { i: 10.0 },
        high_side: fet.clone(),
        low_side: fet,
    })
}

#[test]
fn hand_drawn_buck_equals_the_template_circuit_and_transient() {
    let s = Schematic::from_json(BUCK).unwrap();
    assert!(s.validate().is_empty(), "{:?}", s.validate());
    let n = s.to_circuit().unwrap();
    let template = buck_template().build(&[25.0, 25.0]).unwrap().circuit;
    assert_eq!(n.circuit, template);
    // Independent check of the initial values written in the fixture: ideal CCM buck,
    // V_out = D·V_in = 12 V, valley current I_out − ΔI/2 with ΔI = (V_in − V_out)·D/(L·f_sw)
    // (Erickson & Maksimović, 3rd ed., ch. 2).
    let i_valley = 10.0 - 0.5 * (48.0 - 12.0) * 0.25 / (22e-6 * 100e3);
    match &n.circuit.elements[3].kind {
        ElementKind::Inductor { i0, .. } => assert!((i0 - i_valley).abs() < 1e-12),
        k => panic!("{k:?}"),
    }
    // Probe on the output net.
    assert_eq!(n.probes.len(), 1);
    assert_eq!(n.probes[0].name, "v_out");
    assert_eq!(Some(n.probes[0].node), n.circuit.node("out"));
    // Same transient: three switching periods of the adaptive solver.
    let opts = SwitchingOptions::new(30e-6, 0.1e-6);
    let a = n.circuit.switching_transient(&opts, None).unwrap();
    let b = template.switching_transient(&opts, None).unwrap();
    assert_eq!(a, b);
    // Lossless JSON round trip of the file.
    assert_eq!(Schematic::from_json(&s.to_json()).unwrap(), s);
}

/// Pin positions of a MOSFET at (10, 20) for every rotation and mirror, worked out by hand
/// on screen axes (x right, y down, rotation clockwise): drain is (0, −2), source (0, +2).
#[test]
fn pin_positions_for_all_rotations_and_mirror() {
    assert_eq!(
        pin_offsets(SymbolKind::Mosfet)
            .iter()
            .map(|q| (q.name, q.x, q.y))
            .collect::<Vec<_>>(),
        vec![("drain", 0, -2), ("source", 0, 2)]
    );
    let table = [
        (Rotation::R0, false, [p(10, 18), p(10, 22)]),
        (Rotation::R90, false, [p(12, 20), p(8, 20)]),
        (Rotation::R180, false, [p(10, 22), p(10, 18)]),
        (Rotation::R270, false, [p(8, 20), p(12, 20)]),
        // The pins lie on the mirror axis: mirroring leaves them in place.
        (Rotation::R0, true, [p(10, 18), p(10, 22)]),
        (Rotation::R90, true, [p(12, 20), p(8, 20)]),
        (Rotation::R180, true, [p(10, 22), p(10, 18)]),
        (Rotation::R270, true, [p(8, 20), p(12, 20)]),
    ];
    for (rotation, mirror, want) in table {
        let s = Symbol {
            name: "M1".into(),
            data: SymbolData::Mosfet {
                r_on: 0.01,
                r_off: 1e6,
                gate: Pwm::new(1e5, 0.5),
                body_diode: None,
                synchronous_rectifier: false,
            },
            position: p(10, 20),
            rotation,
            mirror,
            part: None,
            parasitics: Default::default(),
        };
        assert_eq!(s.pins(), want.to_vec(), "{rotation:?} mirror {mirror}");
    }
    // An off-axis offset (1, −2) shows the order: mirror first, then rotate clockwise.
    let table = [
        (Rotation::R0, false, p(1, -2)),
        (Rotation::R90, false, p(2, 1)),
        (Rotation::R180, false, p(-1, 2)),
        (Rotation::R270, false, p(-2, -1)),
        (Rotation::R0, true, p(-1, -2)),
        (Rotation::R90, true, p(2, -1)),
        (Rotation::R180, true, p(1, 2)),
        (Rotation::R270, true, p(-2, 1)),
    ];
    for (rotation, mirror, want) in table {
        assert_eq!(transform(p(1, -2), rotation, mirror), want);
    }
    // Every kind: element symbols have two pins 4 units apart, the others one pin at (0, 0);
    // the transformer has two pins per winding (tests/transformer.rs); the controlled kinds
    // have the output pair and the control pair (tests/schematic_controlled.rs), the VCVS and
    // VCCS output on the same axis as a source, the amplifier output to the right.
    for k in SymbolKind::ALL {
        let pins = pin_offsets(k);
        if k == SymbolKind::Transformer {
            assert_eq!(pins.len(), 4);
        } else if k == SymbolKind::OpAmp {
            let at: Vec<_> = pins.iter().map(|q| (q.name, q.x, q.y)).collect();
            assert_eq!(
                at,
                vec![
                    ("out", 3, 0),
                    ("ref", 0, 2),
                    ("in_plus", -3, 1),
                    ("in_minus", -3, -1)
                ]
            );
        } else if k == SymbolKind::Lisn {
            // Supply left, converter right, reference below.
            let at: Vec<_> = pins.iter().map(|q| (q.name, q.x, q.y)).collect();
            assert_eq!(
                at,
                vec![
                    ("supply_1", -3, -2),
                    ("supply_2", -3, 2),
                    ("out_1", 3, -2),
                    ("out_2", 3, 2),
                    ("pe", 0, 4)
                ]
            );
        } else if k == SymbolKind::CmChoke {
            // One line above the other, the supply on the left.
            let at: Vec<_> = pins.iter().map(|q| (q.x, q.y)).collect();
            assert_eq!(at, vec![(-2, -2), (2, -2), (-2, 2), (2, 2)]);
        } else if k.is_controlled() {
            assert_eq!(pins.len(), 4);
            assert_eq!((pins[0].x, pins[0].y, pins[1].x, pins[1].y), (0, -2, 0, 2));
            assert_eq!(
                (pins[2].x, pins[2].y, pins[3].x, pins[3].y),
                (-2, -1, -2, 1)
            );
        } else if k.is_element() || pins.len() == 2 {
            assert_eq!((pins[0].x, pins[0].y, pins[1].x, pins[1].y), (0, -2, 0, 2));
        } else {
            // The heat of a device enters below; the thermal parts with one pin have it above.
            let y = match k {
                SymbolKind::DeviceHeat => 2,
                SymbolKind::FixedTemperature
                | SymbolKind::ThermalCapacitor
                | SymbolKind::HeatSource => -2,
                _ => 0,
            };
            assert_eq!((pins.len(), pins[0].x, pins[0].y), (1, 0, y), "{k:?}");
        }
    }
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

fn r(v: f64) -> SymbolData {
    SymbolData::Resistor { r: v }
}

fn dc(v: f64) -> SymbolData {
    SymbolData::VoltageSource {
        waveform: Waveform::Dc { value: v },
    }
}

fn ground(x: i32, y: i32) -> Symbol {
    sym("", SymbolData::Ground, x, y)
}

fn wire(points: &[(i32, i32)]) -> Wire {
    Wire {
        points: points.iter().map(|&(x, y)| p(x, y)).collect(),
    }
}

/// V1 at x = 0 and R1 at x = 4, both from y = 2 (top) to y = 6 (ground).
fn divider() -> Schematic {
    Schematic {
        title: "t".into(),
        symbols: vec![
            sym("V1", dc(10.0), 0, 4),
            sym("R1", r(1e3), 4, 4),
            ground(0, 6),
            ground(4, 6),
        ],
        wires: vec![wire(&[(0, 2), (4, 2)])],
        junctions: vec![],
    }
}

fn errors_of(s: &Schematic) -> Vec<(Option<usize>, String)> {
    s.validate()
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.symbol, d.message))
        .collect()
}

#[test]
fn connectivity_rules() {
    let n = divider().to_circuit().unwrap();
    let mut c = Circuit::new();
    let a = c.add_node("n1");
    c.voltage_source("V1", a, NodeId::GROUND, Waveform::Dc { value: 10.0 })
        .resistor("R1", a, NodeId::GROUND, 1e3);
    assert_eq!(n.circuit, c);

    // A crossing without a vertex does not connect: R2 (pins at (2, 8) and (2, 12)) has a
    // wire up to (2, 0) that crosses the V1–R1 wire at (2, 2), where neither has a vertex.
    let mut s = divider();
    s.symbols.push(sym("R2", r(1.0), 2, 10));
    s.symbols.push(ground(2, 12));
    s.wires.push(wire(&[(2, 8), (2, 0)]));
    let e = errors_of(&s);
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0].0, Some(4));
    assert!(e[0].1.starts_with("R2: pin a is not connected"), "{e:?}");
    // A T-joint connects: a wire from V1's pin (0, 2) up to (0, 0) and over to (2, 0), the
    // end of R2's wire. Now R2 is in parallel with R1.
    s.wires.push(wire(&[(0, 2), (0, 0), (2, 0)]));
    let n = s.to_circuit().unwrap();
    assert_eq!(n.circuit.elements[2].a, n.circuit.elements[0].a);
    assert_eq!(n.circuit.elements[2].b, NodeId::GROUND);

    // Two wires crossing in their interiors connect only with a junction dot.
    let mut s = divider();
    s.wires = vec![wire(&[(0, 2), (0, 0), (8, 0)]), wire(&[(4, 2), (4, -2)])];
    // R1's wire crosses the horizontal one at (4, 0) without a vertex there.
    assert!(!errors_of(&s).is_empty());
    s.junctions.push(p(4, 0));
    assert!(errors_of(&s).is_empty(), "{:?}", errors_of(&s));

    // Net labels join nets and name them; a label "gnd" is ground.
    let mut s = divider();
    s.wires.clear();
    s.symbols
        .push(sym("", SymbolData::NetLabel { net: "x".into() }, 0, 2));
    s.symbols
        .push(sym("", SymbolData::NetLabel { net: "x".into() }, 4, 2));
    s.symbols[3] = sym("", SymbolData::NetLabel { net: "GND".into() }, 4, 6);
    let n = s.to_circuit().unwrap();
    assert_eq!(n.circuit.nodes, vec!["x".to_string()]);
    assert_eq!(n.circuit.elements[1].b, NodeId::GROUND);
}

#[test]
fn nets_of_wires_pins_and_junctions() {
    // Divider: wire 0 joins V1.a and R1.a; both grounds join V1.b and R1.b.
    let n = divider().nets();
    assert_eq!(n.wires.len(), 1);
    let top = n.wires[0];
    assert_eq!(n.pins[0][0], top);
    assert_eq!(n.pins[1][0], top);
    let gnd = n.pins[2][0];
    assert_ne!(gnd, top);
    assert_eq!(n.pins[0][1], gnd);
    assert_eq!(n.pins[1][1], gnd);
    assert_eq!(n.pins[3][0], gnd, "two ground symbols are one net");
    assert_eq!(n.count, 2);
    // Indices are dense and numbered from the wires first.
    assert_eq!(top, 0);

    // Crossing wires without a dot are two nets; a junction dot on the crossing joins them
    // and carries their net. A dot on nothing has no net. An open wire has its own net.
    let mut s = divider();
    s.wires = vec![
        wire(&[(0, 2), (0, 0), (8, 0)]),
        wire(&[(4, 2), (4, -2)]),
        wire(&[(20, 20), (22, 20)]),
    ];
    let n = s.nets();
    assert_ne!(n.wires[0], n.wires[1]);
    assert_eq!(n.pins[0][0], n.wires[0]);
    assert_eq!(n.pins[1][0], n.wires[1]);
    s.junctions = vec![p(4, 0), p(30, 30)];
    let n = s.nets();
    assert_eq!(n.wires[0], n.wires[1]);
    assert_eq!(n.junctions, vec![Some(n.wires[0]), None]);
    assert_ne!(n.wires[2], n.wires[0]);
    assert_ne!(n.wires[2], n.pins[0][1]);
    assert_eq!(n.count, 3);

    // Net labels of the same name join two separate wires.
    let mut s = divider();
    s.wires = vec![wire(&[(0, 2), (0, 0)]), wire(&[(4, 2), (4, 0)])];
    s.symbols
        .push(sym("", SymbolData::NetLabel { net: "x".into() }, 0, 0));
    let before = s.nets();
    assert_ne!(before.wires[0], before.wires[1]);
    s.symbols
        .push(sym("", SymbolData::NetLabel { net: "x".into() }, 4, 0));
    let after = s.nets();
    assert_eq!(after.wires[0], after.wires[1]);
}

#[test]
fn every_error_names_its_symbol_and_all_are_listed() {
    // Floating pin.
    let mut s = divider();
    s.symbols.push(sym("R2", r(1.0), 8, 4));
    s.symbols.push(ground(8, 6));
    let e = errors_of(&s);
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0].0, Some(4));
    assert!(e[0].1.starts_with("R2: pin a is not connected"), "{e:?}");

    // Shorted voltage source: both pins on one wire.
    let mut s = divider();
    s.wires.push(wire(&[(0, 2), (-2, 2), (-2, 6), (0, 6)]));
    let e = errors_of(&s);
    assert!(
        e.iter()
            .any(|(k, m)| *k == Some(0) && m.starts_with("V1:") && m.contains("shorted")),
        "{e:?}"
    );

    // No ground.
    let mut s = divider();
    s.symbols.truncate(2);
    s.wires.push(wire(&[(0, 6), (4, 6)]));
    let e = errors_of(&s);
    assert!(e.iter().any(|(_, m)| m.contains("no ground")), "{e:?}");

    // Duplicate name.
    let mut s = divider();
    s.symbols[1].name = "V1".into();
    let e = errors_of(&s);
    assert!(
        e.iter()
            .any(|(k, m)| *k == Some(1) && m.starts_with("V1:") && m.contains("also used")),
        "{e:?}"
    );

    // Parallel voltage sources.
    let mut s = divider();
    s.symbols[1] = sym("V2", dc(5.0), 4, 4);
    let e = errors_of(&s);
    assert!(
        e.iter()
            .any(|(k, m)| *k == Some(1) && m.starts_with("V2:") && m.contains("loop")),
        "{e:?}"
    );

    // Parameter out of range (core message).
    let mut s = divider();
    s.symbols[1].data = r(-5.0);
    let e = errors_of(&s);
    assert!(
        e.iter()
            .any(|(k, m)| *k == Some(1) && m.starts_with("R1:") && m.contains("R1.r")),
        "{e:?}"
    );

    // Missing name, and a part with no path to ground (R3–R4 loop on its own).
    let mut s = divider();
    s.symbols.push(sym("", r(1.0), 12, 4));
    s.symbols.push(sym("R3", r(1.0), 20, 4));
    s.symbols.push(sym("R4", r(1.0), 24, 4));
    s.wires.push(wire(&[(12, 2), (12, 0), (0, 0), (0, 2)]));
    s.wires.push(wire(&[(12, 6), (12, 8), (4, 8), (4, 6)]));
    s.wires.push(wire(&[(20, 2), (24, 2)]));
    s.wires.push(wire(&[(20, 6), (24, 6)]));
    let e = errors_of(&s);
    assert!(
        e.iter()
            .any(|(k, m)| *k == Some(4) && m == "resistor at (12, 4): needs a name"),
        "{e:?}"
    );
    assert!(
        e.iter()
            .any(|(k, m)| *k == Some(5) && m.starts_with("R3:") && m.contains("no path to ground")),
        "{e:?}"
    );
    // Both are reported in one call, and to_circuit returns the same list.
    assert_eq!(e.len(), 2, "{e:?}");
    match s.to_circuit() {
        Err(SchematicError::Invalid(d)) => assert_eq!(d, s.validate()),
        r => panic!("{r:?}"),
    }

    // Malformed wire and an empty net label.
    let mut s = divider();
    s.wires.push(wire(&[(0, 0), (2, 2)]));
    s.symbols
        .push(sym("", SymbolData::NetLabel { net: " ".into() }, 30, 30));
    let d = s.validate();
    assert!(d
        .iter()
        .any(|d| d.wire == Some(1) && d.message.contains("neither horizontal")));
    assert!(d
        .iter()
        .any(|d| d.symbol == Some(4) && d.message.contains("net label without a name")));
}

#[test]
fn json_version_and_forward_compatibility() {
    let s = divider();
    let text = s.to_json();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["format_version"], SCHEMATIC_FORMAT_VERSION);
    assert_eq!(v["symbols"][1]["kind"], "resistor");
    assert_eq!(v["symbols"][1]["params"]["r"], 1e3);
    assert_eq!(v["symbols"][1]["rotation"], 0);
    assert_eq!(Schematic::from_json(&text).unwrap(), s);

    // Unknown fields are ignored; optional fields have defaults.
    let t = r#"{"format_version": 1, "future": true, "symbols": [
        {"kind": "resistor", "name": "R1", "params": {"r": 2}, "position": {"x": 1, "y": 2},
         "colour": "red"},
        {"kind": "ground", "position": {"x": 0, "y": 0}, "rotation": 270, "mirror": true}]}"#;
    let s = Schematic::from_json(t).unwrap();
    assert_eq!(s.symbols[0].data, r(2.0));
    assert_eq!(s.symbols[0].rotation, Rotation::R0);
    assert_eq!(s.symbols[1].rotation, Rotation::R270);

    for (bad, needle) in [
        (r#"{"symbols": []}"#, "missing format_version"),
        (r#"{"format_version": 2}"#, "version 2"),
        (r#"{"format_version": 0}"#, "version 0"),
        (r#"{"format_version": "1"}"#, "integer"),
        (
            r#"{"format_version": 1, "symbols": [{"kind": "ground", "position": {"x": 0, "y": 0}, "rotation": 45}]}"#,
            "rotation 45",
        ),
        (
            r#"{"format_version": 1, "symbols": [{"kind": "triode", "position": {"x": 0, "y": 0}}]}"#,
            "triode",
        ),
    ] {
        let e = Schematic::from_json(bad).unwrap_err().to_string();
        assert!(e.contains(needle), "{bad}: {e}");
    }
    // Extreme coordinates never panic (they saturate).
    let mut s = divider();
    s.symbols[1].position = p(i32::MAX, i32::MIN);
    s.symbols[1].rotation = Rotation::R90;
    s.symbols[1].mirror = true;
    s.wires
        .push(wire(&[(i32::MIN, i32::MIN), (i32::MAX, i32::MIN)]));
    assert!(!errors_of(&s).is_empty());
    // Truncated files never panic.
    for k in 0..BUCK.len() {
        if BUCK.is_char_boundary(k) {
            let _ = Schematic::from_json(&BUCK[..k]);
        }
    }
}

/// The netlists of `tests/spice.rs` (the existing SPICE fixtures).
const NETLISTS: &[&str] = &[
    "RC test netlist\n\
     * a comment line\n\
     V1 IN 0 DC 10 ; inline comment\n\
     r1 in out\n\
     + 1k\n\
     C1 out GND 1uF IC=2.5\n\
     L1 out x 2.2mH ic = -1\n\
     R2 x 0 10\n\
     .TRAN 10u 5m 0 1u UIC\n\
     .end\n",
    "buck stage\n\
     Vin in 0 48\n\
     Vg g 0 PULSE(0 10 0 0 0 2.5u 10u)\n\
     S1 in sw g 0 SMOD\n\
     D1 0 sw DMOD\n\
     L1 sw out 10u\n\
     R1 out 0 1\n\
     .model SMOD SW(RON=10m ROFF=1meg VT=5 VH=1)\n\
     .model DMOD D(Ron=5m Roff=1meg Vfwd=0.7)\n",
    "t\nV1 a 0 1\nVg g 0 PULSE(0 1 2u 0 0 3u 10u)\nS1 a b g 0 M\nR1 b 0 1\n.model M SW()\n",
    "t\nV1 a 0 1\nVg g 0 PULSE(5 0 0 0 0 4u 10u)\nS1 a b g 0 M\nR1 b 0 1\n.model M SW(VT=2.5)\n",
    "t\nV1 a 0 1\nVg g 0 PULSE(0 5 0 0 0 4u 10u)\nS1 a b 0 g M\nR1 b 0 1\n.model M SW(VT=-2.5)\n",
    "RC step (tests/reference/transient/rc-step)\n\
     V1 in 0 DC 10\n\
     R1 in out 1k\n\
     C1 out 0 1uF IC=0\n\
     .tran 10u 5m 0 10u UIC\n\
     .end\n",
    "sources\nV1 a 0 SIN(1 2 50 0 0 30)\nI1 a b PWL(0 0 1m 2 2m -1)\nR1 b 0 1\n\
     I2 a 0 PULSE(0 1 0 0 0 1u 2u)\n",
];

#[test]
fn spice_round_trip_on_the_fixtures() {
    for text in NETLISTS {
        let n = parse(text).unwrap();
        // Import → export → import.
        let out = write_spice(&n.circuit, &n.title, n.tran.as_ref()).unwrap();
        let back = parse(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
        assert_eq!(back.circuit, n.circuit, "{out}");
        assert_eq!(back.tran, n.tran);
        assert_eq!(back.title, n.title);
        // Import → schematic → circuit, through the JSON file.
        let s = Schematic::from_spice(text).unwrap();
        let s = Schematic::from_json(&s.to_json()).unwrap();
        let errors = errors_of(&s);
        assert!(errors.is_empty(), "{text}: {errors:?}");
        assert_eq!(s.to_circuit().unwrap().circuit, n.circuit, "{text}");
        // Schematic → SPICE → import.
        assert_eq!(parse(&s.to_spice().unwrap()).unwrap().circuit, n.circuit);
    }
}

#[test]
fn spice_export_of_gated_devices() {
    // Template buck: switches named HS/LS get the S prefix and their own control sources.
    let c = buck_template().build(&[25.0, 25.0]).unwrap().circuit;
    let out = write_spice(&c, "buck", None).unwrap();
    let back = parse(&out).unwrap().circuit;
    let gate = |c: &Circuit, n: &str| {
        let e = c.elements.iter().find(|e| e.name == n).unwrap();
        e.gate().cloned().unwrap()
    };
    // f_sw = 1e5 Hz has no double period p with 1/p == 1e5 exactly: the import gives the
    // gate back to a few ulps (documented on write_spice).
    let close = |a: &Pwm, b: &Pwm| {
        let near = |x: f64, y: f64| (x - y).abs() <= 4.0 * f64::EPSILON * y.abs();
        near(a.f_sw, b.f_sw)
            && near(a.duty, b.duty)
            && near(a.phase, b.phase)
            && (a.t_dead, a.complementary) == (b.t_dead, b.complementary)
    };
    assert!(close(&gate(&back, "S_HS"), &gate(&c, "HS")));
    assert!(close(&gate(&back, "S_LS"), &gate(&c, "LS")));
    assert!(gate(&back, "S_LS").complementary);
    assert_eq!(back.elements.len(), c.elements.len() + 2);
    // Every other element is there unchanged, renamed only by the card letter.
    for (e, f) in c.elements.iter().zip(&back.elements) {
        assert_eq!((e.a, e.b), (f.a, f.b), "{}", e.name);
        if e.gate().is_none() {
            assert_eq!(e.kind, f.kind, "{}", e.name);
        }
    }
    // A switch that has an exactly representable gate comes back bit-exact; others close.
    for (f_sw, duty, phase) in [(1.0 / 8e-6, 0.25, 0.5), (3e5 / 7.0, 0.1 + 0.2, 0.3)] {
        let mut c = Circuit::new();
        let a = c.add_node("a");
        let g = Pwm {
            phase,
            ..Pwm::new(f_sw, duty)
        };
        c.voltage_source("V1", a, NodeId::GROUND, Waveform::Dc { value: 1.0 })
            .switch("S1", a, NodeId::GROUND, 0.0, 1e6, g.clone());
        let back = parse(&write_spice(&c, "t", None).unwrap()).unwrap().circuit;
        let got = back.elements[1].gate().unwrap();
        assert!(close(got, &g), "{got:?} {g:?}");
        if f_sw == 1.0 / 8e-6 {
            assert_eq!(got, &g);
        }
    }
    // Not representable: a Step before t = 0, dead time.
    let mut c = Circuit::new();
    let a = c.add_node("a");
    c.voltage_source(
        "V1",
        a,
        NodeId::GROUND,
        Waveform::Step {
            v0: 0.0,
            v1: 1.0,
            t0: -1e-6,
        },
    );
    assert!(write_spice(&c, "t", None)
        .unwrap_err()
        .to_string()
        .contains("Step"));
    let mut c = Circuit::new();
    let a = c.add_node("a");
    let g = Pwm {
        t_dead: 1e-7,
        ..Pwm::new(1e5, 0.5)
    };
    c.switch("S1", a, NodeId::GROUND, 0.1, 1e6, g);
    assert!(write_spice(&c, "t", None)
        .unwrap_err()
        .to_string()
        .contains("dead time"));
}

/// IGBTs with and without antiparallel diode (one sharing the control source of a switch),
/// and Step sources (voltage and current), through SPICE and back.
fn igbt_and_step_circuit() -> Circuit {
    let mut c = Circuit::new();
    // Nodes in order of first appearance over the elements (as the import numbers them).
    let (dc, sw, sw2, out) = (
        c.add_node("dc"),
        c.add_node("sw"),
        c.add_node("sw2"),
        c.add_node("out"),
    );
    let g = NodeId::GROUND;
    // Period 8 µs and duty 0.25 are exact in binary: the gate comes back bit-exact.
    let gate = Pwm::new(1.0 / 8e-6, 0.25);
    c.voltage_source(
        "V_dc",
        dc,
        g,
        Waveform::Step {
            v0: 0.0,
            v1: 400.0,
            t0: 1e-6,
        },
    )
    .igbt("Q1", dc, sw, 1.1, 0.02, 1e6, gate.clone(), 0.9, 0.01)
    .add(
        "Q2",
        sw,
        sw2,
        ElementKind::Igbt {
            r_on: 0.03,
            r_off: 2e6,
            v_ce0: 0.8,
            gate: Pwm {
                complementary: true,
                ..gate.clone()
            },
        },
    )
    .diode("D1", g, sw2, 0.01, 1e6, 0.7)
    .inductor("L1", sw, out, 1e-4, 0.0)
    .resistor("R1", out, g, 10.0)
    .current_source(
        "I1",
        out,
        g,
        Waveform::Step {
            v0: 0.0,
            v1: 2.5,
            t0: 0.0,
        },
    );
    c
}

#[test]
fn spice_round_trip_of_igbts_and_steps() {
    let c = igbt_and_step_circuit();
    let out = write_spice(&c, "igbt", None).unwrap();
    // The documented cards: switch + series diode over the inner node, PULSE steps.
    assert!(out.contains("S_Q1 dc q1#ce "), "{out}");
    assert!(out.contains("D_Q1#ce q1#ce sw dm"), "{out}");
    assert!(out.contains("D_Q1.diode sw dc dm"), "{out}");
    assert!(out.contains("V_dc dc 0 PULSE(0 400 1e-6 0 0)\n"), "{out}");
    assert!(out.contains("I1 out 0 PULSE(0 2.5 0 0 0)\n"), "{out}");
    assert!(out.contains("VF=1.1)"), "{out}");
    // Import merges the pairs back: the same circuit, plus the control sources of the gates.
    let back = parse(&out).unwrap_or_else(|e| panic!("{e}\n{out}")).circuit;
    let n = c.elements.len();
    assert_eq!(back.nodes[..c.nodes.len()], c.nodes[..]);
    assert_eq!(back.elements[..n], c.elements[..], "{out}");
    assert!(back.elements[n..]
        .iter()
        .all(|e| matches!(e.kind, ElementKind::VoltageSource(Waveform::Pulse { .. }))));
    // Exported again, the control sources are reused: export → import is a fixed point.
    let again = write_spice(&back, "igbt", None).unwrap();
    assert_eq!(parse(&again).unwrap().circuit, back, "{again}");
    // Through the schematic: IGBT symbols with and without diode, Step sources.
    let s = Schematic::from_spice(&out).unwrap();
    assert!(s
        .symbols
        .iter()
        .any(|y| y.name == "Q1" && matches!(&y.data, SymbolData::Igbt { diode: Some(_), .. })));
    assert!(s
        .symbols
        .iter()
        .any(|y| y.name == "Q2" && matches!(&y.data, SymbolData::Igbt { diode: None, .. })));
    assert_eq!(s.to_circuit().unwrap().circuit, back);
    assert_eq!(parse(&s.to_spice().unwrap()).unwrap().circuit, back);

    // An IGBT whose name starts with S keeps it; a diode merely called `…#ce` that is not in
    // series with a switch of the matching name stays a diode.
    let text = "t\nV1 a 0 10\nVg g 0 PULSE(0 1 0 0 0 1u 2u)\nSq a x g 0 SM\nD_SQ#CE x b DM\n\
                R1 b 0 1\nD_Z#ce b 0 DM\n.model SM SW(RON=0.1 ROFF=1meg VT=0.5)\n\
                .model DM D(RON=0.05 VF=0.6)\n";
    let c = parse(text).unwrap().circuit;
    assert_eq!(c.elements.len(), 5);
    let q = &c.elements[2];
    assert_eq!(q.name, "Sq");
    assert_eq!(
        (c.nodes[q.a.0 - 1].as_str(), c.nodes[q.b.0 - 1].as_str()),
        ("a", "b")
    );
    assert!(!c.nodes.iter().any(|n| n == "x"));
    match &q.kind {
        ElementKind::Igbt {
            r_on,
            r_off,
            v_ce0,
            gate,
        } => {
            // r_on = RON of the switch + RON of the diode.
            assert_eq!(*r_on, 0.1 + 0.05);
            assert_eq!(*r_off, 1e6);
            assert_eq!(*v_ce0, 0.6);
            assert_eq!(*gate, Pwm::new(5e5, 0.5));
        }
        k => panic!("{k:?}"),
    }
    assert_eq!(c.elements[4].name, "D_Z#ce");
    assert!(matches!(c.elements[4].kind, ElementKind::Diode { .. }));
}

#[test]
fn placement_round_trips_core_circuits() {
    // MOSFET with body diode, IGBT with diode and without, every passive and source kind.
    let mut c = Circuit::new();
    let (dc, sw, out, x) = (
        c.add_node("dc"),
        c.add_node("sw"),
        c.add_node("out"),
        c.add_node("x"),
    );
    let g = NodeId::GROUND;
    let gate = Pwm::new(20e3, 0.4);
    c.voltage_source("V_dc", dc, g, Waveform::Dc { value: 400.0 })
        .mosfet("M1", dc, sw, 0.02, 1e7, gate.clone(), 0.01, 0.8)
        .igbt("Q1", sw, g, 1.1, 0.005, 1e7, gate.complement(), 0.9, 0.004)
        .add(
            "Q2",
            sw,
            g,
            ElementKind::Igbt {
                r_on: 0.01,
                r_off: 1e8,
                v_ce0: 1.0,
                gate: gate.clone(),
            },
        )
        .switch("S1", dc, out, 0.0, 1e6, gate.clone())
        .diode("D1", g, out, 0.01, 1e6, 0.7)
        .inductor("L1", sw, out, 1e-3, 2.0)
        .capacitor("C1", out, x, 1e-6, 5.0)
        .resistor("R1", x, g, 10.0)
        .current_source(
            "I1",
            out,
            g,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                f: 50.0,
                phase: 0.5,
            },
        );
    let s = Schematic::from_circuit(&c, "all kinds").unwrap();
    let kinds: Vec<SymbolKind> = s.symbols.iter().map(Symbol::kind).collect();
    assert_eq!(
        &kinds[..9],
        &[
            SymbolKind::VoltageSource,
            SymbolKind::Mosfet,
            SymbolKind::Igbt,
            SymbolKind::Igbt,
            SymbolKind::Switch,
            SymbolKind::Diode,
            SymbolKind::Inductor,
            SymbolKind::Capacitor,
            SymbolKind::Resistor,
        ]
    );
    assert!(
        s.validate().is_empty(),
        "{:?}\n{}",
        s.validate(),
        s.to_json()
    );
    assert_eq!(s.to_circuit().unwrap().circuit, c);

    // Core templates: the buck and a half bridge with body diodes.
    let buck = buck_template().build(&[25.0, 25.0]).unwrap().circuit;
    let s = Schematic::from_circuit(&buck, "buck").unwrap();
    assert_eq!(s.to_circuit().unwrap().circuit, buck);
    let hb = PeriodicTemplate::HalfBridge(HalfBridgeTemplate {
        v_dc: 400.0,
        duty: 0.5,
        f_sw: 50e3,
        t_dead: 0.0,
        r: 1.0,
        l: 1e-3,
        v_emf: 200.0,
        high_side: TemplateDevice::Resistive { r_on: 0.05 },
        low_side: TemplateDevice::Resistive { r_on: 0.05 },
    });
    let hb = hb.build(&[25.0, 25.0]).unwrap().circuit;
    let s = Schematic::from_circuit(&hb, "half bridge").unwrap();
    assert_eq!(s.to_circuit().unwrap().circuit, hb);
}

/// A MOSFET marked as synchronous rectifier is the ideal diode source → drain (anode = pin b,
/// V_F0 = 0, the channel's R_DS(on) and r_off) instead of a gated switch; a drawn body diode
/// stays in parallel. The flag is absent from the file when off and round-trips when on.
#[test]
fn synchronous_rectifier_mosfet_is_an_ideal_diode() {
    let (a, b) = (NodeId(1), NodeId(2));
    let mut data = SymbolData::Mosfet {
        r_on: 0.004,
        r_off: 1e12,
        gate: Pwm::new(1e5, 0.5),
        body_diode: None,
        synchronous_rectifier: true,
    };
    let el = data.elements("S1", a, b);
    assert_eq!(el.len(), 1);
    assert_eq!((el[0].name.as_str(), el[0].a, el[0].b), ("S1", b, a));
    assert_eq!(
        el[0].kind,
        ElementKind::Diode {
            r_on: 0.004,
            r_off: 1e12,
            v_f0: 0.0
        }
    );
    let json = serde_json::to_value(&data).unwrap();
    assert_eq!(json["params"]["synchronous_rectifier"], true);
    assert_eq!(serde_json::from_value::<SymbolData>(json).unwrap(), data);

    if let SymbolData::Mosfet {
        synchronous_rectifier,
        ..
    } = &mut data
    {
        *synchronous_rectifier = false;
    }
    let el = data.elements("S1", a, b);
    assert_eq!((el[0].a, el[0].b), (a, b));
    assert!(matches!(el[0].kind, ElementKind::Switch { .. }));
    let json = serde_json::to_value(&data).unwrap();
    assert!(json["params"].get("synchronous_rectifier").is_none());
}
