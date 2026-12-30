//! Format version 16: artificial network, parasitics and EMC analysis (jouleon/jouleon#437).
//!
//! `tests/data/v16_emc_half_bridge.jouleon` is the half bridge of the ngspice comparison of
//! `jouleon-core` (`tests/ngspice/conducted_emission.py` there), drawn as a schematic: 400 V, 15 A,
//! 100 kHz, 5 µH networks, two capacitors with ESR and ESL, 4.7 nF from each line to the
//! reference, 100 pF from the switching node to the reference.

use jouleon_core::circuit::{Control, ElementKind};
use jouleon_core::emc::{ArtificialNetwork, Trace};
use jouleon_io::emc::{
    analyse_emission, analyse_project_emission, emission_circuit, emission_netlist, insert_network,
    Detector, EmcSettings, EmissionAnalysis, EmissionContext, EmissionNote,
};
use jouleon_io::schematic::{
    parasitic_parameter, set_parasitic_parameter, Parasitics, Schematic, Severity, SymbolData,
};
use jouleon_io::{apply_edits, CircuitRunError, Edit, EditValue, Project, ProjectDocument, Study};
use jouleon_library::Library;
use serde_json::{json, Value};

const HALF_BRIDGE: &str = include_str!("data/v16_emc_half_bridge.jouleon");

/// Levels of ngspice 42: harmonic of 100 kHz, then line 1, line 2, common mode and differential
/// mode in dBµV (the table of `tests/emc_conducted.rs` in `jouleon-core`).
#[rustfmt::skip]
const NGSPICE: [(f64, [f64; 4]); 19] = [
    (2.0, [78.64, 79.85, 71.56, 78.48]),
    (3.0, [93.32, 96.01, 94.42, 84.80]),
    (5.0, [100.71, 99.78, 100.05, 87.23]),
    (10.0, [103.56, 105.29, 103.89, 95.72]),
    (11.0, [105.80, 107.76, 106.69, 93.49]),
    (20.0, [100.88, 100.35, 100.61, 75.77]),
    (21.0, [91.24, 90.17, 90.68, 72.27]),
    (50.0, [81.01, 80.79, 76.37, 79.01]),
    (51.0, [90.95, 92.61, 91.30, 82.69]),
    (100.0, [85.21, 86.34, 75.80, 85.36]),
    (101.0, [80.43, 89.48, 84.37, 83.52]),
    (150.0, [88.23, 89.67, 75.18, 88.83]),
    (151.0, [78.20, 88.57, 79.45, 84.84]),
    (200.0, [90.70, 92.16, 74.37, 91.41]),
    (201.0, [85.66, 89.27, 74.90, 87.60]),
    (250.0, [93.30, 94.59, 73.49, 93.95]),
    (251.0, [91.04, 92.05, 70.17, 91.55]),
    (299.0, [96.52, 96.78, 63.20, 96.65]),
    (300.0, [96.98, 97.92, 72.84, 97.46]),
];

fn project() -> Project {
    Project::from_json(HALF_BRIDGE).unwrap()
}

fn schematic(p: &mut Project) -> &mut Schematic {
    match &mut p.study {
        Study::Circuit { schematic, .. } => schematic,
        _ => unreachable!(),
    }
}

fn run(p: &Project, s: Option<&EmcSettings>) -> Result<EmissionAnalysis, CircuitRunError> {
    analyse_project_emission(p, s, &mut |_| Control::Continue)
}

/// Settings with ideal switches, which are quick.
fn ideal() -> EmcSettings {
    EmcSettings {
        limits: vec!["cispr11-group1-class-a".into()],
        ..EmcSettings::default()
    }
}

