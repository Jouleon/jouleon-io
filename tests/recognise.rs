//! Recognition of the converter templates ([`jouleon_io::recognise_templates`]). Expected circuits
//! are the ones of the textbooks, written as netlists here.

use std::collections::BTreeMap;

use jouleon_io::schematic::templates::template_schematic;
use jouleon_io::schematic::{GridPoint, Schematic, Symbol, Wire};
use jouleon_io::{
    evaluate, recognise_templates, template_default_study, template_project, template_value,
    PartKind, SymbolParameter, TemplateHintCode as Code, TemplateMatch, TemplateTopology as T,
};

fn all_meant(_: &str, _: SymbolParameter) -> bool {
    false
}

#[test]
fn every_template_recognises_itself() {
    for t in T::ALL {
        let study = template_default_study(t);
        let s = template_schematic(&study).unwrap();
        let found = recognise_templates(&s, &all_meant);
        // A half bridge is the circuit of the synchronous buck; both are offered.
        let want: &[T] = match t {
            T::Buck | T::HalfBridge => &[T::Buck, T::HalfBridge],
            _ => &[t],
        };
        let got: Vec<T> = found.iter().map(|m| m.topology).collect();
        assert_eq!(got, want, "{t}: {found:#?}");
        let m = found.iter().find(|m| m.topology == t).unwrap();
        assert!(m.differences.is_empty(), "{t}: {:?}", m.differences);
        // The values that go into the schematic come back.
        for (key, v) in &m.values {
            if let Some(x) = template_value(&study, key) {
                assert!((v / x - 1.0).abs() < 1e-9, "{t} {key}: {v} instead of {x}");
            }
        }
        for key in [
            "v_in", "v_dc", "f_sw", "n", "l_r1", "c_r1", "l_r2", "c_r2", "c_s",
        ] {
            if t.info().parameter(key).is_some() {
                assert!(m.values.iter().any(|(k, _)| k == key), "{t}: {key} missing");
            }
        }
        let p = template_project(m, "x").unwrap();
        evaluate(&p).unwrap_or_else(|e| panic!("{t}: {e}"));
    }
}

