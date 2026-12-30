//! Format version 9: the own-circuit study (`Study::Circuit`), its migration v8 → v9 and the
//! run of the embedded schematic (`simulate_schematic`).
//!
//! Independent expected value of the run (RC step, the circuit of the reference case
//! `tests/reference/transient/rc-step`: V = 10 V, R = 1 kΩ, C = 1 µF, τ = RC = 1 ms, C empty at
//! t = 0): the current is i(t) = (V/R)·e^(−t/τ), so the energy dissipated in R up to t is
//! E_R(t) = ∫ R·i² dt = (C·V²/2)·(1 − e^(−2t/τ)), and the source delivers
//! E_V(t) = ∫ V·i dt = C·V²·(1 − e^(−t/τ)). Averaged over the whole run t_stop = 5 ms:
//! P_R = 50 µJ·(1 − e^(−10)) / 5 ms and P_V = −100 µJ·(1 − e^(−5)) / 5 ms (delivered, so
//! negative as absorbed power); the capacitor stores the difference.

use jouleon_core::circuit::{Control, Progress};
use jouleon_io::schematic::Schematic;
use jouleon_io::{
    evaluate, simulate_schematic, CircuitAnalysis, CircuitAnalysisMode, IoError, Project,
    ProjectDocument, Study, FORMAT_VERSION,
};

const V9_CIRCUIT: &str = include_str!("data/v9_circuit_rc.jouleon");

fn rc_schematic() -> Schematic {
    Schematic::from_spice(
        "RC step (tests/reference/transient/rc-step)\n\
         V1 in 0 DC 10\n\
         R1 in out 1k\n\
         C1 out 0 1uF IC=0\n\
         .end\n",
    )
    .unwrap()
}

fn rc_analysis() -> CircuitAnalysis {
    CircuitAnalysis {
        mode: CircuitAnalysisMode::Transient,
        t_stop: 5e-3,
        h_max: 10e-6,
        period: None,
        dc_start: false,
        controller: None,
        emc: None,
        passives: Vec::new(),
        junction_over_time: None,
        frequency_response: None,
    }
}

fn no_observer() -> impl FnMut(Progress) -> Control {
    |_| Control::Continue
}

#[test]
fn stored_v9_circuit_project_migrates_to_v10_unchanged() {
    assert_eq!(FORMAT_VERSION, 23);
    let doc = ProjectDocument::from_json(V9_CIRCUIT).unwrap();
    let Study::Circuit {
        schematic,
        analysis,
        ..
    } = &doc.project.study
    else {
        panic!("not a circuit study: {:?}", doc.project.study)
    };
    assert_eq!(analysis, &rc_analysis());
    assert_eq!(schematic.symbols.len(), rc_schematic().symbols.len());
    assert!(doc.project.parts.is_empty());
    // Migration v9 → v10 changes nothing but the version.
    assert_eq!(
        doc.to_json().unwrap(),
        V9_CIRCUIT.replacen("\"format_version\": 9,", "\"format_version\": 23,", 1)
    );
    // The embedded schematic is the schematic file's data: written out as a `*.jsch.json`
    // file it reads back equal.
    assert_eq!(
        &Schematic::from_json(&schematic.to_json()).unwrap(),
        schematic
    );
}

#[test]
fn circuit_project_built_in_code_round_trips() {
    let mut p = Project::from_json(V9_CIRCUIT).unwrap();
    p.study = Study::Circuit {
        schematic: rc_schematic(),
        analysis: CircuitAnalysis {
            mode: CircuitAnalysisMode::PeriodicShooting,
            period: Some(1e-3),
            dc_start: true,
            controller: None,
            ..rc_analysis()
        },
        junction_temperature: None,
    };
    let s = p.to_json().unwrap();
    assert!(s.starts_with("{\n  \"format_version\": 23,"));
    let q = Project::from_json(&s).unwrap();
    assert_eq!(q, p);
    assert_eq!(q.to_json().unwrap(), s);
}