/// The schematic gives the levels of the independent ngspice netlist. The channel corner of a
/// library record is 0.1 V instead of the 0.2 V of the netlist, so the tolerance is a
/// little wider than in `jouleon-core` (0.15 dB); the largest deviation seen is 0.148 dB.
#[test]
fn the_drawn_half_bridge_matches_ngspice() {
    let r = run(&project(), None).unwrap();
    let d = &r.disturbance;
    let mut worst = 0.0f64;
    for (k, want) in NGSPICE {
        let at = d.f.iter().position(|f| (f - k * 1e5).abs() < 1.0).unwrap();
        for (trace, want) in [
            Trace::Line1,
            Trace::Line2,
            Trace::Common,
            Trace::Differential,
        ]
        .into_iter()
        .zip(want)
        {
            worst = worst.max((d.levels(trace)[at] - want).abs());
        }
    }
    assert!(worst < 0.2, "{worst} dB");
    // Class A allows 73 dBµV (quasi-peak) and 60 dBµV (average) above 500 kHz; ngspice has
    // 107.76 dBµV in line 2 at the 11th harmonic, one of the highest lines.
    for (m, detector, level) in [
        (&r.margins[0], Detector::QuasiPeak, 73.0),
        (&r.margins[1], Detector::Average, 60.0),
    ] {
        assert_eq!(m.detector, detector);
        let w = m
            .worst
            .iter()
            .find(|w| (w.f - 1.1e6).abs() < 1.0 && w.trace == Trace::Line2)
            .unwrap();
        assert!((w.margin - (level - 107.76)).abs() < 0.3, "{w:?}");
        assert!(m.worst.windows(2).all(|x| x[0].margin <= x[1].margin));
    }
    // What the example leaves out.
    let missing = |parts: &[&str]| parts.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(r.notes.contains(&EmissionNote::NoSeriesInductance {
        parts: missing(&["C3", "C4"])
    }));
    assert!(r
        .notes
        .iter()
        .any(|n| matches!(n, EmissionNote::OtherNetwork { l, .. } if *l == 50e-6)));
    assert!(!r.notes.contains(&EmissionNote::IdealEdges));
}

#[test]
fn a_stored_v16_file_opens_and_is_written_as_the_current_version() {
    let current = HALF_BRIDGE.replacen("\"format_version\": 16,", "\"format_version\": 23,", 1);
    assert_ne!(current, HALF_BRIDGE);
    let d = ProjectDocument::from_json(HALF_BRIDGE).unwrap();
    assert_eq!(d.to_json().unwrap(), current);
    assert_eq!(d, ProjectDocument::from_json(&current).unwrap());
}

/// A buck with an inductor as version 15 stored it (an example of release 3.11).
#[test]
fn a_stored_v15_file_opens_and_is_written_as_the_current_version() {
    let old = include_str!("data/v15_buck_inductor.jouleon");
    let current = old.replacen("\"format_version\": 15,", "\"format_version\": 23,", 1);
    assert_ne!(current, old);
    let doc = ProjectDocument::from_json(old).unwrap();
    assert_eq!(doc.to_json().unwrap(), current);
    assert_eq!(doc, ProjectDocument::from_json(&current).unwrap());
    assert!(doc.project.study.inductor().is_some());
}

/// A supply with its negative line at the reference, as on a test bench: the network of that line
/// has nothing to filter against, the levels still come out. A short of a line or of the converter
/// side is an error.
#[test]
fn a_grounded_supply_is_allowed() {
    let mut p = project();
    let s = schematic(&mut p);
    let lisn = s.symbols.iter().find(|y| y.name == "LISN1").unwrap();
    let pins = lisn.pins();
    // Net labels of one name at both pins.
    let join = |s: &Schematic, a: usize, b: usize| {
        let mut s = s.clone();
        for p in [pins[a], pins[b]] {
            let label = json!({ "name": "", "kind": "net_label", "params": { "net": "joined" },
                                "position": { "x": p.x, "y": p.y } });
            s.symbols.push(serde_json::from_value(label).unwrap());
        }
        s
    };
    let grounded = join(s, 1, 4);
    let r = analyse_emission(
        &grounded,
        &ideal(),
        &EmissionContext::default(),
        &mut |_| Control::Continue,
    )
    .unwrap();
    assert!(r.disturbance.line_1.iter().all(|x| x.is_finite()));
    assert!(join(s, 3, 4).to_circuit().is_err());
    assert!(join(s, 1, 3).to_circuit().is_err());
}