/// A schematic from a netlist, one element per line: name, nets in the order of the symbol's pins
/// (drain source, anode cathode, plus minus, dotted end first per winding). The first letters of
/// the name give the kind: M MOSFET, Z IGBT, S switch, D, L, C, R, V, I, T transformer. Net 0 is
/// ground; a net that starts with a capital letter gets a label, all others are plain wires.
fn circuit(lines: &str) -> Schematic {
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut wires: Vec<Vec<GridPoint>> = Vec::new();
    let (mut rows, mut ends) = (BTreeMap::new(), BTreeMap::<String, Vec<i32>>::new());
    let mut bus = 20;
    for (k, line) in lines
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .enumerate()
    {
        let w: Vec<&str> = line.split_whitespace().collect();
        let (name, nets) = (w[0], &w[1..]);
        let gate = serde_json::json!({ "f_sw": 65e3, "duty": 0.5, "phase": 0.0, "t_dead": 0.0,
            "complementary": false });
        let (kind, params) = match name.chars().next().unwrap() {
            'M' => (
                "mosfet",
                serde_json::json!({"r_on": 0.01, "r_off": 1e6, "gate": gate}),
            ),
            'Z' => (
                "igbt",
                serde_json::json!({"r_on": 0.01, "r_off": 1e6, "v_ce0": 1.0, "gate": gate}),
            ),
            'S' => (
                "switch",
                serde_json::json!({"r_on": 0.01, "r_off": 1e6, "gate": gate}),
            ),
            'D' => (
                "diode",
                serde_json::json!({"r_on": 0.01, "r_off": 1e6, "v_f0": 0.7}),
            ),
            'L' => ("inductor", serde_json::json!({"l": 47e-6})),
            'C' => ("capacitor", serde_json::json!({"c": 100e-6})),
            'R' => ("resistor", serde_json::json!({"r": 10.0})),
            'V' => (
                "voltage_source",
                serde_json::json!({"waveform": {"Dc": {"value": 48.0}}}),
            ),
            'I' => (
                "current_source",
                serde_json::json!({"waveform": {"Dc": {"value": 5.0}}}),
            ),
            'T' => {
                let w = |n: f64| serde_json::json!({"turns": n, "l_leak": 1e-6});
                let turns = [12.0, 6.0, 3.0, 2.0];
                let w: Vec<_> = turns[..nets.len() / 2].iter().map(|n| w(*n)).collect();
                (
                    "transformer",
                    serde_json::json!({"l_m": 200e-6, "windings": w}),
                )
            }
            c => panic!("{c}"),
        };
        let x = 40 * k as i32;
        let symbol: Symbol = serde_json::from_value(serde_json::json!({
            "name": name, "kind": kind, "params": params, "position": {"x": x, "y": 0}
        }))
        .unwrap();
        // Every pin goes sideways to a column of its own and down to the bus of its net.
        for (j, (net, p)) in nets.iter().zip(symbol.pins()).enumerate() {
            let left = p.x < x || p.x == x && j == 0;
            let column = x + (5 + 2 * j as i32) * if left { -1 } else { 1 };
            let row = *rows.entry(net.to_string()).or_insert_with(|| {
                bus += 4;
                bus
            });
            let at = |x, y| GridPoint::new(x, y);
            wires.push(vec![p, at(column, p.y), at(column, row)]);
            ends.entry(net.to_string()).or_default().push(column);
        }
        assert_eq!(nets.len(), symbol.pins().len(), "{line}");
        symbols.push(symbol);
    }
    for (net, columns) in &ends {
        let (a, b) = (columns.iter().min().unwrap(), columns.iter().max().unwrap());
        let start = GridPoint::new(*a, rows[net]);
        wires.push(vec![start, GridPoint::new(b + 1, rows[net])]);
        let tag = match net.as_str() {
            "0" => serde_json::json!({"kind": "ground", "position": start}),
            n if n.starts_with(char::is_uppercase) => {
                serde_json::json!({"kind": "net_label", "params": {"net": n}, "position": start})
            }
            _ => continue,
        };
        symbols.push(serde_json::from_value(tag).unwrap());
    }
    let s = Schematic {
        symbols,
        wires: wires.into_iter().map(|points| Wire { points }).collect(),
        ..Schematic::default()
    };
    // The wires connect what the netlist says and nothing else.
    let nets = s.nets();
    let mut names: BTreeMap<usize, &str> = BTreeMap::new();
    let lines = lines.lines().map(str::trim).filter(|l| !l.is_empty());
    for (line, pins) in lines.zip(&nets.pins) {
        for (net, k) in line.split_whitespace().skip(1).zip(pins) {
            assert_eq!(*names.entry(*k).or_insert(net), net, "{line}");
        }
    }
    let distinct: std::collections::BTreeSet<_> = names.values().collect();
    assert_eq!(distinct.len(), names.len(), "{names:?}");
    s
}

/// The matches of a netlist as `topology` strings, exact ones only.
fn exact(lines: &str) -> Vec<TemplateMatch> {
    let m = recognise_templates(&circuit(lines), &all_meant);
    m.into_iter().filter(|m| m.differences.is_empty()).collect()
}

fn one(lines: &str) -> TemplateMatch {
    let mut m = exact(lines);
    assert_eq!(m.len(), 1, "{m:#?}");
    m.remove(0)
}

fn value(m: &TemplateMatch, key: &str) -> Option<f64> {
    m.values.iter().find(|(k, _)| k == key).map(|(_, v)| *v)
}

