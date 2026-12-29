//! Dual active bridge study (V23-CORE-03): evaluation in every mode, the mission arm and the
//! stored schematic against the core template.

use jouleon_core::circuit::templates::{simulate_periodic, JunctionTemperature};
use jouleon_core::circuit::{Control, PeriodicMode};
use jouleon_core::coupling::FixedPointOptions;
use jouleon_core::losses::MosfetParams;
use jouleon_io::schematic::templates::template_schematic;
use jouleon_io::{
    evaluate, evaluate_mission, periodic_inputs, simulate_circuit_project,
    template_default_project, CircuitAnalysis, CircuitAnalysisMode, HeatsinkMount,
    ProfileInterpolation, Project, ProjectDocument, ProjectLoadProfile, ProjectParameter,
    Simulation, SimulationMode, Study, TemplateTopology, ThermalSetup,
};
use jouleon_library::Library;

fn close(got: f64, want: f64, rel: f64, what: &str) {
    assert!(
        (got - want).abs() <= rel * want.abs(),
        "{what}: got {got}, want {want}"
    );
}

fn default_project() -> Project {
    template_default_project(TemplateTopology::Dab)
}

fn op(p: &Project) -> jouleon_core::topology::DabOperatingPoint {
    match &p.study {
        Study::Dab {
            operating_point, ..
        } => *operating_point,
        _ => panic!("not a DAB study"),
    }
}

/// The library parts of the default project: four `example-sic-1200v`, four
/// `example-gan-650v`.
fn parts() -> Vec<MosfetParams> {
    let sic = jouleon_library::find("example-sic-1200v")
        .unwrap()
        .electrical;
    let gan = jouleon_library::find("example-gan-650v")
        .unwrap()
        .electrical;
    let mut v = vec![sic; 4];
    v.extend(vec![gan; 4]);
    v
}

#[test]
fn analytic_maps_parts_and_thermal_paths() {
    let p = default_project();
    let r = evaluate(&p).unwrap();
    // Per-device paths: R_th,jc of the library parts (0.10 + 0.25 K/W SiC, 0.20 + 0.40 K/W
    // GaN) plus the default 2 K/W case to ambient, T_a = 40 °C.
    let r_th = [2.35, 2.35, 2.35, 2.35, 2.6, 2.6, 2.6, 2.6];
    let want = op(&p)
        .losses_coupled(&parts(), &r_th, 40.0, &FixedPointOptions::default())
        .unwrap();
    assert_eq!(r.devices.len(), 8);
    for (k, d) in r.devices.iter().enumerate() {
        let s = &want.losses.switches[k];
        assert_eq!(d.conduction, s.losses.conduction, "{k}");
        assert_eq!(d.switching, s.losses.switching, "{k}");
        assert_eq!(d.t_j, want.t_j[k], "{k}");
    }
    let ids: Vec<&str> = r.devices.iter().map(|d| d.part.as_str()).collect();
    assert_eq!(ids[0], "primary_a_upper");
    assert_eq!(ids[7], "secondary_b_lower");
    // η = P/(P + P_loss) with P = 200000/27 W of the default point (Kheraluwala).
    let p_out = 200000.0 / 27.0;
    close(
        r.efficiency.unwrap(),
        p_out / (p_out + r.total_loss),
        1e-12,
        "efficiency",
    );
    assert_eq!(r.mode, SimulationMode::Analytic);
}

#[test]
fn analytic_on_a_shared_heat_sink_and_reverse_power() {
    let mut p = default_project();
    let ids: Vec<String> = p.parts.iter().map(|x| x.id.clone()).collect();
    p.thermal = ThermalSetup::SharedHeatsink {
        t_ambient: 40.0,
        r_sink_ambient: 0.1,
        devices: ids
            .iter()
            .map(|id| HeatsinkMount {
                part: id.clone(),
                r_case_sink: 0.5,
                junction_case: None,
            })
            .collect(),
    };
    if let Study::Dab {
        operating_point, ..
    } = &mut p.study
    {
        operating_point.phase_shift = -0.4;
    }
    let r = evaluate(&p).unwrap();
    assert!(r.t_sink.unwrap() > 40.0);
    // Reverse power: η = (|P| − P_loss)/|P|.
    let p_out = op(&p).p_out().unwrap();
    assert!(p_out < 0.0);
    close(
        r.efficiency.unwrap(),
        (-p_out - r.total_loss) / -p_out,
        1e-12,
        "efficiency",
    );
    // A heat sink without all eight switches is not supported.
    if let ThermalSetup::SharedHeatsink { devices, .. } = &mut p.thermal {
        devices.pop();
    }
    assert!(evaluate(&p).is_err());
}