#[test]
fn version_16_keys_are_rejected_in_older_versions() {
    let base = || -> Value { serde_json::from_str(HALF_BRIDGE).unwrap() };
    let mut all = base();
    let mut drawn = base();
    drawn["study"]["analysis"]
        .as_object_mut()
        .unwrap()
        .remove("emc");
    let mut parasitic = drawn.clone();
    let symbols = parasitic["study"]["schematic"]["symbols"]
        .as_array_mut()
        .unwrap();
    symbols.retain(|s| s["kind"] != "lisn");
    for (v, what) in [
        (&mut all, "study.analysis.emc"),
        (&mut drawn, "lisn"),
        (&mut parasitic, "parasitics"),
    ] {
        v["format_version"] = json!(15);
        let e = Project::from_json(&v.to_string()).unwrap_err().to_string();
        assert!(e.contains(what) && e.contains("added in version 16"), "{e}");
        v["format_version"] = json!(16);
        Project::from_json(&v.to_string()).unwrap();
    }
}

/// The parasitics are in the circuit of the EMC analysis and nowhere else.
#[test]
fn parasitics_act_in_the_emc_analysis_only() {
    let mut p = project();
    let s = schematic(&mut p);
    let plain = s.to_circuit().unwrap().circuit;
    let e = emission_circuit(s).unwrap();
    let has = |c: &jouleon_core::circuit::Circuit, n: &str| c.elements.iter().any(|e| e.name == n);
    for n in ["C1.esr", "C1.esl", "C2.esl", "Q2.c_case"] {
        assert!(!has(&plain, n) && has(&e.circuit, n), "{n}");
    }
    assert_eq!(e.stray.len(), 2);
    let find = |n: &str| e.circuit.elements.iter().find(|e| e.name == n).unwrap();
    // C1, ESR and ESL in series between the nodes of the drawn capacitor.
    let drawn = plain.elements.iter().find(|e| e.name == "C1").unwrap();
    assert_eq!(find("C1").a, drawn.a);
    assert_eq!(find("C1").b, find("C1.esr").a);
    assert_eq!(find("C1.esr").b, find("C1.esl").a);
    assert_eq!(find("C1.esl").b, drawn.b);
    // From the drain of Q2 to the reference.
    assert_eq!(find("Q2.c_case").a, find("Q2").a);
    assert_eq!(find("Q2.c_case").b, e.ports.reference);
    for s in &mut s.symbols {
        s.parasitics = Parasitics::default();
    }
    assert_eq!(s.to_circuit().unwrap().circuit, plain);
}

/// A diode is cooled at its cathode, and an inductor gets its winding capacitance in parallel.
#[test]
fn diode_and_inductor_parasitics() {
    let text = HALF_BRIDGE
        .replace("\"kind\": \"current_source\"", "\"kind\": \"inductor\"")
        .replace("\"name\": \"I1\"", "\"name\": \"L1\"");
    let mut v: Value = serde_json::from_str(&text).unwrap();
    let symbols = v["study"]["schematic"]["symbols"].as_array_mut().unwrap();
    for s in symbols {
        if s["name"] == "L1" {
            s["params"] = json!({ "l": 1e-4 });
            s["parasitics"] = json!({ "c_par": 2e-11 });
        }
        if s["name"] == "Q2" {
            // Upside down: the anode at the negative rail.
            s["kind"] = json!("diode");
            s["params"] = json!({ "r_on": 0.02, "r_off": 1e8, "v_f0": 1.0 });
            s["rotation"] = json!(180);
        }
    }
    let mut p = Project::from_json(&v.to_string()).unwrap();
    let e = emission_circuit(schematic(&mut p)).unwrap();
    let find = |n: &str| e.circuit.elements.iter().find(|e| e.name == n).unwrap();
    assert_eq!(find("Q2.c_case").a, find("Q2").b);
    assert_ne!(find("Q2").b, find("C1").b);
    let (l, c) = (find("L1"), find("L1.c_par"));
    assert_eq!((l.a, l.b), (c.a, c.b));
    assert!(matches!(c.kind, ElementKind::Capacitor { c, .. } if c == 2e-11));
}

