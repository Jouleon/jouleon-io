//! Flyback and push-pull studies (V23-CORE-05): mode-1 evaluation of the default projects,
//! the flyback shooting evaluation, the push-pull circuit limits and the flyback schematic.
//!
//! Expected values: the io mapping must reproduce the core (`FlybackOperatingPoint::losses`,
//! `PushPullOperatingPoint::losses`, `simulate_periodic`) bit for bit at the same junction
//! temperatures, and the stored flyback schematic, drawn by hand, must produce the same circuit
//! as the core's `FlybackTemplate` (same elements, same connectivity, so the same mode-3
//! losses). The physics of the core models is verified independently in
//! `crates/jouleon-core/tests/flyback_push_pull.rs`.

use std::collections::HashMap;

use jouleon_core::circuit::losses::circuit_losses;
use jouleon_core::circuit::templates::{simulate_periodic, PeriodicTemplate};
use jouleon_core::circuit::{periodic_steady_state, NodeId, PeriodicMode};
use jouleon_core::losses::DiodeParams;
use jouleon_core::topology::{FlybackOperatingPoint, PushPullOperatingPoint};
use jouleon_io::schematic::templates::template_schematic;
use jouleon_io::{
    evaluate, evaluate_with, periodic_inputs, template_default_project, IoError, Simulation,
    SimulationMode, Study, TemplateTopology,
};

fn flyback_op(study: &Study) -> FlybackOperatingPoint {
    match study {
        Study::Flyback {
            operating_point, ..
        } => *operating_point,
        _ => panic!("not a flyback study"),
    }
}

#[test]
fn flyback_default_project_mode1_matches_the_core_and_includes_the_clamp() {
    let p = template_default_project(TemplateTopology::Flyback);
    let r = evaluate(&p).unwrap();
    assert_eq!(r.devices.len(), 2);
    let op = flyback_op(&p.study);
    // The default rectifier is a MOSFET: synchronous rectifier.
    let m = jouleon_library::find("example-si-100v").unwrap().electrical;
    let sr = DiodeParams::synchronous_rectifier(&m);
    let l = op
        .losses(&m, &sr, (r.devices[0].t_j, r.devices[1].t_j))
        .unwrap();
    assert_eq!(r.clamp_loss, Some(l.p_clamp));
    assert!(l.p_clamp > 0.0);
    assert_eq!(r.devices[0].conduction, l.switch.conduction);
    assert_eq!(r.devices[0].switching, l.switch.switching);
    assert_eq!(r.devices[1].conduction, l.rectifier.conduction);
    assert_eq!(r.devices[1].reverse_recovery, l.rectifier.switching);
    assert_eq!(r.total_loss, l.total());
    let p_out = op.v_out * op.i_out;
    let eta = r.efficiency.unwrap();
    assert!((eta - p_out / (p_out + l.total())).abs() < 1e-12, "{eta}");
    // Junction temperatures above ambient.
    assert!(r.devices.iter().all(|d| d.t_j > 25.0));
}

#[test]
fn push_pull_default_project_mode1_matches_the_core() {
    let p = template_default_project(TemplateTopology::PushPull);
    let r = evaluate(&p).unwrap();
    assert_eq!(r.devices.len(), 4);
    let Study::PushPull {
        operating_point: op,
        ..
    } = &p.study
    else {
        panic!("not a push-pull study")
    };
    let op: PushPullOperatingPoint = *op;
    let m = jouleon_library::find("example-si-100v").unwrap().electrical;
    let sr = DiodeParams::synchronous_rectifier(&m);
    let t: Vec<f64> = r.devices.iter().map(|d| d.t_j).collect();
    let l = op
        .losses([&m, &m], [&sr, &sr], [t[0], t[1], t[2], t[3]])
        .unwrap();
    assert_eq!(r.total_loss, l.total());
    assert_eq!(r.clamp_loss, None);
    assert_eq!(r.devices[0].switching, l.switches[0].switching);
    assert_eq!(r.devices[3].conduction, l.rectifiers[1].conduction);
    // Symmetric converter with equal parts and paths: equal temperatures per pair.
    assert!(
        (t[0] - t[1]).abs() < 1e-9 && (t[2] - t[3]).abs() < 1e-9,
        "{t:?}"
    );
}

