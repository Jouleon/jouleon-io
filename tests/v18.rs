//! Format version 18: estimate of the radiated emission from a given current
//! (jouleon/jouleon#453).
//!
//! The field model itself is checked in `jouleon-core` (`tests/radiated.rs`); here it is the way from the
//! project and the CSV file to levels, limits and notes.

use jouleon_core::emc::radiated::{AntennaSetup, Cable, FarEnd, Loop, Route};
use jouleon_io::emc::{
    analyse_radiated, current_from_curve, read_current, CurrentCurve, CurrentDetector, Detector,
    RadiatedAnalysis, RadiatedNote, RadiatedSettings, RadiatedSource, SourceShape,
};
use jouleon_io::{IoError, Project, Study, FORMAT_VERSION};
use serde_json::{json, Value};

const V17: &str = include_str!("data/v17_emc_filter.jouleon");

fn cable(name: &str, length: f64) -> RadiatedSource {
    RadiatedSource {
        name: name.into(),
        shape: SourceShape::Cable(Cable::new(length)),
        current: None,
        circuit: None,
    }
}

fn flat(level: f64, detector: CurrentDetector) -> CurrentCurve {
    CurrentCurve {
        detector,
        f: vec![30e6, 300e6],
        level: vec![level, level],
    }
}

fn settings(sources: Vec<RadiatedSource>, limits: &[&str]) -> RadiatedSettings {
    RadiatedSettings {
        sources,
        limits: limits.iter().map(|l| l.to_string()).collect(),
        ..Default::default()
    }
}

fn has(a: &RadiatedAnalysis, test: impl Fn(&RadiatedNote) -> bool) -> bool {
    a.notes.iter().any(test)
}

/// Ott, *Electromagnetic Compatibility Engineering*, 11.7: about 5 µA (14 dBµA) of common-mode current on
/// a cable of 1 m reach the class B limit of the FCC at 3 m near 50 MHz. His formula takes a short antenna; the
/// cable of 1 m is short enough there for an agreement within 6 dB. A check of the order of magnitude only.
#[test]
fn some_microampere_reach_class_b() {
    let a = analyse_radiated(&settings(vec![cable("DC", 1.0)], &["fcc15-class-b-3m"])).unwrap();
    let at_3_m = &a.setups[1];
    assert_eq!(at_3_m.setup, AntennaSetup::SITE_3_M);
    let allowed = &at_3_m.sources[0].allowed[0];
    assert_eq!(allowed.detector, Detector::QuasiPeak);
    let near_50 = allowed
        .points
        .iter()
        .min_by_key(|p| (p.f - 50e6).abs() as u64)
        .unwrap();
    assert!((near_50.low - 14.0).abs() < 6.0, "{near_50:?}");
    let smallest = allowed.smallest().unwrap();
    assert!(allowed.points.iter().all(|p| p.low >= smallest.low));
}

/// level + transfer = field, limit − field = margin, and a current at the allowed level has the margin 0.
#[test]
fn field_margin_and_allowed_current_belong_together() {
    let mut s = settings(vec![cable("DC", 1.5)], &["un-r10-component-1m"]);
    s.sources[0].current = Some(flat(20.0, CurrentDetector::Peak));
    let a = analyse_radiated(&s).unwrap();
    assert_eq!(a.setups.len(), 3);
    let bench = &a.setups[0];
    let r = &bench.sources[0];
    let field = r.field.as_ref().unwrap();
    for (k, f) in field.f.iter().enumerate() {
        let [low, high] = r.transfer.at(*f).unwrap();
        assert!((field.high[k] - 20.0 - high).abs() < 1e-9);
        assert!((field.low[k] - 20.0 - low).abs() < 1e-9);
    }
    assert_eq!((r.allowed.len(), r.margins.len()), (2, 2));
    for (m, allowed) in r.margins.iter().zip(&r.allowed) {
        assert_eq!(m.detector, allowed.detector);
        let worst = m.worst[0];
        assert!((worst.limit - worst.level - worst.margin).abs() < 1e-9);
        let current = allowed.smallest().unwrap().low;
        assert!(
            (current - 20.0 - worst.margin).abs() < 0.2,
            "{current} {worst:?}"
        );
    }
    // The other distances have no limit here, and none is converted.
    for other in &a.setups[1..] {
        assert!(other.limits.is_empty() && other.sources[0].margins.is_empty());
        assert!(other.sources[0].field.is_some());
    }
}

