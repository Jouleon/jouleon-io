//! V23-IO-01: stored schematics of the buck, half bridge and B6 templates.
//!
//! Equivalence: the schematic's circuit (`Schematic::to_circuit`) has the same periodic steady
//! state as the mode-3 template circuit of `jouleon_core::circuit::templates`, so the per-element
//! average powers agree to 1e-9 relative, and the device losses of the schematic run with
//! library parts equal the template's device losses at the same fixed junction temperature.
//! The expected values are those of the template (core) run; the schematic is the new route.

use jouleon_core::circuit::losses::circuit_losses;
use jouleon_core::circuit::templates::{simulate_periodic, JunctionTemperature};
use jouleon_core::circuit::{Control, PeriodicMode, PeriodicOptions};
use jouleon_io::schematic::templates::{project_template_schematic, template_schematic};
use jouleon_io::schematic::Severity;
use jouleon_io::{
    periodic_inputs, simulate_circuit_project, simulate_schematic, template_default_project,
    CircuitAnalysisMode, IoError, Project, Simulation, SimulationMode, Study, TemplateTopology,
};
use jouleon_library::Library;

const TOPOLOGIES: [TemplateTopology; 3] = [
    TemplateTopology::Buck,
    TemplateTopology::HalfBridge,
    TemplateTopology::B6,
];

/// Default project of `t` with the simulation inputs of modes 2/3 set.
fn project(t: TemplateTopology) -> Project {
    let mut p = template_default_project(t);
    p.simulation = Simulation {
        mode: SimulationMode::Shooting,
        c_out: Some(47e-6),
        f_out: Some(100.0),
        ss_tol: Some(1e-12),
        ..Simulation::default()
    };
    p
}

fn rel(a: f64, b: f64, floor: f64) -> f64 {
    (a - b).abs() / b.abs().max(floor)
}

#[test]
fn schematics_are_valid_and_named_after_the_template_nodes() {
    for t in TOPOLOGIES {
        let p = project(t);
        let s = project_template_schematic(&p, &Library::default()).unwrap();
        let errors: Vec<_> = s
            .validate()
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{t}: {errors:?}");
        let nl = s.to_circuit().unwrap();
        assert!(nl.warnings.is_empty(), "{t}: {:?}", nl.warnings);
        // Net labels carry the node names of the template circuit.
        for node in ["in", "sw", "out", "p", "n", "sw_a", "x_c"] {
            let expected = match t {
                TemplateTopology::B6 => matches!(node, "p" | "n" | "sw_a" | "x_c"),
                _ => matches!(node, "in" | "sw" | "out"),
            };
            assert_eq!(nl.circuit.node(node).is_some(), expected, "{t}: {node}");
        }
        // Every MOSFET / IGBT symbol references a part of the study.
        for sym in &s.symbols {
            use jouleon_io::schematic::SymbolKind::{Igbt, Mosfet};
            if matches!(sym.kind(), Mosfet | Igbt) {
                let id = sym.part.as_deref().unwrap();
                assert!(p.part(id).is_some(), "{t}: {id}");
            }
        }
    }
}

#[test]
fn schematic_circuit_has_the_template_steady_state() {
    for t in TOPOLOGIES {
        let p = project(t);
        let c = p.to_circuit_project(&Library::default()).unwrap();
        let Study::Circuit {
            schematic,
            analysis,
            ..
        } = &c.study
        else {
            panic!("{t}: not a circuit study")
        };
        assert_eq!(analysis.mode, CircuitAnalysisMode::PeriodicShooting);
        let run = simulate_schematic(schematic, analysis, &mut |_| Control::Continue).unwrap();
        // The template at the same fixed junction temperature (25 °C, the temperature of the
        // symbol values) with the same solver settings.
        let (template, _, mut opts) =
            periodic_inputs(&p, &p.simulation, PeriodicMode::Shooting).unwrap();
        opts = PeriodicOptions {
            ss_tol: 1e-12,
            ..opts
        };
        let r = simulate_periodic(&template, &JunctionTemperature::Fixed(25.0), &opts).unwrap();
        let power_scale = r
            .element_power
            .iter()
            .map(|e| e.p.abs())
            .fold(0.0, f64::max);
        assert!(power_scale > 1.0, "{t}");
        let mut n = 0;
        for e in &r.element_power {
            let q = run
                .element_power
                .iter()
                .find(|q| q.element == e.name)
                .unwrap_or_else(|| panic!("{t}: schematic has no element {}", e.name));
            // Relative to the element's power, with a floor of 1e-9 of the largest element
            // power for elements that dissipate (almost) nothing (the leakage of an off
            // switch).
            let d = rel(q.p, e.p, 1e-9 * power_scale);
            assert!(
                d < 1e-9,
                "{t}: {}: {} vs {} W (rel {d:e})",
                e.name,
                q.p,
                e.p
            );
            n += 1;
        }
        assert_eq!(n, run.element_power.len(), "{t}: element sets differ");
    }
}