#[test]
fn buck_with_a_diode() {
    let m = one("V1 in 0\n M1 in sw\n D1 0 sw\n L1 sw out\n C1 out 0\n R1 out 0");
    assert_eq!(m.topology, T::Buck);
    let at = |r: &str| m.parts.iter().find(|p| p.0 == r).unwrap().1.clone();
    assert_eq!((at("switch"), at("rectifier")), ("M1".into(), "D1".into()));
    assert_eq!(value(&m, "v_in"), Some(48.0));
    assert_eq!(value(&m, "l"), Some(47e-6));
    assert_eq!(value(&m, "f_sw"), Some(65e3));
    assert_eq!(m.c_out, Some(100e-6));
    assert_eq!(m.missing, ["v_out", "i_out"]);
    // The template knows the synchronous buck only and says so.
    assert_eq!(m.notes.len(), 1);
    assert_eq!(m.notes[0].code, Code::CalculatedAsMosfet);
    assert_eq!(m.notes[0].parts, ["D1"]);
    let p = template_project(&m, "My sketch").unwrap();
    assert_eq!(p.name, "My sketch");
    assert_eq!(template_value(&p.study, "v_in"), Some(48.0));
    assert_eq!(template_value(&p.study, "i_ripple"), None);
    evaluate(&p).unwrap();
}

#[test]
fn boost_with_a_diode_keeps_the_diode() {
    let m = one("V1 in 0\n L1 in sw\n Z1 sw 0\n D1 sw out\n C1 out 0\n R1 out 0");
    assert_eq!(m.topology, T::Boost);
    assert!(m.diode_rectifier);
    let p = template_project(&m, "").unwrap();
    let hs = p.parts.iter().find(|p| p.id.contains("high")).unwrap();
    assert_eq!(hs.kind, PartKind::Diode);
    let mut p = p;
    // 48 V in, the default output is 48 V as well: no boost, so give it one.
    jouleon_io::set_template_value(&mut p.study, "v_out", Some(100.0)).unwrap();
    evaluate(&p).unwrap();
}

#[test]
fn two_switches_are_decided_by_the_source() {
    let bridge = "M1 hi sw\n M2 sw 0\n L1 sw lo\n C1 lo 0\n C2 hi 0\n";
    let found = |extra: &str| -> Vec<T> {
        let m = exact(&format!("{bridge}{extra}"));
        m.iter().map(|m| m.topology).collect()
    };
    assert_eq!(found("V1 hi 0\n R1 lo 0"), [T::Buck, T::HalfBridge]);
    assert_eq!(found("V1 lo 0\n R1 hi 0"), [T::Boost]);
    // Two batteries, or none drawn: the user knows.
    let both = [T::Buck, T::HalfBridge, T::Boost];
    assert_eq!(found("V1 hi 0\n V2 lo 0"), both);
    assert_eq!(found(""), both);
}

#[test]
fn what_is_drawn_beside_is_set_aside() {
    // Buck with input filter, sense resistor, snubber over the diode, body diode, two output
    // capacitors, and a plain switch.
    let m = one(
        "V1 bat 0\n L9 bat in\n C9 in 0\n S1 in sw\n D9 sw in\n D1 0 sw\n
         R7 sw x\n C7 x 0\n L1 sw a\n R8 a out\n C1 out 0\n C2 out 0\n R1 out 0",
    );
    assert_eq!(m.topology, T::Buck);
    assert_eq!(value(&m, "l"), Some(47e-6));
    // Two capacitors of 100 uF in parallel.
    assert_eq!(m.c_out, Some(200e-6));
    for n in ["L9", "R7", "C7", "R8"] {
        assert!(m.left_out.contains(&n.to_string()), "{n}: {:?}", m.left_out);
    }
    for n in ["V1", "S1", "D1", "D9", "L1", "C1", "C2", "R1"] {
        assert!(
            !m.left_out.contains(&n.to_string()),
            "{n}: {:?}",
            m.left_out
        );
    }
}

#[test]
fn a_resistor_to_a_rail_is_the_load() {
    // No output capacitor: R1 is the load and not the resistance of the inductor.
    let m = exact("V1 in 0\n M1 in sw\n M2 sw 0\n L1 sw out\n R1 out 0\n C1 in 0");
    let t: Vec<T> = m.iter().map(|m| m.topology).collect();
    assert_eq!(t, [T::Buck, T::HalfBridge]);
    assert_eq!(m[0].left_out, [""; 0]);
}