/// An average reading is never compared with a quasi-peak line: it can be below the quasi-peak.
#[test]
fn detectors() {
    for (detector, lines, above) in [
        (CurrentDetector::Peak, 2, true),
        (CurrentDetector::QuasiPeak, 2, true),
        (CurrentDetector::Average, 1, false),
    ] {
        let mut s = settings(vec![cable("DC", 1.5)], &["un-r10-component-1m"]);
        s.sources[0].current = Some(flat(20.0, detector));
        let a = analyse_radiated(&s).unwrap();
        let margins = &a.setups[0].sources[0].margins;
        assert_eq!(margins.len(), lines, "{detector:?}");
        assert_eq!(margins.last().unwrap().detector, Detector::Average);
        assert_eq!(
            has(&a, |n| matches!(n, RadiatedNote::DetectorAbove { .. })),
            above
        );
    }
}

#[test]
fn notes_say_what_is_missing() {
    let a = analyse_radiated(&settings(vec![cable("DC", 1.5)], &[])).unwrap();
    assert_eq!(a.notes[0], RadiatedNote::Estimate);
    assert!(has(&a, |n| *n == RadiatedNote::BenchPlane));
    assert!(has(&a, |n| matches!(n, RadiatedNote::FarEndUnknown { .. })));
    assert!(has(&a, |n| matches!(n, RadiatedNote::RouteUnknown { .. })));
    assert!(!has(&a, |n| matches!(
        n,
        RadiatedNote::LargestCurrent { .. }
    )));

    let mut s = settings(vec![cable("DC", 1.5)], &["cispr11-group1-class-b-10m"]);
    s.setups = vec![AntennaSetup::SITE_3_M];
    s.sources[0].shape = SourceShape::Cable(Cable {
        far_end: Some(FarEnd::Open),
        route: Some(Route::Horizontal),
        ..Cable::new(1.5)
    });
    s.sources[0].current = Some(CurrentCurve {
        detector: CurrentDetector::Peak,
        f: vec![1e6, 50e6, 400e6],
        level: vec![30.0; 3],
    });
    // A loop of 0.1 m²: larger than λ/10 below 300 MHz.
    s.sources.push(RadiatedSource {
        name: "Bus".into(),
        shape: SourceShape::Loop(Loop {
            area: 0.1,
            height: None,
        }),
        current: None,
        circuit: None,
    });
    let a = analyse_radiated(&s).unwrap();
    assert!(has(
        &a,
        |n| matches!(n, RadiatedNote::LargestCurrent { sources } if sources == &["DC"])
    ));
    assert!(has(
        &a,
        |n| matches!(n, RadiatedNote::CurrentRange { source } if source == "DC")
    ));
    assert!(has(
        &a,
        |n| matches!(n, RadiatedNote::LoopNotSmall { source, .. } if source == "Bus")
    ));
    assert!(has(
        &a,
        |n| matches!(n, RadiatedNote::LimitElsewhere { distance, .. } if *distance == 10.0)
    ));
    for n in [
        |n: &RadiatedNote| *n == RadiatedNote::BenchPlane,
        |n: &RadiatedNote| matches!(n, RadiatedNote::FarEndUnknown { .. }),
        |n: &RadiatedNote| matches!(n, RadiatedNote::RouteUnknown { .. }),
    ] {
        assert!(!has(&a, n));
    }
    for n in &a.notes {
        let text = n.to_string().to_lowercase();
        for word in ["passes", "complies", "compliant", "limit is met"] {
            assert!(!text.contains(word), "{text}");
        }
    }
}