#[test]
fn schematic_circuit_has_the_template_device_losses() {
    // The mode-3 losses: the template's device specifications (its loss models, scaled at the
    // DC-link voltage) applied to the waveforms of the schematic's circuit, against the
    // template's own run at the same junction temperatures.
    for t in TOPOLOGIES {
        let p = project(t);
        let c = p.to_circuit_project(&Library::default()).unwrap();
        let Study::Circuit {
            schematic,
            analysis,
            ..
        } = &c.study
        else {
            unreachable!()
        };
        let run = simulate_schematic(schematic, analysis, &mut |_| Control::Continue).unwrap();
        let (template, _, opts) =
            periodic_inputs(&p, &p.simulation, PeriodicMode::Shooting).unwrap();
        let opts = PeriodicOptions {
            ss_tol: 1e-12,
            ..opts
        };
        let r = simulate_periodic(&template, &JunctionTemperature::Fixed(25.0), &opts).unwrap();
        let t_j = vec![25.0; r.template.devices.len()];
        let l = circuit_losses(
            &run.netlist.circuit,
            &run.waveforms,
            (run.window_start, run.window_end),
            &r.template.devices,
            &t_j,
        )
        .unwrap();
        let total = r.losses.total();
        assert!(total > 0.0, "{t}");
        assert_eq!(l.devices.len(), r.losses.devices.len());
        for (a, b) in l.devices.iter().zip(&r.losses.devices) {
            assert_eq!(a.name, b.name);
            for (x, y, what) in [
                (a.losses.conduction, b.losses.conduction, "conduction"),
                (a.losses.switching, b.losses.switching, "switching"),
            ] {
                let d = rel(x, y, 1e-9 * total);
                assert!(d < 1e-9, "{t}: {} {what}: {x} vs {y} W (rel {d:e})", a.name);
            }
        }
        assert!(rel(l.total(), total, 0.0) < 1e-9, "{t}");
    }
}

#[test]
fn circuit_project_with_parts_is_close_to_the_template() {
    // simulate_circuit_project scales the switching energies with the blocking voltage that
    // each event sees (DeviceSpec::v_commutation = None); the template scales them at the
    // DC-link voltage (the datasheet convention). In the ideal circuit the two voltages differ
    // by the voltages the events actually see, so the totals agree to about
    // 1e-2, not 1e-9; the exact equivalence is the test above.
    for t in TOPOLOGIES {
        let p = project(t);
        let mut c = p.to_circuit_project(&Library::default()).unwrap();
        if let Study::Circuit {
            junction_temperature,
            ..
        } = &mut c.study
        {
            *junction_temperature = Some(25.0);
        }
        let run =
            simulate_circuit_project(&c, &Library::default(), &mut |_| Control::Continue).unwrap();
        let (template, _, opts) =
            periodic_inputs(&p, &p.simulation, PeriodicMode::Shooting).unwrap();
        let r = simulate_periodic(&template, &JunctionTemperature::Fixed(25.0), &opts).unwrap();
        let d = rel(run.device_loss(), r.losses.total(), 0.0);
        assert!(
            d < 1e-2,
            "{t}: {} vs {} W (rel {d:e})",
            run.device_loss(),
            r.losses.total()
        );
    }
}

#[test]
fn template_project_becomes_a_runnable_circuit_project() {
    for t in TOPOLOGIES {
        let p = project(t);
        let c = p.to_circuit_project(&Library::default()).unwrap();
        c.validate().unwrap();
        assert!(matches!(c.study, Study::Circuit { .. }));
        let doc = jouleon_io::ProjectDocument {
            project: c.clone(),
            components: Library::default(),
        };
        // Round trip through the file.
        assert_eq!(Project::from_json(&c.to_json().unwrap()).unwrap(), c);
        drop(doc);
        // Own circuit stays an error for the converter.
        assert!(matches!(
            c.to_circuit_project(&Library::default()),
            Err(IoError::Invalid(_))
        ));
    }
}