#[test]
fn flyback_needs_its_dots() {
    let rest = "V1 in 0\n M1 d 0\n D1 s out\n C1 out 0\n R1 out 0\n";
    // Dots at in and at the return of the secondary.
    let m = one(&format!("{rest} T1 in d 0 s"));
    assert_eq!(m.topology, T::Flyback);
    assert_eq!(value(&m, "n"), Some(2.0));
    assert_eq!(value(&m, "l_m"), Some(200e-6));
    evaluate(&template_project(&m, "").unwrap()).unwrap();
    // The same with an RCD clamp and an isolated output.
    let m = one(
        "V1 in 0\n M1 d 0\n T1 in d g s\n D1 s out\n C1 out g\n R1 out g\n
         D2 d c\n R2 c in\n C2 c in",
    );
    assert_eq!(m.topology, T::Flyback);
    assert_eq!(m.left_out, ["D2", "R2", "C2"]);
    // Both dots up: conducts in the wrong phase, said as the only difference.
    let s = circuit(&format!("{rest} T1 in d s 0"));
    let m = recognise_templates(&s, &all_meant);
    assert_eq!(m.len(), 1, "{m:#?}");
    assert_eq!(m[0].topology, T::Flyback);
    assert_eq!(m[0].differences.len(), 1);
    assert_eq!(m[0].differences[0].code, Code::Dots);
    assert!(template_project(&m[0], "").is_err());
    // Dots that were only assumed do not count.
    let dots = |_: &str, what: SymbolParameter| what == SymbolParameter::Dots;
    assert!(recognise_templates(&s, &dots)[0].differences.is_empty());
}

#[test]
fn bridges() {
    let primary = "V1 p 0\n M1 p a\n M2 a 0\n M3 p b\n M4 b 0\n";
    let diodes = "D1 c r\n D2 g c\n D3 d r\n D4 g d\n L1 r o\n C1 o g\n R1 o g\n";
    let active = "M5 o c\n M6 c g\n M7 o d\n M8 d g\n V2 o g\n";
    let m = one(&format!("{primary}{diodes} T1 a b c d"));
    assert_eq!(m.topology, T::FullBridge);
    // The dots of a bridge may lie either way.
    assert_eq!(
        one(&format!("{primary}{diodes} T1 a b d c")).topology,
        T::FullBridge
    );
    // Leakage inductor and blocking capacitor in series.
    let m = one(&format!("{primary}{diodes} L5 a x\n C5 x y\n T1 y b c d"));
    assert_eq!(value(&m, "l_lk"), Some(47e-6));
    assert_eq!(m.left_out, ["C5"]);
    // Second bridge: DAB, with one resonant capacitor CLL, with two CLLC.
    let m = one(&format!("{primary}{active} L5 a x\n T1 x b c d"));
    assert_eq!((m.topology, value(&m, "l_s")), (T::Dab, Some(47e-6)));
    let m = one(&format!(
        "{primary}{active} L5 a x\n C5 x y\n L6 y b\n T1 y b c d"
    ));
    assert_eq!(m.topology, T::BidirectionalCll);
    assert_eq!(value(&m, "c_s"), Some(100e-6));
    assert_eq!(value(&m, "l_p"), Some(47e-6));
    let m = one(&format!(
        "{primary}{active} L5 a x\n C5 x y\n T1 y b c z\n C6 z w\n L7 w d"
    ));
    assert_eq!(m.topology, T::Cllc);
    assert_eq!(value(&m, "l_r2"), Some(47e-6));
    assert!(m.missing.is_empty() && m.left_out.is_empty(), "{m:#?}");
}

