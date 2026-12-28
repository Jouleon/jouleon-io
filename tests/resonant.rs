//! Resonant converter studies (V23-CORE-06: CLLC and bidirectional CLL): evaluation in every
//! mode, the power direction in the project file, the mission arm and the stored schematic
//! against the core template.

use jouleon_core::circuit::templates::{simulate_periodic, JunctionTemperature, RESONANT_SS_TOL};
use jouleon_core::circuit::{periodic_steady_state, PeriodicMode};
use jouleon_core::coupling::FixedPointOptions;
use jouleon_core::losses::MosfetParams;
use jouleon_core::topology::PowerDirection;
use jouleon_io::schematic::templates::template_schematic;
use jouleon_io::{
    evaluate, evaluate_mission, periodic_inputs, template_default_project, ProfileInterpolation,
    Project, ProjectDocument, ProjectLoadProfile, ProjectParameter, Simulation, SimulationMode,
    Study, TemplateTopology,
};

fn close(got: f64, want: f64, rel: f64, what: &str) {
    assert!(
        (got - want).abs() <= rel * want.abs(),
        "{what}: got {got}, want {want}"
    );
}

const BOTH: [TemplateTopology; 2] = [TemplateTopology::Cllc, TemplateTopology::BidirectionalCll];

fn set_direction(p: &mut Project, dir: PowerDirection, v_out: f64) {
    match &mut p.study {
        Study::Cllc {
            operating_point, ..
        } => {
            operating_point.direction = dir;
            operating_point.v_out = v_out;
        }
        Study::BidirectionalCll {
            operating_point, ..
        } => {
            operating_point.direction = dir;
            operating_point.v_out = v_out;
        }
        _ => panic!("not a resonant study"),
    }
}

/// The library parts of the default projects (four primary, four secondary) and the
/// per-device R_th,ja: library R_th,jc (0.20 + 0.40 K/W GaN, 0.15 + 0.35 K/W Si) plus the
/// default 2 K/W case to ambient.
fn parts(t: TemplateTopology) -> (Vec<MosfetParams>, Vec<f64>) {
    let gan = jouleon_library::find("example-gan-650v")
        .unwrap()
        .electrical;
    let si = jouleon_library::find("example-si-100v").unwrap().electrical;
    let secondary = match t {
        TemplateTopology::Cllc => (gan.clone(), 2.6),
        _ => (si, 2.5),
    };
    let mut p = vec![gan; 4];
    p.extend(vec![secondary.0; 4]);
    let mut r = vec![2.6; 4];
    r.extend(vec![secondary.1; 4]);
    (p, r)
}

/// Mode 1 maps the eight placements and per-device paths onto the core's coupled FHA losses;
/// η = |P|/(|P| + P_loss) with the FHA power (received by the other source).
#[test]
fn analytic_maps_parts_and_thermal_paths() {
    for t in BOTH {
        let p = template_default_project(t);
        let r = evaluate(&p).unwrap();
        let (sw, r_th) = parts(t);
        let opts = FixedPointOptions::default();
        let (want, p_out) = match &p.study {
            Study::Cllc {
                operating_point: o, ..
            } => (
                o.losses_coupled(&sw, &r_th, 40.0, &opts).unwrap(),
                o.p_out().unwrap(),
            ),
            Study::BidirectionalCll {
                operating_point: o, ..
            } => (
                o.losses_coupled(&sw, &r_th, 40.0, &opts).unwrap(),
                o.p_out().unwrap(),
            ),
            _ => unreachable!(),
        };
        assert_eq!(r.devices.len(), 8, "{t}");
        for (k, d) in r.devices.iter().enumerate() {
            let s = &want.losses.switches[k];
            assert_eq!(d.conduction, s.losses.conduction, "{t} {k}");
            assert_eq!(d.switching, s.losses.switching, "{t} {k}");
            assert_eq!(d.t_j, want.t_j[k], "{t} {k}");
        }
        assert_eq!(r.devices[0].part, "primary_a_upper");
        assert_eq!(r.devices[7].part, "secondary_b_lower");
        assert!(p_out > 0.0);
        close(
            r.efficiency.unwrap(),
            p_out / (p_out + r.total_loss),
            1e-12,
            &format!("{t} efficiency"),
        );
        assert_eq!(r.mode, SimulationMode::Analytic);
    }
}

/// The default bidirectional CLL is the paper's nominal point: about 1.65 kW (FHA) at 36 V.
#[test]
fn default_cll_is_the_nominal_point() {
    let p = template_default_project(TemplateTopology::BidirectionalCll);
    let Study::BidirectionalCll {
        operating_point: o, ..
    } = &p.study
    else {
        unreachable!()
    };
    let p_out = o.p_out().unwrap();
    assert!((1.6e3..1.75e3).contains(&p_out), "{p_out}");
}

/// The power direction is an optional operating-point field: omitted when forward, `reverse`
/// otherwise; a reverse study evaluates with the secondary bridge driving.
#[test]
fn reverse_direction_round_trips_and_evaluates() {
    for (t, v_out) in [
        (TemplateTopology::Cllc, 410.0),
        (TemplateTopology::BidirectionalCll, 40.0),
    ] {
        let p = template_default_project(t);
        let json = serde_json::to_value(&p).unwrap();
        assert!(json["study"]["operating_point"].get("direction").is_none());
        let mut p = p;
        set_direction(&mut p, PowerDirection::Reverse, v_out);
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json["study"]["operating_point"]["direction"], "reverse");
        let back: Project = serde_json::from_value(json).unwrap();
        assert_eq!(back, p);
        let r = evaluate(&p).unwrap();
        // The driving (secondary) bridge has the turn-off loss, the rectifying one none.
        assert!(r.devices[4].switching > 0.0, "{t}");
        assert_eq!(r.devices[0].switching, 0.0, "{t}");
        assert!(r.efficiency.unwrap() > 0.9 && r.efficiency.unwrap() < 1.0);
    }
}

