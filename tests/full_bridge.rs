//! Phase-shifted full bridge (V23-CORE-04) through jouleon-io: the three evaluation modes of
//! the template study and its stored schematic run as an own circuit.
//!
//! The drawn schematic ([`template_schematic`]) is the template circuit element by element
//! (unit test in `schematic/templates/full_bridge.rs`); here the project path is checked: the
//! schematic with the study's library parts, run as a transient from the template's periodic
//! steady state, gives the template's mode-3 device losses.

use jouleon_core::circuit::templates::{simulate_periodic, JunctionTemperature};
use jouleon_core::circuit::{Control, PeriodicMode, Progress};
use jouleon_io::schematic::templates::template_schematic;
use jouleon_io::schematic::SymbolData;
use jouleon_io::{
    evaluate, evaluate_mission, periodic_inputs, simulate_circuit_project,
    template_default_project, CircuitAnalysis, CircuitAnalysisMode, PartKind, ProfileInterpolation,
    Project, ProjectDocument, ProjectLoadProfile, ProjectParameter, Simulation, SimulationMode,
    Study, TemplateTopology,
};
use jouleon_library::Library;

/// Fixed junction temperature of the comparison in °C.
const T_J: f64 = 75.0;

/// The registry's default full bridge with diode rectifiers: the four rectifier placements
/// use the diode of `example-igbt-1200v` (a diode symbol takes a diode part only, so the
/// default synchronous-rectifier MOSFETs cannot be drawn as diodes).
fn diode_rectifier_project() -> Project {
    let mut p = template_default_project(TemplateTopology::FullBridge);
    let Study::FullBridge { rectifier, .. } = &p.study else {
        unreachable!()
    };
    let rectifier = rectifier.clone();
    for part in p.parts.iter_mut().filter(|q| rectifier.contains(&q.id)) {
        part.library_id = "example-igbt-1200v".into();
        part.kind = PartKind::Diode;
    }
    p
}

#[test]
fn stored_schematic_gives_the_template_mode3_losses() {
    let project = diode_rectifier_project();
    let sim = Simulation {
        mode: SimulationMode::Shooting,
        ..Simulation::default()
    };
    let (template, _, opts) = periodic_inputs(&project, &sim, PeriodicMode::Shooting).unwrap();
    let r = simulate_periodic(&template, &JunctionTemperature::Fixed(T_J), &opts).unwrap();
    let period = r.solution.period;

    // The schematic with its state elements started at the template's steady state x0
    // (state elements in element order: winding currents of T, C_sn, L_out, C_out).
    let mut schematic = template_schematic(&project.study).unwrap();
    let mut x0 = r.solution.x0.iter().copied();
    for s in &mut schematic.symbols {
        match &mut s.data {
            SymbolData::Transformer { windings, .. } => {
                for w in windings {
                    w.i0 = x0.next().unwrap();
                }
            }
            SymbolData::Inductor { i0, .. } => *i0 = x0.next().unwrap(),
            SymbolData::Capacitor { v0, .. } => *v0 = x0.next().unwrap(),
            _ => {}
        }
    }
    assert!(x0.next().is_none(), "state length");
    // Two periods averaged over the second, as the shooting reports its losses
    // (`PeriodicSolution::waveforms`: the second of two periods from x0).
    let circuit = Project {
        study: Study::Circuit {
            schematic,
            analysis: CircuitAnalysis {
                mode: CircuitAnalysisMode::Transient,
                t_stop: 2.0 * period,
                h_max: opts.h_max,
                period: Some(period),
                dc_start: false,
                controller: None,
                emc: None,
                passives: Vec::new(),
                junction_over_time: None,
                frequency_response: None,
            },
            junction_temperature: Some(T_J),
        },
        ..project.clone()
    };
    let c = simulate_circuit_project(&circuit, &Library::default(), &mut |_: Progress| {
        Control::Continue
    })
    .unwrap();

    assert_eq!(c.devices.len(), r.losses.devices.len());
    let total: f64 = r.losses.total();
    for (d, t) in c.devices.iter().zip(&r.losses.devices) {
        assert_eq!(d.name, t.name);
        // Same circuit and devices: the waveforms agree to the steady-state tolerance of the
        // shooting (ss_tol 1e-7 of the state); the conduction losses agree to about 1e-10 of
        // the total, bound 1e-7.
        assert!(
            (d.conduction - t.losses.conduction).abs() < 1e-7 * total,
            "{}: conduction {} vs {}",
            d.name,
            d.conduction,
            t.losses.conduction
        );
        // Switching energies: the template scales them at the commutation voltage V_in
        // (primary) or V_in/n (rectifier) (`DeviceSpec::v_commutation`), the own circuit at
        // the simulated blocking voltage, which differs by the conduction drop of the
        // commutating devices (`DeviceSpec::v_commutation` docs: about V_drop/V_dc). With
        // the example parts about 1.1e-3 (0.4 V of 400 V), bound 5e-3.
        let sw_c = d.switching + d.reverse_recovery;
        let sw_t = t.losses.switching;
        // The leakage takes the current of an outgoing rectifier diode to zero, so the own circuit sees no
        // recovery; the template adds it at the current of the output inductor
        // (`FullBridgeTemplate`, "Switching losses").
        if d.name.starts_with("D_") {
            assert_eq!(sw_c, 0.0, "{}", d.name);
            assert!(sw_t > 0.0, "{}", d.name);
            continue;
        }
        assert!(
            (sw_c - sw_t).abs() <= 5e-3 * sw_t.abs() + 1e-7 * total,
            "{}: switching {sw_c} vs {sw_t}",
            d.name
        );
    }
}