#[test]
fn refresh_follows_the_operating_point_and_the_parts() {
    let lib = Library::default();
    let mut p = project(TemplateTopology::Buck);
    p.refresh_template_schematic(&lib).unwrap();
    let first = p.study.template_schematic().cloned().unwrap();
    // Stored schematic is what the project-level layout gives.
    assert_eq!(first, project_template_schematic(&p, &lib).unwrap());
    // A new operating point changes the values (here the inductor and the sources).
    jouleon_io::set_parameter(
        &mut p,
        jouleon_io::ProjectParameter::SwitchingFrequency,
        100e3,
    )
    .unwrap();
    assert_eq!(p.study.template_schematic(), Some(&first));
    p.refresh_template_schematic(&lib).unwrap();
    assert_ne!(p.study.template_schematic(), Some(&first));
    // A different part is referenced after a refresh.
    let Study::Buck { high_side, .. } = &mut p.study else {
        unreachable!()
    };
    *high_side = "other".into();
    p.parts.push(jouleon_io::PartRef {
        id: "other".into(),
        library_id: "example-si-100v".into(),
        kind: jouleon_io::PartKind::Mosfet,
    });
    p.refresh_template_schematic(&lib).unwrap();
    let hs = p
        .study
        .template_schematic()
        .unwrap()
        .symbols
        .iter()
        .find(|s| s.name == "HS")
        .unwrap();
    assert_eq!(hs.part.as_deref(), Some("other"));
    // The stored schematic survives the file.
    assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
}

#[test]
fn symbols_carry_the_library_values_at_25_degrees() {
    // Independent expected value: the example part's R_DS(on) at 25 °C is the library field.
    let p = project(TemplateTopology::Buck);
    let part = p.part("high_side").unwrap();
    let r25 = jouleon_library::find(&part.library_id)
        .unwrap()
        .electrical
        .r_ds_on_25;
    assert!(r25 > 0.0);
    let s = project_template_schematic(&p, &Library::default()).unwrap();
    let hs = s.symbols.iter().find(|s| s.name == "HS").unwrap();
    match &hs.data {
        jouleon_io::schematic::SymbolData::Mosfet { r_on, .. } => assert_eq!(*r_on, r25),
        d => panic!("{d:?}"),
    }
    // Without the project the symbols are ideal placeholders and still reference the parts.
    let bare = template_schematic(&p.study).unwrap();
    let hs = bare.symbols.iter().find(|s| s.name == "HS").unwrap();
    assert_eq!(hs.part.as_deref(), Some("high_side"));
}

/// Every template is laid out (push-pull, CLLC and bidirectional CLL were the last stubs that
/// gave [`IoError::Unsupported`]).
#[test]
fn every_template_is_laid_out() {
    for t in TemplateTopology::ALL {
        let p = template_default_project(t);
        let s = project_template_schematic(&p, &Library::default());
        assert!(s.is_ok(), "{t}: {s:?}");
    }
}

/// `a` and `b` are the same JSON document, numbers equal to 1e-12 relative.
fn assert_json_close(a: &str, b: &str, what: &str) {
    fn walk(a: &serde_json::Value, b: &serde_json::Value, at: &str, what: &str) {
        use serde_json::Value as V;
        match (a, b) {
            (V::Number(x), V::Number(y)) => {
                let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
                assert!(
                    (x - y).abs() <= 1e-12 * x.abs().max(y.abs()),
                    "{what}: {at}: {x} != {y}"
                );
            }
            (V::Array(x), V::Array(y)) => {
                assert_eq!(x.len(), y.len(), "{what}: {at}");
                for (k, (p, q)) in x.iter().zip(y).enumerate() {
                    walk(p, q, &format!("{at}/{k}"), what);
                }
            }
            (V::Object(x), V::Object(y)) => {
                let kx: Vec<_> = x.keys().collect();
                let ky: Vec<_> = y.keys().collect();
                assert_eq!(kx, ky, "{what}: {at}");
                for (k, p) in x {
                    walk(p, &y[k], &format!("{at}/{k}"), what);
                }
            }
            _ => assert_eq!(a, b, "{what}: {at}"),
        }
    }
    let pa: serde_json::Value = serde_json::from_str(a).unwrap();
    let pb: serde_json::Value = serde_json::from_str(b).unwrap();
    walk(&pa, &pb, "", what);
}