/// Mode 3 runs the core template with the resonant steady-state tolerance; the receiving
/// bridge has no switching loss.
#[test]
fn shooting_mode_runs_the_template() {
    for t in BOTH {
        let p = template_default_project(t);
        let (_, _, opts) =
            periodic_inputs(&p, &Simulation::default(), PeriodicMode::Shooting).unwrap();
        assert_eq!(opts.ss_tol, RESONANT_SS_TOL);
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
        for (k, d) in s.devices.iter().enumerate() {
            assert!(d.conduction > 0.0, "{t} {k}");
            if k >= 4 {
                assert_eq!(d.switching, 0.0, "{t} {k}");
            }
        }
        assert!(s.total_loss > 0.0 && s.efficiency.unwrap() < 1.0);
    }
    // Mode 3 needs no FHA operating point: the CLLC at 400 V → 380 V, 175 kHz has none (the
    // required gain 0.95 is above the no-load gain there, mode 1 fails), the circuit runs
    // (light load).
    let mut p = template_default_project(TemplateTopology::Cllc);
    if let Study::Cllc {
        operating_point, ..
    } = &mut p.study
    {
        operating_point.f_sw = 175e3;
    }
    assert!(evaluate(&p).is_err());
    let s = evaluate(&Project {
        simulation: Simulation {
            mode: SimulationMode::Shooting,
            ..Simulation::default()
        },
        ..p
    })
    .unwrap();
    assert!(s.efficiency.unwrap() >= 0.0 && s.efficiency.unwrap() < 1.0);
}

/// The stored schematic is the template circuit: run through the core's periodic steady
/// state it gives the template's mode-3 element powers (both with ideal devices; the layout
/// test in `schematic::templates::cllc` asserts the circuits are equal).
#[test]
fn stored_schematic_has_the_template_steady_state() {
    use jouleon_core::circuit::templates::{CllcTemplate, PeriodicTemplate, TemplateDevice};
    let p = template_default_project(TemplateTopology::Cllc);
    let Study::Cllc {
        operating_point: o, ..
    } = &p.study
    else {
        unreachable!()
    };
    let (_, _, opts) = periodic_inputs(&p, &Simulation::default(), PeriodicMode::Shooting).unwrap();
    let ideal = vec![TemplateDevice::Resistive { r_on: 0.0 }; 8];
    let t = PeriodicTemplate::Cllc(CllcTemplate::from_operating_point(o, ideal).unwrap());
    let want = simulate_periodic(&t, &JunctionTemperature::Fixed(25.0), &opts).unwrap();

    let c = template_schematic(&p.study)
        .unwrap()
        .to_circuit()
        .unwrap()
        .circuit;
    let got = periodic_steady_state(&c, 1.0 / o.f_sw, None, &opts).unwrap();
    let w = &got.waveforms;
    for name in ["V_1", "V_2", "R_sn"] {
        let k = c.elements.iter().position(|e| e.name == name).unwrap();
        let v = w.element_voltage(&c, k);
        let p_got = w.integrate(&v, Some(&w.element_currents[k]), 0.0, got.period) / got.period;
        let p_want = want
            .element_power
            .iter()
            .find(|e| e.name == name)
            .unwrap()
            .p;
        close(p_got, p_want, 1e-9, name);
    }
}

/// A constant mission ends at the mode-1 steady state (Z_th,jc time constants ≤ 5 ms,
/// massless case nodes: 1 s is far beyond 10 τ).
#[test]
fn constant_mission_ends_at_the_analytic_steady_state() {
    for t in BOTH {
        let p = template_default_project(t);
        let f = match &p.study {
            Study::Cllc {
                operating_point, ..
            } => operating_point.f_sw,
            Study::BidirectionalCll {
                operating_point, ..
            } => operating_point.f_sw,
            _ => unreachable!(),
        };
        let steady = evaluate(&p).unwrap();
        let mut doc = ProjectDocument::from(p);
        doc.project.load_profile = Some(ProjectLoadProfile {
            channels: vec![ProjectParameter::SwitchingFrequency],
            circuit_channels: Vec::new(),
            time: vec![0.0, 1.0],
            values: vec![vec![f], vec![f]],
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
                "{t} device {k}: {got} vs {} °C",
                d.t_j
            );
        }
    }
}

#[test]
fn bad_input_is_rejected() {
    for t in BOTH {
        // Two positions on one placement.
        let mut p = template_default_project(t);
        match &mut p.study {
            Study::Cllc { primary, .. } | Study::BidirectionalCll { primary, .. } => {
                primary[1] = primary[0].clone();
            }
            _ => unreachable!(),
        }
        let e = evaluate(&p).unwrap_err().to_string();
        assert!(e.contains("used twice"), "{e}");
        // No FHA operating point: M_rev = V_1/(n·V_2) ≥ 1 in reverse (mode 1 only).
        let mut p = template_default_project(t);
        let v = if t == TemplateTopology::Cllc {
            380.0
        } else {
            30.0
        };
        set_direction(&mut p, PowerDirection::Reverse, v);
        assert!(evaluate(&p).is_err(), "{t}");
    }
}