#[test]
fn bad_settings_are_errors() {
    let err = |s: &RadiatedSettings| analyse_radiated(s).unwrap_err();
    assert!(err(&settings(vec![], &[])).contains("cable or a loop"));
    let e = err(&settings(vec![cable("a", 1.0), cable("a", 2.0)], &[]));
    assert!(e.contains("twice"), "{e}");
    let e = err(&settings(vec![cable(" ", 1.0)], &[]));
    assert!(e.contains("name"), "{e}");
    for length in [0.0, -1.0, 11.0, f64::NAN, f64::INFINITY] {
        assert!(err(&settings(vec![cable("DC", length)], &[])).contains("DC"));
    }
    let e = err(&settings(vec![cable("DC", 1.0)], &["cispr99"]));
    assert!(e.contains("cispr99"), "{e}");
    let many = (0..9).map(|k| cable(&k.to_string(), 1.0)).collect();
    assert!(err(&settings(many, &[])).contains("at most 8"));
    for (f, level) in [
        (vec![], vec![]),
        (vec![30e6], vec![]),
        (vec![40e6, 30e6], vec![1.0, 1.0]),
        (vec![0.0, 30e6], vec![1.0, 1.0]),
        (vec![30e6], vec![f64::NAN]),
    ] {
        let mut s = settings(vec![cable("DC", 1.0)], &[]);
        s.sources[0].current = Some(CurrentCurve {
            detector: CurrentDetector::Peak,
            f,
            level,
        });
        assert!(err(&s).contains("current"));
    }
    let mut s = settings(vec![cable("DC", 1.0)], &[]);
    s.setups.clear();
    assert!(err(&s).contains("distance"));
    s.setups = vec![AntennaSetup::SITE_3_M; 2];
    assert!(err(&s).contains("twice"));
    let e = err(&settings(
        vec![cable("DC", 1.0)],
        &["un-r10-component-1m", "un-r10-component-1m"],
    ));
    assert!(e.contains("twice"), "{e}");
}

/// 0.05 m² (0.25 m diameter) is too large at 1 m, but not at 3 m and 10 m; the cable next to it stays.
#[test]
fn a_large_loop_is_left_out_where_it_does_not_fit() {
    let large = |area| RadiatedSource {
        name: "Bus".into(),
        shape: SourceShape::Loop(Loop { area, height: None }),
        current: None,
        circuit: None,
    };
    let a = analyse_radiated(&settings(vec![large(0.05), cable("DC", 1.0)], &[])).unwrap();
    let names = |k: usize| -> Vec<&str> {
        let sources = a.setups[k].sources.iter();
        sources.map(|s| s.source.as_str()).collect()
    };
    assert_eq!(names(0), ["DC"]);
    assert_eq!(names(1), ["Bus", "DC"]);
    assert_eq!(names(2), ["Bus", "DC"]);
    assert!(has(
        &a,
        |n| matches!(n, RadiatedNote::LoopTooLarge { source, distance } if source == "Bus" && *distance == 1.0)
    ));
    let mut s = settings(vec![large(0.05)], &[]);
    s.setups = vec![AntennaSetup::BENCH_1_M];
    assert!(analyse_radiated(&s).unwrap_err().contains("too large"));
}

/// The limits hold for 120 kHz, so every comparison says with which bandwidth the current has to be read.
#[test]
fn bandwidth_is_named_with_every_limit() {
    let bandwidth = |limits: &[&str]| {
        let a = analyse_radiated(&settings(vec![cable("DC", 1.0)], limits)).unwrap();
        has(&a, |n| *n == RadiatedNote::Bandwidth)
    };
    assert!(bandwidth(&["fcc15-class-b-3m"]) && !bandwidth(&[]));
}