/// The example projects are format-11 files whose stored schematic is the current layout of
/// their study, and `app/assets/examples` holds the same files. Run with
/// `JOULEON_UPDATE_EXAMPLES=1` to rewrite both after a change of a layout.
#[test]
fn example_projects_carry_a_current_schematic() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let update = std::env::var_os("JOULEON_UPDATE_EXAMPLES").is_some();
    let mut n = 0;
    for entry in std::fs::read_dir(root.join("examples/projects")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "jouleon") {
            continue;
        }
        let name = path.file_name().unwrap().to_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut doc = jouleon_io::ProjectDocument::from_json(&text).unwrap();
        doc.refresh_template_schematic().unwrap();
        let fresh = doc.to_json().unwrap();
        let asset = root.join("app/assets/examples").join(&name);
        if update {
            std::fs::write(&path, &fresh).unwrap();
            std::fs::write(&asset, &fresh).unwrap();
        }
        // Numbers are compared to 1e-12 relative: the layout values come from libm functions
        // (sin, cos, exp), whose last bit differs between platforms and toolchains (seen on
        // the CI runner: winding i0 of the B6 example in the last digit). Everything else must
        // match exactly.
        assert_json_close(
            &std::fs::read_to_string(&path).unwrap(),
            &fresh,
            &format!("{name:?}: stale (JOULEON_UPDATE_EXAMPLES=1 rewrites it)"),
        );
        assert_eq!(
            std::fs::read_to_string(&asset).unwrap(),
            std::fs::read_to_string(&path).unwrap(),
            "{name:?}: app asset"
        );
        assert!(fresh.contains("\"format_version\": 13"), "{name:?}");
        assert!(doc.project.study.template_schematic().is_some(), "{name:?}");
        n += 1;
    }
    assert_eq!(n, 14);
}

/// The topology layouts (boost, DAB, full bridge, flyback, push-pull, CLLC, bidirectional
/// CLL) go through the project-level
/// dispatcher too: the stored schematic is the layout of the study, and "edit as my own
/// circuit" gives a valid circuit project over one switching period.
#[test]
fn topology_layouts_are_stored_and_become_circuit_projects() {
    let lib = Library::default();
    for t in [
        TemplateTopology::Boost,
        TemplateTopology::Dab,
        TemplateTopology::FullBridge,
        TemplateTopology::Flyback,
        TemplateTopology::PushPull,
        TemplateTopology::Cllc,
        TemplateTopology::BidirectionalCll,
    ] {
        let mut p = template_default_project(t);
        p.refresh_template_schematic(&lib).unwrap();
        let stored = p.study.template_schematic().cloned().unwrap();
        assert_eq!(stored, template_schematic(&p.study).unwrap(), "{t}");
        assert_eq!(stored, project_template_schematic(&p, &lib).unwrap(), "{t}");
        let f_sw = match &p.study {
            Study::Boost {
                operating_point, ..
            } => operating_point.f_sw,
            Study::Dab {
                operating_point, ..
            } => operating_point.f_sw,
            Study::FullBridge {
                operating_point, ..
            } => operating_point.f_sw,
            Study::Flyback {
                operating_point, ..
            } => operating_point.f_sw,
            Study::PushPull {
                operating_point, ..
            } => operating_point.f_sw,
            Study::Cllc {
                operating_point, ..
            } => operating_point.f_sw,
            Study::BidirectionalCll {
                operating_point, ..
            } => operating_point.f_sw,
            _ => unreachable!(),
        };
        let c = p.to_circuit_project(&lib).unwrap();
        c.validate().unwrap();
        let Study::Circuit {
            schematic,
            analysis,
            ..
        } = &c.study
        else {
            panic!("{t}: not a circuit study")
        };
        assert_eq!(schematic, &stored, "{t}");
        assert_eq!(analysis.mode, CircuitAnalysisMode::PeriodicShooting);
        assert_eq!(analysis.period, Some(1.0 / f_sw), "{t}");
        assert_eq!(analysis.h_max, 1.0 / (100.0 * f_sw), "{t}");
        // Every part the schematic references stays in the project.
        for s in &schematic.symbols {
            if let Some(id) = &s.part {
                assert!(c.part(id).is_some(), "{t}: {id}");
            }
        }
    }
}

