//! Flyback and push-pull studies (V23-CORE-05, V23-CORE-07): mode-1 evaluation of the default
//! projects, the shooting evaluations and the hand-placed schematics.
//!
//! Expected values: the io mapping must reproduce the core (`FlybackOperatingPoint::losses`,
//! `PushPullOperatingPoint::losses`, `simulate_periodic`) bit for bit at the same junction
//! temperatures, and the stored schematics, drawn by hand, must produce the same circuits as
//! the core's `FlybackTemplate` and `PushPullTemplate` (same elements, same connectivity, so the same mode-3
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
    evaluate, evaluate_with, periodic_inputs, template_default_project, Simulation, SimulationMode,
    Study, TemplateTopology,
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
    // No leakage given: the one of the circuit template.
    assert_eq!(op.l_lk, None);
    let op: PushPullOperatingPoint = op.converter;
    let l_lk = op.assumed_leakage().unwrap();
    let m = jouleon_library::find("example-si-100v").unwrap().electrical;
    let sr = DiodeParams::synchronous_rectifier(&m);
    let t: Vec<f64> = r.devices.iter().map(|d| d.t_j).collect();
    let l = op
        .losses_with_leakage([&m, &m], [&sr, &sr], [t[0], t[1], t[2], t[3]], l_lk)
        .unwrap();
    // Drain clamps at 3·V_in: f·0.75·16.875 nH·(7.3333 A)²·72/48 = 0.102094 W; no clamp loss in the core's
    // semiconductor total.
    let clamp = r.clamp_loss.unwrap();
    assert!((clamp - 0.102_093_75).abs() < 1e-9, "{clamp}");
    assert_eq!(r.total_loss, l.total() + clamp);
    assert_eq!(r.devices[0].switching, l.switches[0].switching);
    assert_eq!(r.devices[3].conduction, l.rectifiers[1].conduction);
    // Symmetric converter with equal parts and paths: equal temperatures per pair.
    assert!(
        (t[0] - t[1]).abs() < 1e-9 && (t[2] - t[3]).abs() < 1e-9,
        "{t:?}"
    );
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