#[test]
fn current_from_a_file() {
    let curve = |points: &str| {
        let m = read_current(&format!("f (MHz),CM (dBµA)\n{points}"), None, None).unwrap();
        current_from_curve(&m.curves[0])
    };
    // Of the points outside, the nearest one on each side stays.
    let c = curve("1,70\n20,60\n30,40\n300,30\n500,10\n600,0\n").unwrap();
    assert_eq!(c.f, [20e6, 30e6, 300e6, 500e6]);
    assert_eq!(c.level, [60.0, 40.0, 30.0, 10.0]);
    let c = curve("1,70\n20,60\n400,10\n").unwrap();
    assert_eq!(c.f, [20e6, 400e6]);
    let mut s = settings(vec![cable("DC", 1.0)], &[]);
    s.sources[0].current = Some(c);
    let a = analyse_radiated(&s).unwrap();
    let f = &a.setups[0].sources[0].field.as_ref().unwrap().f;
    assert_eq!((f[0], f[f.len() - 1]), (30e6, 300e6));
    assert!(curve("400,60\n500,40\n").is_err());
    for (title, detector) in [
        ("CM (dBµA)", CurrentDetector::Peak),
        ("Peak (dBµA)", CurrentDetector::Peak),
        ("Quasi-peak (dBµA)", CurrentDetector::QuasiPeak),
        ("L1 QP (dBµA)", CurrentDetector::QuasiPeak),
        ("AVG (dBµA)", CurrentDetector::Average),
        ("Mittelwert (dBµA)", CurrentDetector::Average),
        ("Wave (dBµA)", CurrentDetector::Peak),
    ] {
        let m = read_current(&format!("f (MHz),{title}\n30,40\n"), None, None).unwrap();
        let c = current_from_curve(&m.curves[0]).unwrap();
        assert_eq!(c.detector, detector, "{title}");
    }
    let low = read_current("f (MHz),CM (dBµA)\n1,60\n2,40\n", None, None).unwrap();
    let e = current_from_curve(&low.curves[0]).unwrap_err();
    assert!(e.contains("30 MHz"), "{e}");
}

fn with_radiated(version: u32) -> Value {
    let mut v: Value = serde_json::from_str(V17).unwrap();
    v["format_version"] = json!(version);
    v["study"]["analysis"]["emc"]["radiated"] = json!({
        "sources": [
            { "name": "DC input", "type": "cable", "length": 1.5, "far_end": "low",
              "current": { "detector": "quasi_peak", "f": [30e6, 100e6], "level": [30.0, 20.0] } },
            { "name": "Bus bar", "type": "loop", "area": 1e-3 } ],
        "limits": ["un-r10-component-1m"],
    });
    v
}

#[test]
fn stored_v17_file_opens_without_an_estimate() {
    let v: Value = serde_json::from_str(V17).unwrap();
    assert_eq!(v["format_version"], 17);
    let p = Project::from_json(V17).unwrap();
    let Study::Circuit { analysis, .. } = &p.study else {
        panic!("not a circuit");
    };
    let emc = analysis.emc.as_ref().unwrap();
    assert!(emc.radiated.is_none() && emc.filter.is_some());
    let saved: Value = serde_json::from_str(&p.to_json().unwrap()).unwrap();
    assert_eq!(saved["format_version"], FORMAT_VERSION);
    assert!(saved["study"]["analysis"]["emc"].get("radiated").is_none());
}

#[test]
fn estimate_in_the_project_file() {
    let p = Project::from_json(&with_radiated(18).to_string()).unwrap();
    let text = p.to_json().unwrap();
    assert_eq!(Project::from_json(&text).unwrap(), p);
    let Study::Circuit { analysis, .. } = &p.study else {
        panic!("not a circuit");
    };
    let r = analysis.emc.as_ref().unwrap().radiated.as_ref().unwrap();
    assert_eq!(r.setups, RadiatedSettings::default().setups);
    let SourceShape::Cable(c) = &r.sources[0].shape else {
        panic!("not a cable");
    };
    assert_eq!(
        (c.length, c.far_end, c.route),
        (1.5, Some(FarEnd::Low), None)
    );
    let a = analyse_radiated(r).unwrap();
    assert_eq!(a.setups[0].sources.len(), 2);

    let e = Project::from_json(&with_radiated(17).to_string()).unwrap_err();
    assert!(matches!(e, IoError::Invalid(_)));
    assert!(e.to_string().contains("added in version 18"), "{e}");

    let mut bad = with_radiated(18);
    bad["study"]["analysis"]["emc"]["radiated"]["sources"][0]["length"] = json!(-1.0);
    let e = Project::from_json(&bad.to_string()).unwrap_err();
    assert!(e.to_string().contains("DC input"), "{e}");
}