/// With a project, the boost rectifier of a diode placement is drawn as a diode.
#[test]
fn project_boost_schematic_draws_a_diode_rectifier() {
    use jouleon_io::schematic::SymbolKind;
    let lib = Library::default();
    let mut p = template_default_project(TemplateTopology::Boost);
    let hs = |p: &Project| {
        project_template_schematic(p, &lib)
            .unwrap()
            .symbols
            .into_iter()
            .find(|s| s.name == "HS")
            .unwrap()
            .kind()
    };
    assert_eq!(hs(&p), SymbolKind::Mosfet);
    let part = p.parts.iter_mut().find(|x| x.id == "high_side").unwrap();
    part.kind = jouleon_io::PartKind::Diode;
    part.library_id = "example-igbt-1200v".into();
    assert_eq!(hs(&p), SymbolKind::Diode);
    p.refresh_template_schematic(&lib).unwrap();
    let stored = p.study.template_schematic().unwrap();
    let s = stored.symbols.iter().find(|s| s.name == "HS").unwrap();
    assert_eq!(s.kind(), SymbolKind::Diode);
}

/// CLLC and bidirectional CLL: both bridges are drawn as MOSFETs with the study's parts, the
/// receiving one as synchronous rectifier. "Edit as my own circuit" with those parts gives the
/// receiving bridge the template's synchronous-rectifier loss model (ideal diode emulation,
/// V_F0 = 0, r_F = R_DS(on)(T_j), no switching or recovery loss), so its conduction losses
/// equal the template's (core) mode-3 run at the same fixed junction temperature, and the
/// driving bridge stays within the 1e-2 of the switching-energy scaling (test above).
#[test]
fn resonant_receiving_bridge_runs_as_synchronous_rectifier() {
    use jouleon_core::topology::PowerDirection;
    let lib = Library::default();
    for t in [TemplateTopology::Cllc, TemplateTopology::BidirectionalCll] {
        let mut p = template_default_project(t);
        p.simulation = Simulation {
            mode: SimulationMode::Shooting,
            ss_tol: Some(1e-12),
            ..Simulation::default()
        };
        let forward = match &p.study {
            Study::Cllc {
                operating_point, ..
            } => operating_point.direction == PowerDirection::Forward,
            Study::BidirectionalCll {
                operating_point, ..
            } => operating_point.direction == PowerDirection::Forward,
            _ => unreachable!(),
        };
        assert!(forward, "{t}: default study is forward");
        let mut c = p.to_circuit_project(&lib).unwrap();
        if let Study::Circuit {
            junction_temperature,
            ..
        } = &mut c.study
        {
            *junction_temperature = Some(25.0);
        }
        let run = simulate_circuit_project(&c, &lib, &mut |_| Control::Continue).unwrap();
        let (template, _, opts) =
            periodic_inputs(&p, &p.simulation, PeriodicMode::Shooting).unwrap();
        let r = simulate_periodic(&template, &JunctionTemperature::Fixed(25.0), &opts).unwrap();
        let total = r.losses.total();
        assert!(total > 0.0, "{t}");
        assert_eq!(run.devices.len(), 8, "{t}: one device per MOSFET symbol");
        for name in ["S_c+", "S_c-", "S_d+", "S_d-"] {
            let a = run.devices.iter().find(|d| d.name == name).unwrap();
            let b = r.losses.devices.iter().find(|d| d.name == name).unwrap();
            assert_eq!(a.switching, 0.0, "{t} {name}");
            assert_eq!(a.reverse_recovery, 0.0, "{t} {name}");
            assert!(b.losses.conduction > 0.0, "{t} {name}");
            let d = rel(a.conduction, b.losses.conduction, 1e-6 * total);
            assert!(
                d < 1e-6,
                "{t} {name}: {} vs {} W (rel {d:e})",
                a.conduction,
                b.losses.conduction
            );
        }
        let d = rel(run.device_loss(), total, 0.0);
        assert!(
            d < 1e-2,
            "{t}: {} vs {total} W (rel {d:e})",
            run.device_loss()
        );
    }
}