/// The stored schematic of the default project of `topology` builds the circuit of the core
/// template at junction temperatures `t_j` (°C): same elements in the same order, same
/// connectivity, same element values except the parts and the drawn output capacitor
/// (`replaced`), so the same mode-3 losses.
fn assert_schematic_builds_the_template(
    topology: TemplateTopology,
    t_j: &[f64],
    replaced: &[&str],
) {
    let p = template_default_project(topology);
    let sim = shooting();
    let (template, _, opts) = periodic_inputs(&p, &sim, PeriodicMode::Shooting).unwrap();
    let tc = template.build(t_j).unwrap();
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
                replaced.contains(&t.name.as_str()),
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
        circuit_losses(c, &sol.waveforms, (0.0, tc.period), &tc.devices, t_j)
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

#[test]
fn flyback_schematic_builds_the_template_circuit() {
    assert_schematic_builds_the_template(
        TemplateTopology::Flyback,
        &[60.0, 50.0],
        &["S", "D", "C"],
    );
}

/// The push-pull default project in mode 3 (V23-CORE-07): the io result is the core
/// simulation of the template plus the clamp loss (power into V_cl); conduction as in mode 1
/// (the core test `both_modes_agree_over_the_leakage` bounds the differences).
#[test]
fn push_pull_shooting_is_the_core_simulation_plus_the_clamp() {
    let p = template_default_project(TemplateTopology::PushPull);
    let sim = shooting();
    let r = evaluate_with(&p, &sim).unwrap();
    assert_eq!(r.devices.len(), 4);
    let (template, t_j, opts) = periodic_inputs(&p, &sim, PeriodicMode::Shooting).unwrap();
    assert!(matches!(template, PeriodicTemplate::PushPull(_)));
    // The push-pull tolerances of evaluate.rs (ideal rectifier noise, snubber ring).
    assert_eq!((opts.ss_tol, opts.loss_tol), (1e-7, 1e-4));
    let core = simulate_periodic(&template, &t_j, &opts).unwrap();
    let clamp = core.power("V_cl").unwrap();
    assert!(clamp > 0.0);
    assert_eq!(r.clamp_loss, Some(clamp));
    let semis = core.losses.total();
    assert!(
        (r.total_loss - (semis + clamp)).abs() <= 1e-12 * r.total_loss,
        "{} vs {}",
        r.total_loss,
        semis + clamp
    );
    for (d, c) in r.devices.iter().zip(&core.losses.devices) {
        assert_eq!(d.conduction, c.losses.conduction);
    }
    // Against mode 1 per device: conduction within 3 % (magnetizing current, commutation
    // intervals and slightly different junction temperatures), switching within 2 % (the
    // same turn-on energy through the leakage since format 22; the magnetizing current).
    let a = evaluate(&p).unwrap();
    for (m3, m1) in r.devices.iter().zip(&a.devices) {
        assert!(
            (m3.conduction - m1.conduction).abs() <= 0.03 * m1.conduction,
            "{m3:?} vs {m1:?}"
        );
        assert!(
            (m3.switching - m1.switching).abs() <= 0.02 * m1.switching,
            "{m3:?} vs {m1:?}"
        );
    }
}

#[test]
fn push_pull_schematic_builds_the_template_circuit() {
    assert_schematic_builds_the_template(
        TemplateTopology::PushPull,
        &[60.0, 60.0, 50.0, 50.0],
        &["S_a", "S_b", "D_a", "D_b", "C_out"],
    );
}

/// The flyback and push-pull layouts are drawn with wires (not only net labels): the
/// schematic is valid without warnings, every element pin sits on a wire or a ground symbol
/// (no part is connected by a net label alone), the element symbols do not overlap, and the nets keep the
/// node names of the template circuit. The connectivity and the mode-3 losses against the
/// core template are checked by the `*_schematic_builds_the_template_circuit` tests above.
#[test]
fn flyback_and_push_pull_schematics_are_wired() {
    use jouleon_io::schematic::{GridPoint, Severity, SymbolKind, Wire};
    let on_wire = |w: &Wire, p: GridPoint| {
        w.points.windows(2).any(|s| {
            let (a, b) = (s[0], s[1]);
            (a.x == b.x && p.x == a.x && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y))
                || (a.y == b.y && p.y == a.y && p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x))
        })
    };
    for (topology, nodes) in [
        (
            TemplateTopology::Flyback,
            &["in", "d", "cl", "s", "out"][..],
        ),
        (
            TemplateTopology::PushPull,
            &["in", "da", "db", "sb", "m", "sa", "cl", "p", "x", "out"][..],
        ),
    ] {
        let p = template_default_project(topology);
        let s = template_schematic(&p.study).unwrap();
        assert!(!s.wires.is_empty(), "{topology}: no wires");
        let diags = s.validate();
        assert!(diags.is_empty(), "{topology}: {diags:?}");
        assert!(diags.iter().all(|d| d.severity != Severity::Error));
        let nl = s.to_circuit().unwrap();
        assert!(nl.warnings.is_empty(), "{topology}: {:?}", nl.warnings);
        for node in nodes {
            assert!(nl.circuit.node(node).is_some(), "{topology}: node {node}");
        }
        let elements: Vec<_> = s.symbols.iter().filter(|y| y.kind().is_element()).collect();
        let grounds: Vec<GridPoint> = s
            .symbols
            .iter()
            .filter(|y| y.kind() == SymbolKind::Ground)
            .map(|y| y.position)
            .collect();
        for e in &elements {
            for pin in e.pins() {
                assert!(
                    s.wires.iter().any(|w| on_wire(w, pin)) || grounds.contains(&pin),
                    "{topology}: pin {pin} of {} is not on a wire or ground",
                    e.name
                );
            }
        }
        // Bounding boxes of the element bodies: the pins plus one grid unit on each side.
        let boxes: Vec<_> = elements
            .iter()
            .map(|e| {
                let pins = e.pins();
                let x0 = pins.iter().map(|p| p.x).min().unwrap() - 1;
                let x1 = pins.iter().map(|p| p.x).max().unwrap() + 1;
                let y0 = pins.iter().map(|p| p.y).min().unwrap() - 1;
                let y1 = pins.iter().map(|p| p.y).max().unwrap() + 1;
                (e.name.as_str(), x0, x1, y0, y1)
            })
            .collect();
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let overlap = a.1 < b.2 && b.1 < a.2 && a.3 < b.4 && b.3 < a.4;
                assert!(!overlap, "{topology}: {} overlaps {}", a.0, b.0);
            }
        }
    }
}
