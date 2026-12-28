//! Format version 19: the current of a radiating cable or loop from the schematic
//! (jouleon/jouleon#453).
//!
//! `tests/data/v18_radiated.jouleon` is the half bridge of `tests/v16.rs` with an estimate of version 18. The
//! calculation itself is checked in `jouleon-core` (`tests/emc_source_current.rs`).

use jouleon_core::circuit::Control;
use jouleon_core::emc::radiated::{AntennaSetup, FarEnd};
use jouleon_io::emc::{
    analyse_project_radiated, analyse_radiated, CircuitCurrent, CurrentCurve, CurrentDetector,
    Detector, EmcSettings, EmissionNote, RadiatedAnalysis, RadiatedNote, SourceShape,
};
use jouleon_io::schematic::set_parasitic_parameter;
use jouleon_io::{
    new_controller, CircuitRunError, ControllerTemplate, IoError, Project, Study, FORMAT_VERSION,
};
use serde_json::Value;

const V18: &str = include_str!("data/v18_radiated.jouleon");

fn emc(p: &mut Project) -> &mut EmcSettings {
    match &mut p.study {
        Study::Circuit { analysis, .. } => analysis.emc.as_mut().unwrap(),
        _ => unreachable!(),
    }
}

/// The project with both currents from the schematic.
fn from_schematic() -> Project {
    let mut p = Project::from_json(V18).unwrap();
    let sources = &mut emc(&mut p).radiated.as_mut().unwrap().sources;
    sources[0].current = None;
    sources[0].circuit = Some(CircuitCurrent::SupplyCable);
    // With the pieces of 50 mm down to the plane at both ends the way is 0.5 m, as in the netlist below.
    if let SourceShape::Cable(c) = &mut sources[0].shape {
        c.length = 0.4;
    }
    sources[1].circuit = Some(CircuitCurrent::Element {
        element: "C2".into(),
    });
    p
}

fn run(p: &Project) -> Result<RadiatedAnalysis, CircuitRunError> {
    analyse_project_radiated(p, None, &mut |_| Control::Continue)
}

/// Peak readings of `tests/ngspice/cable_current.py` of `jouleon-core` for a way of 0.5 m, 50 mm above
/// the plane: tuned frequency in Hz, common-mode current and current of C2 in dBµA.
#[rustfmt::skip]
const NGSPICE: [(f64, f64, f64); 13] = [
    (30e6, 35.38, 99.95),
    (40e6, 33.23, 111.19),
    (50e6, 19.85, 91.71),
    (60e6, 15.61, 83.99),
    (70e6, 13.32, 78.56),
    (85e6, 11.75, 75.77),
    (100e6, 20.42, 68.79),
    (120e6, 8.48, 55.08),
    (150e6, 3.82, 43.70),
    (180e6, 0.31, 33.58),
    (200e6, 0.20, 28.55),
    (250e6, 6.91, 19.22),
    (300e6, 13.74, 15.36),
];

/// The drawn half bridge gives the currents of the independent netlist. The channel corner of a library
/// record is 0.1 V instead of the 0.2 V of the netlist, hence the wider tolerance than in `jouleon-core`.
#[test]
fn currents_of_the_drawn_half_bridge_match_ngspice() {
    let a = run(&from_schematic()).unwrap();
    let s = &a.setups[0].sources;
    let [cable, element] = [0, 1].map(|k| s[k].calculated.as_ref().unwrap());
    for (f, common, loop_current) in NGSPICE {
        let k = cable.f.iter().position(|x| (x - f).abs() < 1.0).unwrap();
        let got = [cable.readings.peak[k], element.readings.peak[k]];
        println!("{f}: {got:.2?} [{common}, {loop_current}]");
        for (got, want) in got.into_iter().zip([common, loop_current]) {
            assert!((got - want).abs() < 0.5, "{f}: {got} instead of {want}");
        }
    }
    // Every limit line is compared with the reading of its own detector.
    let mut detectors = Vec::new();
    for m in &s[0].margins {
        let field = match m.detector {
            Detector::QuasiPeak => &s[0].field,
            Detector::Average => &s[0].average_field,
        };
        let (field, w) = (field.as_ref().unwrap(), &m.worst[0]);
        let k = field.f.iter().position(|f| *f == w.f).unwrap();
        assert_eq!(field.high[k], w.level);
        detectors.push(m.detector);
    }
    assert_eq!(detectors, [Detector::QuasiPeak, Detector::Average]);
    // The far end is the artificial network, and what the user has to know is said.
    let has = |test: &dyn Fn(&RadiatedNote) -> bool| a.notes.iter().any(test);
    assert!(has(
        &|n| matches!(n, RadiatedNote::FromCircuit { sources } if sources.len() == 2)
    ));
    assert!(!has(&|n| matches!(n, RadiatedNote::HighCable { .. })));
    assert!(!has(&|n| matches!(n, RadiatedNote::FarEndUnknown { .. })));
    assert!(!has(&|n| matches!(n, RadiatedNote::NotSettled { .. })));
    let parts = |n: &EmissionNote| matches!(n, EmissionNote::NoSeriesInductance { parts } if parts.len() == 2);
    assert!(a.circuit_notes.iter().any(parts), "{:?}", a.circuit_notes);
}