#[test]
fn notes_and_errors() {
    let mut p = project();
    let r = run(&p, Some(&ideal())).unwrap();
    assert!(r.notes.contains(&EmissionNote::IdealEdges));
    assert!(r.notes.iter().any(
        |n| matches!(n, EmissionNote::SeriesInductanceIgnored { parts } if parts == &["C1", "C2"])
    ));
    for n in &r.notes {
        assert!(!n.to_string().contains("pass"), "{n}");
    }
    let error = |p: &Project, s: &EmcSettings| run(p, Some(s)).unwrap_err().to_string();
    let mut unknown = ideal();
    unknown.limits = vec!["cispr99".into()];
    assert!(error(&p, &unknown).contains("cispr99"));
    let zero = EmcSettings {
        settle_periods: 0,
        ..ideal()
    };
    assert!(error(&p, &zero).contains("settle_periods"));
    let stopped = analyse_project_emission(&p, Some(&ideal()), &mut |_| Control::Stop);
    assert!(stopped.is_err());

    // Two networks, then none.
    let s = schematic(&mut p);
    let at = |s: &Schematic| {
        s.symbols
            .iter()
            .position(|y| matches!(y.data, SymbolData::Lisn(_)))
            .unwrap()
    };
    let mut second = s.symbols[at(s)].clone();
    second.name = "LISN2".into();
    s.symbols.push(second);
    assert!(error(&p, &ideal()).contains("several"));
    let s = schematic(&mut p);
    s.symbols.retain(|y| !matches!(y.data, SymbolData::Lisn(_)));
    assert!(error(&p, &ideal()).contains("artificial network"));
    assert!(emission_netlist(schematic(&mut p)).is_err());
}

#[test]
fn bad_parasitics_are_diagnostics() {
    let mut p = project();
    let s = schematic(&mut p);
    let k = s.symbols.iter().position(|y| y.name == "Q1").unwrap();
    s.symbols[k].parasitics.esl = Some(1e-9);
    s.symbols[k].parasitics.c_case = Some(-1.0);
    let errors: Vec<_> = s
        .validate()
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(set_parasitic_parameter(&mut s.symbols[k], "esr", 1.0).is_err());
    assert!(set_parasitic_parameter(&mut s.symbols[k], "c_case", f64::NAN).is_err());
    set_parasitic_parameter(&mut s.symbols[k], "c_case", 0.0).unwrap();
    assert_eq!(s.symbols[k].parasitics.c_case, None);
}

/// The values of the network and the parasitics can be edited by their keys, as the assistant
/// does.
#[test]
fn edits_by_key() {
    let d = ProjectDocument::from_json(HALF_BRIDGE).unwrap();
    let edit = |key: &str, x: f64| Edit {
        parameter: key.into(),
        value: EditValue::Number(x),
    };
    let r = apply_edits(
        &d,
        &[
            edit("LISN1.l", 50e-6),
            edit("Q2.c_case", 47e-12),
            edit("C1.esl", 0.0),
        ],
        &Library::default(),
    )
    .unwrap();
    let mut p = r.document.project;
    let s = schematic(&mut p);
    let get = |n: &str| s.symbols.iter().find(|y| y.name == n).unwrap();
    let SymbolData::Lisn(an) = get("LISN1").data else {
        unreachable!()
    };
    assert_eq!(
        an,
        ArtificialNetwork {
            l: 50e-6,
            ..ArtificialNetwork::LINE_5_UH
        }
    );
    assert_eq!(parasitic_parameter(get("Q2"), "c_case"), Some(47e-12));
    assert_eq!(parasitic_parameter(get("C1"), "esl"), None);
}