#[test]
fn inverter_and_push_pull() {
    let legs = "V1 p 0\n Z1 p a\n Z2 a 0\n Z3 p b\n Z4 b 0\n Z5 p c\n Z6 c 0\n";
    assert_eq!(one(legs).topology, T::B6);
    let m = one(&format!("{legs} L1 a s\n L2 b s\n L3 c s"));
    assert_eq!(m.topology, T::B6);
    assert_eq!(value(&m, "v_dc"), Some(48.0));
    let m = one(&format!("{} C1 p 0", legs.replace('Z', "M")));
    assert_eq!(m.notes[0].code, Code::CalculatedAsIgbt);
    let m = one(
        "V1 in 0\n T1 da in in db sa m m sb\n M1 da 0\n M2 db 0\n D1 sa r\n D2 sb r\n
         L1 r out\n C1 out m\n R1 out m",
    );
    assert_eq!((m.topology, value(&m, "n")), (T::PushPull, Some(4.0)));
}

#[test]
fn near_misses_are_named() {
    let codes = |lines: &str| -> Vec<(T, Vec<Code>)> {
        recognise_templates(&circuit(lines), &all_meant)
            .iter()
            .map(|m| (m.topology, m.differences.iter().map(|d| d.code).collect()))
            .collect()
    };
    let load = "L1 sw out\n C1 out 0\n R1 out 0\n";
    // Diode the wrong way round: shorts the source through the switch.
    assert_eq!(
        codes(&format!("V1 in 0\n M1 in sw\n D1 sw 0\n {load}")),
        [(T::Buck, vec![Code::Reversed])]
    );
    // Switch and diode in each other's place.
    let m = codes(&format!("V1 in 0\n D1 in sw\n S1 sw 0\n {load}"));
    assert!(m.contains(&(T::Buck, vec![Code::Swapped])), "{m:?}");
}

#[test]
fn other_circuits_are_not_forced_into_a_template() {
    for lines in [
        "",
        "V1 a 0\n R1 a b\n C1 b 0",
        // Buck-boost (inverting), SEPIC, two-switch forward converter: no templates.
        "V1 in 0\n M1 in sw\n L1 sw 0\n D1 out sw\n C1 out 0\n R1 out 0",
        "V1 in 0\n L1 in a\n M1 a 0\n C1 a b\n L2 b 0\n D1 b out\n C2 out 0\n R1 out 0",
        "V1 p 0\n M1 p a\n M2 b 0\n D1 b p\n D2 0 a\n T1 a b c g\n D3 c r\n D4 g r\n
         L1 r o\n C1 o g\n R1 o g",
        // Diode bridge with capacitor.
        "V1 a b\n D1 a p\n D2 b p\n D3 0 a\n D4 0 b\n C1 p 0\n R1 p 0",
    ] {
        assert_eq!(exact(lines), [], "{lines}");
    }
}

/// Random circuits: no panic, and an answer without a noticeable wait.
#[test]
fn any_circuit_gets_an_answer_soon() {
    let mut seed = 7_u64;
    let mut random = |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % n
    };
    let mut slowest = std::time::Duration::ZERO;
    for round in 0..300 {
        let nets = 3 + random(8);
        let count = 3 + random(if round % 3 == 0 { 40 } else { 14 });
        let mut lines = String::new();
        for k in 0..count {
            let kind = b"MMZSDDLLCRVT"[random(12) as usize] as char;
            let pins = if kind == 'T' { 2 * (2 + random(3)) } else { 2 };
            let nets: Vec<_> = (0..pins).map(|_| random(nets).to_string()).collect();
            lines += &format!("{kind}{k} {}\n", nets.join(" "));
        }
        let s = circuit(&lines);
        let start = std::time::Instant::now();
        for m in recognise_templates(&s, &all_meant) {
            assert!(m.differences.len() <= 2);
        }
        slowest = slowest.max(start.elapsed());
    }
    println!("slowest: {slowest:?}");
    // Debug build on a busy machine; the release build is far faster.
    assert!(slowest.as_secs_f64() < 5.0, "{slowest:?}");
}

