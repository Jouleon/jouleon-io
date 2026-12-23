//! Format version 11: the v2.3.0 template studies (boost, DAB, full bridge, flyback,
//! push-pull, CLLC, bidirectional CLL), the stored schematic `study.schematic` on every
//! template study, and the template registry.
//!
//! Stored files (`tests/data/`): `v11_dab.jouleon` (the registry's default DAB project) and
//! `v11_buck_schematic.jouleon` (the default buck with a stored schematic, the RC schematic of
//! `v9_circuit_rc.jouleon`).

use jouleon_io::schematic::templates::template_schematic;
use jouleon_io::{
    set_parameter, template_default_project, template_value, IoError, Project, ProjectDocument,
    ProjectParameter, Simulation, SimulationMode, Study, TemplateTopology, FORMAT_VERSION,
};

const V11_DAB: &str = include_str!("data/v11_dab.jouleon");
const V11_BUCK: &str = include_str!("data/v11_buck_schematic.jouleon");
const V9_CIRCUIT: &str = include_str!("data/v9_circuit_rc.jouleon");

#[test]
fn stored_v11_files_open_and_write_back_identically() {
    assert_eq!(FORMAT_VERSION, 14);
    for text in [V11_DAB, V11_BUCK] {
        let p = Project::from_json(text).unwrap();
        // Written back as the current version (v11 → v12 adds only optional keys).
        let current = text.replacen("\"format_version\": 11,", "\"format_version\": 14,", 1);
        assert_ne!(current, text);
        assert_eq!(p.to_json().unwrap(), current);
    }
    let dab = Project::from_json(V11_DAB).unwrap();
    assert_eq!(dab, template_default_project(TemplateTopology::Dab));
    let Study::Dab {
        operating_point: op,
        primary,
        secondary,
        schematic,
    } = &dab.study
    else {
        panic!("not a DAB study")
    };
    // The values written in the file, read back as SI numbers.
    assert_eq!((op.v_in, op.v_out, op.n), (800.0, 400.0, 2.0));
    assert_eq!((op.l_s, op.f_sw), (60e-6, 100e3));
    assert!((op.phase_shift - std::f64::consts::PI / 6.0).abs() < 1e-15);
    assert_eq!(primary[0], "primary_a_upper");
    assert_eq!(secondary[3], "secondary_b_lower");
    assert!(schematic.is_none());

    // The buck's stored schematic is the RC schematic of the v9 file, unchanged.
    let buck = Project::from_json(V11_BUCK).unwrap();
    let rc = Project::from_json(V9_CIRCUIT).unwrap();
    let Study::Circuit { schematic: rc, .. } = rc.study else {
        panic!("not a circuit study")
    };
    assert_eq!(buck.study.template_schematic(), Some(&rc));
}

#[test]
fn v11_features_are_rejected_in_older_versions() {
    for (text, what) in [(V11_DAB, "\"dab\" study"), (V11_BUCK, "study.schematic")] {
        let old = text.replacen("\"format_version\": 11,", "\"format_version\": 10,", 1);
        assert_ne!(old, text);
        let e = ProjectDocument::from_json(&old).unwrap_err();
        assert!(matches!(e, IoError::Invalid(_)), "{e:?}");
        let msg = e.to_string();
        assert!(
            msg.contains(what) && msg.contains("added in version 11"),
            "{msg}"
        );
    }
    // Without the stored schematic a buck is a valid version-10 file (migration v10 → v11:
    // nothing but the version).
    let mut buck = Project::from_json(V11_BUCK).unwrap();
    *buck.study.template_schematic_mut().unwrap() = None;
    let v10 =
        buck.to_json()
            .unwrap()
            .replacen("\"format_version\": 14,", "\"format_version\": 10,", 1);
    assert_eq!(Project::from_json(&v10).unwrap(), buck);
}

#[test]
fn every_template_round_trips_with_a_stored_schematic() {
    let rc = match Project::from_json(V9_CIRCUIT).unwrap().study {
        Study::Circuit { schematic, .. } => schematic,
        _ => unreachable!(),
    };
    for t in TemplateTopology::ALL {
        let mut p = template_default_project(t);
        *p.study.template_schematic_mut().unwrap() = Some(rc.clone());
        let s = p.to_json().unwrap();
        assert!(s.contains("\"schematic\""), "{t}");
        assert_eq!(Project::from_json(&s).unwrap(), p, "{t}");
    }
}

#[test]
fn stored_schematic_part_references_must_resolve() {
    let mut p = Project::from_json(V11_BUCK).unwrap();
    let sch = p.study.template_schematic_mut().unwrap().as_mut().unwrap();
    sch.symbols[0].part = Some("nope".into());
    let e = p.to_json().unwrap_err();
    assert!(
        e.to_string().contains("study.schematic.symbols[0].part"),
        "{e}"
    );
}