#[test]
fn a_stored_v18_file_opens_and_a_current_from_the_schematic_needs_version_19() {
    let v: Value = serde_json::from_str(V18).unwrap();
    assert_eq!(v["format_version"], 18);
    let mut p = Project::from_json(V18).unwrap();
    // Given currents only: no calculation of the circuit.
    let a = run(&p).unwrap();
    assert!(a.circuit_notes.is_empty() && a.setups[0].sources[0].calculated.is_none());
    let radiated = emc(&mut p).radiated.clone().unwrap();
    assert_eq!(a, analyse_radiated(&radiated).unwrap());

    let p = from_schematic();
    let text = p.to_json().unwrap();
    assert_eq!(Project::from_json(&text).unwrap(), p);
    let mut v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["format_version"], FORMAT_VERSION);
    let sources = &v["study"]["analysis"]["emc"]["radiated"]["sources"];
    assert_eq!(sources[0]["circuit"]["from"], "supply_cable");
    assert_eq!(sources[1]["circuit"]["from"], "element");
    assert_eq!(sources[1]["circuit"]["element"], "C2");
    v["format_version"] = 18.into();
    let e = Project::from_json(&v.to_string()).unwrap_err();
    assert!(matches!(e, IoError::Invalid(_)));
    assert!(e.to_string().contains("added in version 19"), "{e}");
}

#[test]
fn what_does_not_fit_is_an_error() {
    let error = |change: &dyn Fn(&mut EmcSettings)| {
        let mut p = from_schematic();
        change(emc(&mut p));
        run(&p).unwrap_err().to_string()
    };
    let sources = |e: &mut EmcSettings| std::mem::take(&mut e.radiated.as_mut().unwrap().sources);
    let set = |e: &mut EmcSettings, s| e.radiated.as_mut().unwrap().sources = s;
    let of_source = |j: usize, change: &dyn Fn(&mut jouleon_io::emc::RadiatedSource)| {
        error(&|e| {
            let mut s = sources(e);
            change(&mut s[j]);
            set(e, s);
        })
    };
    let given = CurrentCurve {
        detector: CurrentDetector::Peak,
        f: vec![30e6],
        level: vec![20.0],
    };
    let e = of_source(0, &|s| s.current = Some(given.clone()));
    assert!(e.contains("not both"), "{e}");
    let e = of_source(0, &|s| {
        if let SourceShape::Cable(c) = &mut s.shape {
            c.far_end = Some(FarEnd::Open);
        }
    });
    assert!(e.contains("far end"), "{e}");
    let e = of_source(0, &|s| {
        if let SourceShape::Cable(c) = &mut s.shape {
            c.height = Some(5e-3);
        }
    });
    assert!(e.contains("height of at least 0.0068 m"), "{e}");
    let e = of_source(1, &|s| s.circuit = Some(CircuitCurrent::SupplyCable));
    assert!(e.contains("belongs to a cable"), "{e}");
    let e = of_source(0, &|s| {
        s.circuit = Some(CircuitCurrent::Element {
            element: "C2".into(),
        })
    });
    assert!(e.contains("belongs to a loop"), "{e}");
    for element in ["Q1", "C99"] {
        let e = of_source(1, &|s| {
            s.circuit = Some(CircuitCurrent::Element {
                element: element.into(),
            })
        });
        assert!(e.contains(element), "{e}");
    }
    let e = error(&|e| {
        let mut s = sources(e);
        s[1] = s[0].clone();
        s[1].name = "Second".into();
        set(e, s);
    });
    assert!(e.contains("one supply cable"), "{e}");
    let e = error(&|e| e.edges = None);
    assert!(e.contains("real switching edges"), "{e}");
    // Without the schematic, and without an artificial network.
    let mut p = from_schematic();
    let e = analyse_radiated(emc(&mut p).radiated.as_ref().unwrap()).unwrap_err();
    assert!(e.contains("schematic"), "{e}");
    if let Study::Circuit { schematic, .. } = &mut p.study {
        schematic.symbols.retain(|s| s.name != "LISN1");
    }
    let e = run(&p).unwrap_err().to_string();
    assert!(e.contains("artificial network"), "{e}");
}

/// A controller is not calculated, and the result says so even if nothing else is missing in the circuit.
#[test]
fn an_enabled_controller_is_named() {
    let mut p = from_schematic();
    emc(&mut p).settle_periods = 1;
    let Study::Circuit {
        schematic,
        analysis,
        ..
    } = &mut p.study
    else {
        unreachable!()
    };
    // Nothing else is missing.
    for s in &mut schematic.symbols {
        if ["C3", "C4"].contains(&s.name.as_str()) {
            set_parasitic_parameter(s, "esl", 1e-9).unwrap();
        }
    }
    let radiated = analysis.emc.as_mut().unwrap().radiated.as_mut().unwrap();
    radiated.sources.truncate(1);
    let mut c = new_controller(schematic, ControllerTemplate::Pi);
    c.enabled = true;
    analysis.controller = Some(c);
    let a = run(&p).unwrap();
    assert_eq!(a.circuit_notes, [EmissionNote::ControllerIgnored]);
}

/// On a test site the cable is 0.8 m above the floor and goes down to it at the far end: a way of 1.2 m
/// instead of 0.5 m and 409 Ω instead of 243 Ω against it. So the current is another one, and the bench
/// keeps its own. The higher cable has a note.
#[test]
fn the_height_of_the_cable_counts_per_setup() {
    let mut p = from_schematic();
    let r = emc(&mut p).radiated.as_mut().unwrap();
    r.sources.truncate(1);
    r.setups.push(AntennaSetup::SITE_3_M);
    r.setups.push(AntennaSetup::SITE_10_M);
    emc(&mut p).settle_periods = 1;
    let a = run(&p).unwrap();
    let current = |k: usize| a.setups[k].sources[0].calculated.as_ref().unwrap();
    assert_ne!(current(0), current(1));
    assert_eq!(current(1), current(2));
    let high =
        |n: &&RadiatedNote| matches!(n, RadiatedNote::HighCable { height, .. } if *height == 0.8);
    assert_eq!(a.notes.iter().filter(high).count(), 1);
}