/// Without a source the ground symbol, the load and the named wires decide.
#[test]
fn terminals_instead_of_a_source() {
    let found = |lines: &str| -> Vec<T> { exact(lines).iter().map(|m| m.topology).collect() };
    // Inverting buck-boost: the cell of the buck, but ground is at the inductor.
    let cell = "M1 Vin sw\n L1 sw 0\n D1 out sw\n C1 out 0\n R1 out 0";
    assert_eq!(found(cell), []);
    assert_eq!(found(&cell.replace("out", "Vout")), []);
    let boost = "L1 Vin sw\n M1 sw 0\n D1 sw out\n C1 out 0\n R1 out 0";
    assert_eq!(found(boost), [T::Boost]);
    assert_eq!(found(&boost.replace("out", "Vout")), [T::Boost]);
    let buck = "M1 Vin sw\n D1 0 sw\n L1 sw Vout\n C1 Vout 0";
    assert_eq!(found(buck), [T::Buck]);
    // Nothing tells where the input is.
    assert_eq!(
        found("M1 a sw\n D1 0 sw\n L1 sw out\n C1 out 0\n R1 out 0"),
        []
    );
    // An input filter behind a terminal.
    let m = one("L9 Vin p\n C9 p 0\n M1 p sw\n D1 0 sw\n L1 sw Vout\n C1 Vout 0");
    assert_eq!((m.topology, value(&m, "l")), (T::Buck, Some(47e-6)));
    assert_eq!(m.left_out, ["L9"]);
}

/// Resistors, capacitors and current sources that change the converter are a difference.
#[test]
fn extra_parts_at_the_wrong_place() {
    let buck = "V1 in 0\n M1 in sw\n D1 0 sw\n C1 out 0\n R1 out 0\n";
    let fed = "M1 in sw\n D1 0 sw\n L1 sw out\n C1 out 0\n R1 out 0\n";
    let flyback = "M1 d 0\n D1 s out\n C1 out 0\n R1 out 0\n V1 in 0\n";
    for (lines, t, extra) in [
        (format!("{buck} L1 sw x\n C5 x out"), T::Buck, "C5"),
        (format!("{buck} L1 sw out\n R5 in out"), T::Buck, "R5"),
        (format!("{buck} L1 sw out\n I5 in sw"), T::Buck, "I5"),
        (format!("{flyback} C5 in x\n T1 x d 0 s"), T::Flyback, "C5"),
        (
            "V1 in 0\n L1 in sw\n M1 sw 0\n D1 sw x\n C5 x out\n C1 out 0\n R1 out 0".into(),
            T::Boost,
            "C5",
        ),
    ] {
        let m = recognise_templates(&circuit(&lines), &all_meant);
        let found = m.iter().find(|m| m.topology == t);
        let d = &found
            .unwrap_or_else(|| panic!("{lines}: {m:#?}"))
            .differences;
        assert_eq!((d.len(), d[0].code), (1, Code::ExtraParts), "{lines}");
        assert_eq!(d[0].parts, [extra], "{lines}");
    }
    assert_eq!(exact(&format!("{fed} I1 0 in")), []);
    // At these places they change nothing: across a device, between the rails.
    let m = one(&format!("{buck} L1 sw out\n C5 sw 0\n R6 in 0\n C7 in out"));
    assert_eq!(m.topology, T::Buck);
}