/// The netlist has the series inductances as inductors, and the dead time of 200 ns in the pulses
/// of both gates (10 µs, duty cycle 0.5): Q1 is on from 0.2 to 5 µs, Q2 is off from 0 to 5.2 µs.
#[test]
fn spice_netlist() {
    let mut p = project();
    let text = emission_netlist(schematic(&mut p)).unwrap();
    for (q, want) in [
        ("Q1", [0.0, 1.0, 0.2e-6, 4.8e-6]),
        ("Q2", [1.0, 0.0, 0.0, 5.2e-6]),
    ] {
        let card = text.lines().find(|l| l.starts_with(&format!("VG_{q} ")));
        let x: Vec<f64> = card
            .unwrap()
            .split(['(', ')'])
            .nth(1)
            .unwrap()
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        for (a, b) in [x[0], x[1], x[2], x[5]].iter().zip(want) {
            assert!((a - b).abs() < 1e-15 + 1e-9 * b, "{q}: {x:?}");
        }
        assert!((x[6] - 10e-6).abs() < 1e-14);
    }
    assert!(text.to_lowercase().contains("c1.esl"), "{text}");
    assert!(text.contains("2e-8"), "{text}");
}

/// The second leg of a full bridge: shifted by half a period, the off-time of the lower switch
/// goes past the end of the period. Q2 is on from 0.2 to 5 µs (off from 5 to 10.2 µs).
#[test]
fn spice_netlist_of_a_shifted_leg() {
    let mut p = project();
    for s in &mut schematic(&mut p).symbols {
        if let SymbolData::Mosfet { gate, .. } = &mut s.data {
            gate.phase = 0.5;
        }
    }
    let text = emission_netlist(schematic(&mut p)).unwrap();
    for (q, start) in [("Q1", 5.2e-6), ("Q2", 0.2e-6)] {
        let card = text.lines().find(|l| l.starts_with(&format!("VG_{q} ")));
        let inside = card.unwrap().split(['(', ')']).nth(1).unwrap();
        let x: Vec<f64> = inside
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        for (a, b) in [x[0], x[1], x[2], x[5]]
            .iter()
            .zip([0.0, 1.0, start, 4.8e-6])
        {
            assert!((a - b).abs() < 1e-15 + 1e-9 * b, "{q}: {x:?}");
        }
    }
}