#[test]
fn bad_template_studies_are_rejected() {
    let edit = |f: &dyn Fn(&mut serde_json::Value)| {
        let mut v: serde_json::Value = serde_json::from_str(V11_DAB).unwrap();
        f(&mut v);
        Project::from_json(&v.to_string())
    };
    // Unknown part, a part used twice, the wrong number of bridge positions.
    for (f, kind) in [
        (
            Box::new(|v: &mut serde_json::Value| v["study"]["primary"][0] = "nope".into())
                as Box<dyn Fn(&mut serde_json::Value)>,
            "invalid",
        ),
        (
            Box::new(|v: &mut serde_json::Value| {
                v["study"]["secondary"][0] = "primary_a_upper".into()
            }),
            "invalid",
        ),
        (
            Box::new(|v: &mut serde_json::Value| {
                v["study"]["primary"].as_array_mut().unwrap().pop();
            }),
            "json",
        ),
        (
            Box::new(|v: &mut serde_json::Value| {
                v["study"]["operating_point"]
                    .as_object_mut()
                    .unwrap()
                    .remove("phase_shift");
            }),
            "json",
        ),
    ] {
        let e = edit(&*f).unwrap_err();
        match kind {
            "invalid" => assert!(matches!(e, IoError::Invalid(_)), "{e:?}"),
            _ => assert!(matches!(e, IoError::Json(_)), "{e:?}"),
        }
    }
    // A non-finite number cannot be written.
    let mut p = Project::from_json(V11_DAB).unwrap();
    if let Study::Dab {
        operating_point, ..
    } = &mut p.study
    {
        operating_point.l_s = f64::NAN;
    }
    let e = p.to_json().unwrap_err();
    assert!(e.to_string().contains("study.operating_point.l_s"), "{e}");
}

/// Every template of the registry is implemented: the registry's flag agrees with the
/// evaluation (the default project of every template evaluates in the analytic mode 1 to a finite loss and
/// an efficiency in (0, 1]) and with the stored schematic layout.
#[test]
fn every_template_default_project_evaluates_in_mode_1() {
    for t in TemplateTopology::ALL {
        let info = t.info();
        assert!(info.implemented && info.task.is_none(), "{t}");
        let p = Project {
            simulation: Simulation {
                mode: SimulationMode::Analytic,
                ..Simulation::default()
            },
            ..template_default_project(t)
        };
        let r = jouleon_io::evaluate(&p).unwrap_or_else(|e| panic!("{t}: {e}"));
        assert_eq!(r.mode, SimulationMode::Analytic, "{t}");
        assert!(
            r.total_loss.is_finite() && r.total_loss > 0.0,
            "{t}: {}",
            r.total_loss
        );
        let eta = r.efficiency.unwrap_or_else(|| panic!("{t}: no efficiency"));
        assert!(eta > 0.0 && eta <= 1.0, "{t}: {eta}");
        // One device result per part of the study (registry roles).
        assert!(!r.devices.is_empty(), "{t}");
        // The layout of the template schematic exists as well.
        template_schematic(&p.study).unwrap_or_else(|e| panic!("{t}: {e}"));
    }
}

/// The default B6 is the stored example project: same parts, cooling and operating point. Only
/// the junction-to-case resistances of the stored file (0.2 and 0.35 K/W) are not taken over:
/// they would stay when the user picks another part, so the library's values count.
#[test]
fn the_default_b6_is_the_stored_shared_heatsink_project() {
    let stored =
        ProjectDocument::from_json(include_str!("data/v3_b6_shared_heatsink.jouleon")).unwrap();
    let p = template_default_project(TemplateTopology::B6);
    assert_eq!(p.parts, stored.project.parts);
    let mut thermal = stored.project.thermal;
    let jouleon_io::ThermalSetup::SharedHeatsink { devices, .. } = &mut thermal else {
        panic!("shared heat sink");
    };
    for d in devices {
        assert!(d.junction_case.take().is_some());
    }
    assert_eq!(p.thermal, thermal);
    assert_eq!(p.study, stored.project.study);
}

#[test]
fn new_parameters_set_the_registry_fields() {
    let mut p = Project::from_json(V11_DAB).unwrap();
    set_parameter(&mut p, ProjectParameter::PhaseShift, -0.3).unwrap();
    set_parameter(&mut p, ProjectParameter::TurnsRatio, 2.5).unwrap();
    set_parameter(&mut p, ProjectParameter::SeriesInductance, 40e-6).unwrap();
    assert_eq!(template_value(&p.study, "phase_shift"), Some(-0.3));
    assert_eq!(template_value(&p.study, "n"), Some(2.5));
    assert_eq!(template_value(&p.study, "l_s"), Some(40e-6));
    // A DAB has no magnetizing inductance input, a buck no phase shift.
    assert!(set_parameter(&mut p, ProjectParameter::MagnetizingInductance, 1e-3).is_err());
    let mut b = Project::from_json(V11_BUCK).unwrap();
    assert!(set_parameter(&mut b, ProjectParameter::PhaseShift, 0.1).is_err());
    // The stored schematic survives a parameter change (it is regenerated by the layout,
    // V23-IO-01, not by set_parameter).
    set_parameter(&mut b, ProjectParameter::LoadCurrent, 10.0).unwrap();
    assert!(b.study.template_schematic().is_some());
}