/// Each of the ten templates with an input filter and an RC snubber across a switch: the same
/// converter. The filter inductor and the snubber are listed; the filter capacitor counts as the
/// input capacitor (jouleon/jouleon#410).
#[test]
fn every_template_with_a_filter_and_a_snubber() {
    let load = "C1 o 0\n R1 o 0\n";
    let primary = "M1 p a\n M2 a 0\n M3 p b\n M4 b 0\n";
    let diodes = "D1 c r\n D2 g c\n D3 d r\n D4 g d\n L1 r o\n C1 o g\n R1 o g\n";
    let active = "M5 o c\n M6 c g\n M7 o d\n M8 d g\n V2 o g\n";
    let sync_buck = format!("M1 p a\n M2 a 0\n L1 a o\n {load}");
    for (t, lines) in [
        (T::Buck, sync_buck.clone()),
        (T::HalfBridge, sync_buck),
        (T::Boost, format!("L1 p a\n M1 a 0\n D1 a o\n {load}")),
        (T::FullBridge, format!("{primary}{diodes} T1 a b c d")),
        (
            T::PushPull,
            "T1 a p p b sa g g sb\n M1 a 0\n M2 b 0\n D1 sa r\n D2 sb r\n
             L1 r o\n C1 o g\n R1 o g"
                .into(),
        ),
        (T::Flyback, format!("M1 a 0\n T1 p a 0 s\n D1 s o\n {load}")),
        (
            T::B6,
            "Z1 p a\n Z2 a 0\n Z3 p b\n Z4 b 0\n Z5 p c\n Z6 c 0\n
             L1 a s\n L2 b s\n L3 c s"
                .into(),
        ),
        (T::Dab, format!("{primary}{active} L5 a x\n T1 x b c d")),
        (
            T::Cllc,
            format!("{primary}{active} L5 a x\n C5 x y\n T1 y b c z\n C6 z w\n L7 w d"),
        ),
        (
            T::BidirectionalCll,
            format!("{primary}{active} L5 a x\n C5 x y\n L6 y b\n T1 y b c d"),
        ),
    ] {
        for (added, parts) in [
            ("V1 p 0\n R7 a n\n C7 n 0\n", &["R7", "C7"][..]),
            ("V1 bat 0\n L9 bat p\n C9 p 0\n", &["L9"]),
            (
                "V1 bat 0\n L9 bat p\n C9 p 0\n R7 a n\n C7 n 0\n",
                &["L9", "R7", "C7"],
            ),
        ] {
            let found = exact(&format!("{added}{lines}"));
            let m = found.iter().find(|m| m.topology == t);
            let m = m.unwrap_or_else(|| panic!("{t} with {parts:?}: {found:#?}"));
            assert_eq!(m.left_out, parts, "{t}");
            assert_eq!(value(m, "l_lk"), None, "{t}");
        }
    }
}

#[test]
fn an_input_filter_is_no_leakage_inductance() {
    let filter = "V1 bat 0\n L9 bat p\n C9 p 0\n";
    let m = one(&format!(
        "{filter} M1 p a\n M2 a 0\n M3 p b\n M4 b 0\n T1 a b c d\n D1 c r\n D2 g c\n
         D3 d r\n D4 g d\n L1 r o\n C1 o g\n R1 o g"
    ));
    assert_eq!((m.topology, value(&m, "l_lk")), (T::FullBridge, None));
    assert_eq!(m.left_out, ["L9"]);
    let m = one(&format!(
        "{filter} M1 d 0\n T1 p d 0 s\n D1 s out\n C1 out 0\n R1 out 0"
    ));
    assert_eq!((m.topology, value(&m, "l_lk")), (T::Flyback, None));
    assert_eq!(m.left_out, ["L9"]);
}

/// The template has its resonant tank on the primary side: drawn on the other side, the circuit
/// is read from there.
#[test]
fn a_cll_converter_is_read_from_the_side_of_its_capacitor() {
    let bridges = "V1 p 0\n M1 p a\n M2 a 0\n M3 p b\n M4 b 0\n
                   M5 o c\n M6 c g\n M7 o d\n M8 d g\n V2 o g\n";
    let m = one(&format!("{bridges} T1 a b y d\n C5 y c"));
    assert_eq!(m.topology, T::BidirectionalCll);
    assert_eq!(value(&m, "c_s"), Some(100e-6));
    // 12 turns at the first bridge, 6 at the one with the capacitor.
    assert_eq!(value(&m, "n"), Some(0.5));
    let place = |r: &str| m.parts.iter().find(|p| p.0 == r).unwrap().1.clone();
    assert!(["M5", "M7"].contains(&place("a_upper").as_str()), "{m:#?}");
}