#[test]
fn default_project_evaluates_in_modes_1_and_3() {
    let p = template_default_project(TemplateTopology::FullBridge);
    let analytic = evaluate(&p).unwrap();
    assert_eq!(analytic.devices.len(), 8);
    assert!(analytic.total_loss > 0.0 && analytic.total_loss.is_finite());
    let shooting = evaluate(&Project {
        simulation: Simulation {
            mode: SimulationMode::Shooting,
            ..Simulation::default()
        },
        ..p.clone()
    })
    .unwrap();
    assert_eq!(shooting.devices.len(), 8);
    // Mode 1 against mode 3 on the default point (the core's verification test
    // `full_bridge_reference.rs` bounds the model difference at 1e-2 with ideal output
    // capacitor and fixed T_j; here coupled T_j and the library parts, about 7e-3): 2e-2.
    let rel = (shooting.total_loss - analytic.total_loss).abs() / analytic.total_loss;
    assert!(
        rel < 2e-2,
        "{} vs {}",
        shooting.total_loss,
        analytic.total_loss
    );
}

#[test]
fn constant_mission_ends_at_the_mode_1_steady_state() {
    // Per-device 2 K/W to ambient with the example parts' Z_th,jc (time constants of a few
    // ms): 1 s at the default 20 A is far beyond the thermal settling time, so the mission
    // ends at the fixed point of the mode-1 evaluation.
    let mut p = template_default_project(TemplateTopology::FullBridge);
    p.load_profile = Some(ProjectLoadProfile {
        channels: vec![ProjectParameter::LoadCurrent],
        circuit_channels: Vec::new(),
        time: vec![0.0, 1.0],
        values: vec![vec![20.0], vec![20.0]],
        interpolation: ProfileInterpolation::Step,
        repeat: 1,
        h_max: Some(1e-3),
        c_sink: None,
        record_every: Some(10),
        rainflow_hysteresis: None,
        lifetime: None,
    });
    let steady = evaluate(&p).unwrap();
    let m = evaluate_mission(&ProjectDocument::from(p)).unwrap();
    assert_eq!(m.devices.len(), 8);
    for (k, d) in steady.devices.iter().enumerate() {
        let got = *m.result.t_j[k].last().unwrap();
        assert!((got - d.t_j).abs() < 1e-2, "device {k}: {got} vs {}", d.t_j);
        assert_eq!(m.result.t_j[k][0], 40.0);
    }
}