#[test]
fn push_pull_has_no_circuit_modes_yet() {
    let p = template_default_project(TemplateTopology::PushPull);
    for mode in [SimulationMode::Switching, SimulationMode::Shooting] {
        let sim = Simulation {
            mode,
            ..Default::default()
        };
        let e = evaluate_with(&p, &sim).unwrap_err();
        assert!(matches!(e, IoError::Unsupported(_)), "{mode:?}: {e}");
    }
    let e = template_schematic(&p.study).unwrap_err();
    assert!(matches!(e, IoError::Unsupported(_)), "{e}");
}

fn shooting() -> Simulation {
    Simulation {
        mode: SimulationMode::Shooting,
        c_out: Some(100e-6),
        ..Default::default()
    }
}

#[test]
fn flyback_shooting_is_the_core_simulation_plus_the_clamp() {
    let p = template_default_project(TemplateTopology::Flyback);
    let sim = shooting();
    let r = evaluate_with(&p, &sim).unwrap();
    let (template, t_j, opts) = periodic_inputs(&p, &sim, PeriodicMode::Shooting).unwrap();
    assert!(matches!(template, PeriodicTemplate::Flyback(_)));
    let core = simulate_periodic(&template, &t_j, &opts).unwrap();
    let clamp = core.power("V_cl").unwrap();
    assert_eq!(r.clamp_loss, Some(clamp));
    let semis = core.losses.total();
    assert!(
        (r.total_loss - (semis + clamp)).abs() <= 1e-12 * r.total_loss,
        "{} vs {}",
        r.total_loss,
        semis + clamp
    );
    // Close to mode 1 (the core test bounds the deviation at 2 %; looser here because the
    // junction temperatures of the two modes differ slightly).
    let a = evaluate(&p).unwrap();
    assert!(
        (r.total_loss - a.total_loss).abs() <= 0.05 * a.total_loss,
        "shooting {} vs analytic {}",
        r.total_loss,
        a.total_loss
    );
}

#[test]
fn flyback_schematic_builds_the_template_circuit() {
    let p = template_default_project(TemplateTopology::Flyback);
    let sim = shooting();
    let (template, _, opts) = periodic_inputs(&p, &sim, PeriodicMode::Shooting).unwrap();
    let t_j = [60.0, 50.0];
    let tc = template.build(&t_j).unwrap();
    let schematic = template_schematic(&p.study).unwrap();
    let mut net = schematic.to_circuit().unwrap().circuit;
    // Same elements in the same order (the state vector x0 of the template applies).
    let names = |c: &jouleon_core::circuit::Circuit| -> Vec<String> {
        c.elements.iter().map(|e| e.name.clone()).collect()
    };
    assert_eq!(names(&net), names(&tc.circuit));
    // Same connectivity: one consistent bijection template node → schematic node, ground to
    // ground.
    let mut map: HashMap<NodeId, NodeId> = HashMap::new();
    map.insert(NodeId::GROUND, NodeId::GROUND);
    for (t, s) in tc.circuit.elements.iter().zip(&net.elements) {
        for (a, b) in [(t.a, s.a), (t.b, s.b)] {
            let prev = map.insert(a, b);
            assert!(prev.is_none() || prev == Some(b), "element {}", t.name);
        }
    }
    let mut images: Vec<NodeId> = map.values().copied().collect();
    images.sort_by_key(|n| format!("{n:?}"));
    images.dedup();
    assert_eq!(
        images.len(),
        map.len(),
        "two template nodes share a schematic node"
    );
    // Element values: the schematic draws the passive values of the operating point; the
    // switch models and the output capacitor (drawn value) come from the study's parts and
    // the simulation settings, so take them from the template.
    for (t, s) in tc.circuit.elements.iter().zip(net.elements.iter_mut()) {
        if t.kind != s.kind {
            assert!(
                ["S", "D", "C"].contains(&t.name.as_str()),
                "{}: {:?} vs {:?}",
                t.name,
                t.kind,
                s.kind
            );
            s.kind = t.kind.clone();
        }
    }
    // Equal mode-3 losses.
    let window = |c: &jouleon_core::circuit::Circuit| {
        let sol = periodic_steady_state(c, tc.period, Some(&tc.x0), &opts).unwrap();
        circuit_losses(c, &sol.waveforms, (0.0, tc.period), &tc.devices, &t_j)
            .unwrap()
            .devices
            .iter()
            .map(|d| d.losses.total())
            .collect::<Vec<f64>>()
    };
    let a = window(&tc.circuit);
    let b = window(&net);
    for (x, y) in a.iter().zip(&b) {
        assert!((x - y).abs() <= 1e-9 * x.abs().max(1e-12), "{a:?} vs {b:?}");
    }
}