/// Taking the network out of the drawing and putting it in again gives the same circuit, up to the
/// place of the ground: the levels are the same. Here the ground of the drawing is the negative
/// rail and the reference is a net of its own.
#[test]
fn an_inserted_network_gives_the_levels_of_the_drawn_one() {
    let mut drawn = project();
    // Remove the 1 Ω of the supply from both: the network goes directly to the source.
    let mut v: Value = serde_json::from_str(HALF_BRIDGE).unwrap();
    let s = &mut v["study"]["schematic"];
    for y in s["symbols"].as_array_mut().unwrap() {
        if y["name"] == "R1" {
            y["params"]["r"] = json!(1e-6);
        }
    }
    let base = Project::from_json(&v.to_string()).unwrap();
    drawn.study = base.study.clone();

    let s = &mut v["study"]["schematic"];
    let symbols = s["symbols"].as_array_mut().unwrap();
    symbols.retain(|y| y["kind"] != "lisn" && y["kind"] != "ground" && y["name"] != "R1");
    for y in symbols.iter_mut() {
        if y["name"] == "V1" {
            y["position"] = json!({ "x": 3, "y": 0 });
        }
    }
    let at = |x: i32, y: i32| json!({ "x": x, "y": y });
    let one =
        |kind: &str, x: i32, y: i32| json!({ "name": "", "kind": kind, "position": at(x, y) });
    symbols.push(one("ground", 5, 6));
    let mut pe = one("net_label", 19, 0);
    pe["params"] = json!({ "net": "chassis" });
    symbols.push(pe);
    let wires = s["wires"].as_array_mut().unwrap();
    wires.retain(|w| {
        w["points"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["x"].as_i64() >= Some(3))
    });
    let mut p = Project::from_json(&v.to_string()).unwrap();
    let s = schematic(&mut p);
    let name = insert_network(s, None, ArtificialNetwork::LINE_5_UH).unwrap();
    assert_eq!(name, "LISN1");
    // The Y capacitors go to the reference.
    for y in &mut s.symbols {
        if let SymbolData::NetLabel { net } = &mut y.data {
            if net == "chassis" {
                *net = "PE".into();
            }
        }
    }
    assert!(insert_network(s, None, ArtificialNetwork::LINE_5_UH).is_err());
    let e = emission_circuit(s).unwrap();
    assert_ne!(e.ports.reference, jouleon_core::circuit::NodeId::GROUND);

    let a = run(&drawn, Some(&ideal())).unwrap().disturbance;
    let b = run(&p, Some(&ideal())).unwrap().disturbance;
    for trace in [Trace::Common, Trace::Differential] {
        for (k, (x, y)) in a.levels(trace).iter().zip(b.levels(trace)).enumerate() {
            assert!(
                (x - y).abs() < 0.1 || x.max(*y) < 40.0,
                "{trace:?} {k}: {x} / {y}"
            );
        }
    }
}

#[test]
fn insert_network_names_the_supply() {
    let text = "two sources\nV1 a 0 10\nV2 b 0 5\nR1 a b 1\n.end\n";
    let mut s = Schematic::from_spice(text).unwrap();
    let before = s.clone();
    let an = ArtificialNetwork::LINE_50_UH;
    let e = insert_network(&mut s, None, an).unwrap_err();
    assert!(e.contains("V1, V2"), "{e}");
    assert!(insert_network(&mut s, Some("R1"), an).is_err());
    assert_eq!(s, before);
    insert_network(&mut s, Some("V2"), an).unwrap();
    let c = s.to_circuit().unwrap().circuit;
    let find = |n: &str| c.elements.iter().find(|e| e.name == n).unwrap();
    assert_eq!(find("LISN1.1.L").b, find("R1").b);
    assert_eq!(find("LISN1.1.L").a, find("V2").a);
    assert_eq!(find("LISN1.2.L").a, find("V2").b);
    assert_eq!(find("LISN1.2.L").b, find("V1").b);
}

/// Without a DC source the sine source of the mains is the supply; a DC source has precedence.
#[test]
fn insert_network_takes_the_mains_as_supply() {
    let an = ArtificialNetwork::LINE_50_UH;
    let mains = "mains\nV1 a 0 SIN(0 325 50)\nR1 a 0 100\n.end\n";
    let mut s = Schematic::from_spice(mains).unwrap();
    insert_network(&mut s, None, an).unwrap();
    let c = s.to_circuit().unwrap().circuit;
    let find = |n: &str| c.elements.iter().find(|e| e.name == n).unwrap();
    assert_eq!(find("LISN1.1.L").a, find("V1").a);
    assert_eq!(find("LISN1.1.L").b, find("R1").a);

    let both = "both\nV1 a 0 SIN(0 325 50)\nV2 b 0 5\nR1 a b 100\n.end\n";
    let mut s = Schematic::from_spice(both).unwrap();
    insert_network(&mut s, None, an).unwrap();
    let c = s.to_circuit().unwrap().circuit;
    let find = |n: &str| c.elements.iter().find(|e| e.name == n).unwrap();
    assert_eq!(find("LISN1.1.L").a, find("V2").a);
}