#[test]
fn circuit_study_in_an_older_version_is_rejected() {
    let text = V9_CIRCUIT.replacen("\"format_version\": 9,", "\"format_version\": 8,", 1);
    let e = ProjectDocument::from_json(&text).unwrap_err();
    assert!(matches!(e, IoError::Invalid(_)), "{e:?}");
    assert!(e.to_string().contains("added in version 9"), "{e}");
}

#[test]
fn invalid_analysis_numbers_are_rejected_on_load() {
    for (key, bad) in [("t_stop", "0.0"), ("h_max", "-1.0"), ("period", "0.0")] {
        let mut v: serde_json::Value = serde_json::from_str(V9_CIRCUIT).unwrap();
        v["study"]["analysis"][key] = serde_json::from_str(bad).unwrap();
        let e = Project::from_json(&v.to_string()).unwrap_err();
        assert!(e.to_string().contains("study.analysis"), "{key}: {e}");
    }
}

#[test]
fn template_evaluation_of_a_circuit_study_is_unsupported() {
    let p = Project::from_json(V9_CIRCUIT).unwrap();
    assert!(matches!(evaluate(&p), Err(IoError::Unsupported(_))));
}

#[test]
fn rc_step_average_powers_match_the_closed_form() {
    let p = Project::from_json(V9_CIRCUIT).unwrap();
    let Study::Circuit {
        schematic,
        analysis,
        ..
    } = &p.study
    else {
        unreachable!()
    };
    let run = simulate_schematic(schematic, analysis, &mut no_observer()).unwrap();
    assert_eq!((run.window_start, run.window_end), (0.0, 5e-3));
    assert_eq!(run.t_end, 5e-3);
    assert!(run.residual.is_none());
    let p_of = |name: &str| {
        run.element_power
            .iter()
            .find(|e| e.element == name)
            .unwrap_or_else(|| panic!("{name} missing"))
            .p
    };
    let (v, c, tau, t) = (10.0_f64, 1e-6_f64, 1e-3_f64, 5e-3_f64);
    let p_r = c * v * v / 2.0 * (1.0 - (-2.0 * t / tau).exp()) / t;
    let p_v = -c * v * v * (1.0 - (-t / tau).exp()) / t;
    // rel 1e-3: the adaptive integration's local-truncation-error tolerance is 1e-4 per step;
    // the window integral of the piecewise-linear waveforms adds its own trapezoid error.
    for (name, want) in [("R1", p_r), ("V1", p_v)] {
        let got = p_of(name);
        assert!(
            (got - want).abs() <= 1e-3 * want.abs(),
            "{name}: {got} W, expected {want} W"
        );
    }
    // Every element of the netlist has its symbol.
    assert!(run.element_power.iter().all(|e| e.symbol.is_some()));
}

#[test]
fn periodic_analysis_without_period_is_a_settings_error() {
    let s = rc_schematic();
    let a = CircuitAnalysis {
        mode: CircuitAnalysisMode::PeriodicBruteForce,
        ..rc_analysis()
    };
    let e = simulate_schematic(&s, &a, &mut no_observer()).unwrap_err();
    assert_eq!(e.to_string(), "the periodic steady state needs a period");
}

#[test]
fn a_schematic_with_errors_is_reported() {
    let mut s = rc_schematic();
    s.symbols
        .retain(|y| y.kind() != jouleon_io::schematic::SymbolKind::Ground);
    let e = simulate_schematic(&s, &rc_analysis(), &mut no_observer()).unwrap_err();
    assert!(e.to_string().contains("invalid schematic"), "{e}");
}

#[test]
fn the_observer_can_cancel() {
    let s = rc_schematic();
    let mut stop = |_: Progress| Control::Stop;
    let e = simulate_schematic(&s, &rc_analysis(), &mut stop).unwrap_err();
    assert!(e.to_string().contains("cancel"), "{e}");
}