#[test]
fn shooting_mode_agrees_with_analytic_mode() {
    let p = default_project();
    let a = evaluate(&p).unwrap();
    let s = evaluate(&Project {
        simulation: Simulation {
            mode: SimulationMode::Shooting,
            ..Simulation::default()
        },
        ..p
    })
    .unwrap();
    assert_eq!(s.mode, SimulationMode::Shooting);
    assert_eq!(s.devices.len(), 8);
    // Mode 1 neglects the resistive droop of the matched (d = 1) flat-top current, ≈ 3 %
    // with these parts (core test `mode1_matches_mode3_with_example_parts`); 5 % here because
    // the junction temperatures of the two modes follow their own losses.
    for (x, y) in s.devices.iter().zip(&a.devices) {
        assert_eq!(x.part, y.part);
        close(
            x.conduction,
            y.conduction,
            5e-2,
            &format!("{} conduction", x.part),
        );
        close(
            x.switching,
            y.switching,
            5e-2,
            &format!("{} switching", x.part),
        );
    }
    close(s.total_loss, a.total_loss, 5e-2, "total");
}

#[test]
fn stored_schematic_has_the_template_losses() {
    // The hand-placed schematic run as an own circuit with the study's parts gives the
    // mode-3 losses of the template (both at a fixed T_j of 25 °C).
    let p = default_project();
    let (template, _, opts) =
        periodic_inputs(&p, &Simulation::default(), PeriodicMode::Shooting).unwrap();
    let t = simulate_periodic(&template, &JunctionTemperature::Fixed(25.0), &opts).unwrap();

    let schematic = template_schematic(&p.study).unwrap();
    let period = 1.0 / op(&p).f_sw;
    let c = Project {
        study: Study::Circuit {
            schematic,
            analysis: CircuitAnalysis {
                mode: CircuitAnalysisMode::PeriodicShooting,
                t_stop: period,
                h_max: opts.h_max,
                period: Some(period),
                dc_start: false,
                controller: None,
                emc: None,
                passives: Vec::new(),
                junction_over_time: None,
                frequency_response: None,
            },
            junction_temperature: Some(25.0),
        },
        ..p
    };
    let run =
        simulate_circuit_project(&c, &Library::default(), &mut |_| Control::Continue).unwrap();
    assert_eq!(run.devices.len(), 8);
    // The template scales the switching energies at V_1 / V_2, the own-circuit run at the
    // simulated blocking voltage, which differs by the channel drop of the conducting switch
    // (≈ 0.6 V of 800 V and 1.1 V of 400 V): 0.5 % covers it. Conduction losses use the same
    // waveforms.
    for (k, d) in run.devices.iter().enumerate() {
        let want = &t.losses.devices[k];
        assert_eq!(d.name, want.name);
        close(d.conduction, want.losses.conduction, 1e-4, &d.name);
        close(d.switching, want.losses.switching, 5e-3, &d.name);
    }
}

#[test]
fn every_mode_rejects_bad_input() {
    let mut p = default_project();
    if let Study::Dab {
        operating_point, ..
    } = &mut p.study
    {
        operating_point.phase_shift = 2.0;
    }
    assert!(evaluate(&p).is_err());
    // Two positions on one placement.
    let mut p = default_project();
    if let Study::Dab { primary, .. } = &mut p.study {
        primary[1] = primary[0].clone();
    }
    // Rejected by the project validation already (the evaluation checks it again).
    let e = evaluate(&p).unwrap_err().to_string();
    assert!(e.contains("used twice"), "{e}");
}

#[test]
fn constant_mission_ends_at_the_analytic_steady_state() {
    // Constant phase shift π/6 for 1 s: the Z_th,jc time constants of the example parts are
    // ≤ 10 ms and the case nodes are massless, so 1 s is far beyond 10 τ.
    let p = default_project();
    let steady = evaluate(&p).unwrap();
    let mut doc = ProjectDocument::from(p);
    let phi = std::f64::consts::FRAC_PI_6;
    doc.project.load_profile = Some(ProjectLoadProfile {
        channels: vec![ProjectParameter::PhaseShift],
        circuit_channels: Vec::new(),
        time: vec![0.0, 1.0],
        values: vec![vec![phi], vec![phi]],
        interpolation: ProfileInterpolation::Step,
        repeat: 1,
        h_max: Some(1e-3),
        c_sink: None,
        record_every: Some(10),
        rainflow_hysteresis: None,
        lifetime: None,
    });
    let m = evaluate_mission(&doc).unwrap();
    assert_eq!(m.devices.len(), 8);
    assert_eq!(m.devices[4], "secondary_a_upper");
    for (k, d) in steady.devices.iter().enumerate() {
        let got = *m.result.t_j[k].last().unwrap();
        assert!(
            (got - d.t_j).abs() < 1e-3,
            "device {k}: {got} vs {} °C",
            d.t_j
        );
    }
}
