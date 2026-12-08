//! Format version 10: library parts on schematic symbols, fixed junction temperature and
//! parameter sweep of the own-circuit study (`simulate_circuit_project`,
//! `sweep_circuit_project`).
//!
//! Independent expected values (written out by hand from the library records, not from the
//! code under test):
//!
//! - `example-si-100v`: R_DS(on) = 4 mΩ·(1 + 0.007·(T_j − 25 °C)), E_on = 60 µJ,
//!   E_off = 40 µJ at 50 A / 50 V (linear scaling), R_th,jc = 0.15 + 0.35 = 0.5 K/W.
//! - `example-igbt-1200v`: V_CE0 = 0.8 V, r_CE = 8 mΩ, E_on = 6 mJ, E_off = 8 mJ at
//!   150 A / 600 V (linear, no T dependence), R_th,jc = 0.12 K/W; diode R_th,jc = 0.2 K/W.
//!
//! Circuit A (MOSFET low-side switch): V = 10 V, R_L = 0.5 Ω, gate 10 kHz, D = 0.5. On-state
//! current I(T) = V/(R_L + R(T)); conduction P_c = D·R(T)·I², switching
//! P_sw = f·(E_on + E_off)·(I/50 A)·(V/50 V) (hard switched at the full supply voltage).
//! Coupled: T_j = T_a + (R_th,jc + R_case,a)·P(T_j), solved here by bisection.
//!
//! Circuit B (IGBT with antiparallel diode, diode never conducts): V = 100 V, R = 10 Ω,
//! gate 1 kHz, D = 0.5. I = (V − V_CE0)/(R + r_CE); P_c = D·(V_CE0·I + r_CE·I²),
//! P_sw = f·(E_on + E_off)·(I/150 A)·(V/600 V). Common case node: T_case = T_a + R_ca·P,
//! T_j,IGBT = T_case + 0.12 K/W·P, T_j,diode = T_case (no loss of its own).

use jouleon_core::circuit::{Circuit, Control, NodeId, Progress, Pwm, Waveform};
use jouleon_io::schematic::{Schematic, SymbolData};
use jouleon_io::{
    simulate_circuit_project, sweep_circuit_project, CircuitAnalysis, CircuitAnalysisMode,
    CircuitRunError, CircuitSweep, DeviceToAmbient, HeatsinkMount, IoError, PartKind, PartRef,
    Project, ProjectDocument, Simulation, Study, ThermalSetup, UnitSystem, FORMAT_VERSION,
};
use jouleon_library::Library;

fn no_observer() -> impl FnMut(Progress) -> Control {
    |_| Control::Continue
}

/// Transient to `t_stop` (s), averaged over the last switching period `period` (s), so that
/// the window holds one turn-on and one turn-off (the switch starts on at t = 0 without a
/// turn-on event).
fn analysis(t_stop: f64, h_max: f64, period: f64) -> CircuitAnalysis {
    CircuitAnalysis {
        mode: CircuitAnalysisMode::Transient,
        t_stop,
        h_max,
        period: Some(period),
        dc_start: false,
    }
}

fn project(
    schematic: Schematic,
    a: CircuitAnalysis,
    parts: Vec<PartRef>,
    th: ThermalSetup,
) -> Project {
    Project {
        name: "v10".into(),
        units: UnitSystem::Si,
        parts,
        thermal: th,
        study: Study::Circuit {
            schematic,
            analysis: a,
            junction_temperature: None,
            sweep: None,
        },
        simulation: Simulation::default(),
        load_profile: None,
        optimizer: None,
        transformer: None,
    }
}

const D: f64 = 0.5;

/// Circuit A: V1 — RL — M1 (drain) to ground, MOSFET M1 with library part "m1".
fn circuit_a() -> Schematic {
    let mut c = Circuit::new();
    let a = c.add_node("in");
    let b = c.add_node("d");
    c.voltage_source("V1", a, NodeId::GROUND, Waveform::Dc { value: 10.0 });
    c.resistor("RL", a, b, 0.5);
    // Placeholder on-state values: the library part replaces them.
    c.switch("M1", b, NodeId::GROUND, 1.0, 1e9, Pwm::new(10e3, D));
    let mut s = Schematic::from_circuit(&c, "A").unwrap();
    let m = s.symbols.iter_mut().find(|s| s.name == "M1").unwrap();
    // The placer makes a switch symbol; turn it into a MOSFET without body diode.
    let SymbolData::Switch { r_on, r_off, gate } = m.data.clone() else {
        panic!("switch expected")
    };
    m.data = SymbolData::Mosfet {
        r_on,
        r_off,
        gate,
        body_diode: None,
        synchronous_rectifier: false,
    };
    m.part = Some("m1".into());
    s
}

fn per_device(t_a: f64, part: &str, r_ca: f64) -> ThermalSetup {
    ThermalSetup::PerDevice {
        t_ambient: t_a,
        devices: vec![DeviceToAmbient {
            part: part.into(),
            r_case_ambient: r_ca,
            junction_case: None,
        }],
    }
}

fn mosfet_part() -> Vec<PartRef> {
    vec![PartRef {
        id: "m1".into(),
        library_id: "example-si-100v".into(),
        kind: PartKind::Mosfet,
    }]
}

/// Loss of circuit A at T_j (closed form, see the module docs).
fn p_a(t: f64) -> (f64, f64) {
    let (v, r_l, f) = (10.0, 0.5, 10e3);
    let r = 4e-3 * (1.0 + 0.007 * (t - 25.0));
    let i = v / (r_l + r);
    (D * r * i * i, f * (60e-6 + 40e-6) * (i / 50.0) * (v / 50.0))
}

#[test]
fn library_mosfet_with_coupling_matches_the_scalar_fixed_point() {
    assert_eq!(FORMAT_VERSION, 12);
    let (t_a, r_ca) = (40.0, 2.0);
    let p = project(
        circuit_a(),
        analysis(1e-3, 1e-6, 1e-4),
        mosfet_part(),
        per_device(t_a, "m1", r_ca),
    );
    p.validate().unwrap();
    let r = simulate_circuit_project(&p, &Library::default(), &mut no_observer()).unwrap();
    let r_th = 0.5 + r_ca;
    let (mut lo, mut hi) = (t_a, 300.0);
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        let (c, s) = p_a(mid);
        if t_a + r_th * (c + s) > mid {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let t_ref = 0.5 * (lo + hi);
    let (pc, ps) = p_a(t_ref);
    assert_eq!(r.devices.len(), 1);
    let d = &r.devices[0];
    assert_eq!((d.name.as_str(), d.part.as_str()), ("M1", "m1"));
    assert_eq!(d.library_id, "example-si-100v");
    // Fixed-point tolerance 1 mK; the loss changes by about 0.4 %/K at most here.
    assert!((d.t_j - t_ref).abs() < 2e-3, "T_j {} vs {t_ref}", d.t_j);
    assert!(
        (d.conduction - pc).abs() < 1e-4 * pc,
        "P_c {} vs {pc}",
        d.conduction
    );
    assert!(
        (d.switching - ps).abs() < 1e-3 * ps,
        "P_sw {} vs {ps}",
        d.switching
    );
    assert_eq!(d.reverse_recovery, 0.0);
    assert_eq!(r.t_ambient, Some(t_a));
    assert!(r.thermal_iterations > 1);
    // The element power of the switch in the simulation is the conduction loss (the circuit
    // carries R_DS(on)(T_j)).
    let pm = r
        .run
        .element_power
        .iter()
        .find(|e| e.element == "M1")
        .unwrap()
        .p;
    assert!((pm - pc).abs() < 1e-3 * pc, "{pm} vs {pc}");
}

#[test]
fn fixed_junction_temperature_skips_the_thermal_setup() {
    let mut p = project(
        circuit_a(),
        analysis(1e-3, 1e-6, 1e-4),
        mosfet_part(),
        // No thermal entry for m1: not needed at a fixed T_j.
        ThermalSetup::PerDevice {
            t_ambient: 25.0,
            devices: Vec::new(),
        },
    );
    if let Study::Circuit {
        junction_temperature,
        ..
    } = &mut p.study
    {
        *junction_temperature = Some(100.0);
    }
    let r = simulate_circuit_project(&p, &Library::default(), &mut no_observer()).unwrap();
    let (pc, _) = p_a(100.0);
    assert_eq!(r.devices[0].t_j, 100.0);
    assert!((r.devices[0].conduction - pc).abs() < 1e-4 * pc);
    assert_eq!(r.t_ambient, None);
    assert_eq!(r.thermal_iterations, 0);
    // Without the fixed T_j the missing thermal entry is a setup error naming the symbol.
    if let Study::Circuit {
        junction_temperature,
        ..
    } = &mut p.study
    {
        *junction_temperature = None;
    }
    let e = simulate_circuit_project(&p, &Library::default(), &mut no_observer()).unwrap_err();
    assert!(matches!(e, CircuitRunError::Setup(_)), "{e:?}");
    assert!(e.to_string().contains("M1"), "{e}");
}

/// Circuit B: V1 — R1 — Q1 (collector) to ground, IGBT with antiparallel diode.
fn circuit_b() -> Schematic {
    let mut c = Circuit::new();
    let a = c.add_node("in");
    let b = c.add_node("c");
    c.voltage_source("V1", a, NodeId::GROUND, Waveform::Dc { value: 100.0 });
    c.resistor("R1", a, b, 10.0);
    c.igbt(
        "Q1",
        b,
        NodeId::GROUND,
        1.0,
        0.0,
        1e9,
        Pwm::new(1e3, D),
        0.7,
        0.0,
    );
    let mut s = Schematic::from_circuit(&c, "B").unwrap();
    let q = s.symbols.iter_mut().find(|s| s.name == "Q1").unwrap();
    assert!(matches!(q.data, SymbolData::Igbt { diode: Some(_), .. }));
    q.part = Some("q1".into());
    s
}

fn igbt_part() -> Vec<PartRef> {
    vec![PartRef {
        id: "q1".into(),
        library_id: "example-igbt-1200v".into(),
        kind: PartKind::Igbt,
    }]
}

#[test]
fn library_igbt_and_its_diode_share_the_case_node() {
    let (t_a, r_ca) = (30.0, 1.0);
    let p = project(
        circuit_b(),
        analysis(10e-3, 5e-6, 1e-3),
        igbt_part(),
        per_device(t_a, "q1", r_ca),
    );
    let r = simulate_circuit_project(&p, &Library::default(), &mut no_observer()).unwrap();
    let (v, rr, f) = (100.0, 10.0, 1e3);
    let i = (v - 0.8) / (rr + 0.008);
    let pc = D * (0.8 * i + 0.008 * i * i);
    let ps = f * (6e-3 + 8e-3) * (i / 150.0) * (v / 600.0);
    assert_eq!(r.devices.len(), 2);
    let (q, d) = (&r.devices[0], &r.devices[1]);
    assert_eq!((q.name.as_str(), d.name.as_str()), ("Q1", "Q1.diode"));
    assert!(
        (q.conduction - pc).abs() < 1e-4 * pc,
        "{} vs {pc}",
        q.conduction
    );
    assert!(
        (q.switching - ps).abs() < 1e-3 * ps,
        "{} vs {ps}",
        q.switching
    );
    assert!(d.total().abs() < 1e-6, "diode loss {}", d.total());
    // Closed-form losses (not the reported ones) in the thermal network.
    let p_q = pc + ps;
    let t_case = t_a + r_ca * p_q;
    assert!((q.t_j - (t_case + 0.12 * p_q)).abs() < 2e-3, "{} ", q.t_j);
    assert!((d.t_j - t_case).abs() < 2e-3, "{}", d.t_j);
}

/// Circuit C: a DC current source drives I = 10 A through the antiparallel diode of Q1 (the
/// IGBT carries nothing). Diode of `example-igbt-1200v`: V_F0 = 0.9 V, r_F = 6 mΩ (no T
/// dependence), R_th,jc = 0.2 K/W. P_D = V_F0·I + r_F·I² = 9.6 W, no recovery (it never turns
/// off). Its heat reaches the IGBT junction through the common case:
/// T_case = T_a + R_ca·P_D, T_j,D = T_case + 0.2·P_D, T_j,Q = T_case.
#[test]
fn diode_heat_reaches_the_igbt_through_the_common_case() {
    let mut c = Circuit::new();
    let k = c.add_node("c");
    c.current_source("I1", k, NodeId::GROUND, Waveform::Dc { value: 10.0 });
    c.igbt(
        "Q1",
        k,
        NodeId::GROUND,
        1.0,
        0.0,
        1e9,
        Pwm::new(1e3, D),
        0.7,
        0.0,
    );
    let mut s = Schematic::from_circuit(&c, "C").unwrap();
    s.symbols.iter_mut().find(|s| s.name == "Q1").unwrap().part = Some("q1".into());
    let (t_a, r_ca) = (40.0, 2.0);
    let p = project(
        s,
        analysis(3e-3, 5e-6, 1e-3),
        igbt_part(),
        per_device(t_a, "q1", r_ca),
    );
    let r = simulate_circuit_project(&p, &Library::default(), &mut no_observer()).unwrap();
    let (q, d) = (&r.devices[0], &r.devices[1]);
    assert_eq!(d.name, "Q1.diode");
    let p_d = 0.9 * 10.0 + 0.006 * 10.0 * 10.0;
    assert!(q.total().abs() < 1e-6, "IGBT loss {}", q.total());
    assert!(
        (d.conduction - p_d).abs() < 1e-4 * p_d,
        "{} vs {p_d}",
        d.conduction
    );
    assert!(d.reverse_recovery.abs() < 1e-9, "{}", d.reverse_recovery);
    let t_case = t_a + r_ca * p_d;
    assert!((d.t_j - (t_case + 0.2 * p_d)).abs() < 2e-3, "{}", d.t_j);
    assert!((q.t_j - t_case).abs() < 2e-3, "{}", q.t_j);
}

#[test]
fn shared_heatsink_adds_the_sink_node() {
    let (t_a, r_cs, r_sa) = (25.0, 0.3, 0.7);
    let th = ThermalSetup::SharedHeatsink {
        t_ambient: t_a,
        r_sink_ambient: r_sa,
        devices: vec![HeatsinkMount {
            part: "q1".into(),
            r_case_sink: r_cs,
            junction_case: None,
        }],
    };
    let p = project(circuit_b(), analysis(10e-3, 5e-6, 1e-3), igbt_part(), th);
    let r = simulate_circuit_project(&p, &Library::default(), &mut no_observer()).unwrap();
    // Closed-form IGBT loss of circuit B (the diode never conducts).
    let i = (100.0 - 0.8) / (10.0 + 0.008);
    let p_q = D * (0.8 * i + 0.008 * i * i) + 1e3 * (6e-3 + 8e-3) * (i / 150.0) * (100.0 / 600.0);
    let t_sink = t_a + r_sa * p_q;
    assert!((r.t_sink.unwrap() - t_sink).abs() < 1e-3, "{:?}", r.t_sink);
    assert!((r.devices[0].t_j - (t_sink + (r_cs + 0.12) * p_q)).abs() < 2e-3);
}

#[test]
fn sweep_of_the_load_resistor_matches_the_closed_form_per_point() {
    let mut p = project(
        circuit_a(),
        analysis(1e-3, 1e-6, 1e-4),
        mosfet_part(),
        per_device(25.0, "m1", 2.0),
    );
    if let Study::Circuit {
        junction_temperature,
        sweep,
        ..
    } = &mut p.study
    {
        *junction_temperature = Some(25.0);
        *sweep = Some(CircuitSweep {
            symbol: "RL".into(),
            parameter: "r".into(),
            values: vec![0.5, 1.0, -1.0, 2.0],
        });
    }
    let mut done = Vec::new();
    let r = sweep_circuit_project(&p, &Library::default(), &mut no_observer(), &mut |k, n| {
        done.push((k, n))
    })
    .unwrap();
    assert_eq!(done.len(), 4);
    assert_eq!(r.points.len(), 4);
    for pt in &r.points {
        if pt.value < 0.0 {
            // A negative resistance is rejected by the schematic check; the sweep goes on.
            assert!(pt.result.is_err());
            continue;
        }
        let v = pt.result.as_ref().unwrap();
        let i = 10.0 / (pt.value + 4e-3);
        let pc = D * 4e-3 * i * i;
        let c = v.devices[0].conduction;
        assert!((c - pc).abs() < 1e-4 * pc, "R = {}: {c} vs {pc}", pt.value);
    }
}

#[test]
fn sweep_of_the_ambient_temperature_and_bad_targets() {
    let mut p = project(
        circuit_a(),
        analysis(1e-3, 1e-6, 1e-4),
        mosfet_part(),
        per_device(25.0, "m1", 2.0),
    );
    let set = |p: &mut Project, symbol: &str, parameter: &str| {
        if let Study::Circuit { sweep, .. } = &mut p.study {
            *sweep = Some(CircuitSweep {
                symbol: symbol.into(),
                parameter: parameter.into(),
                values: vec![20.0, 60.0],
            });
        }
    };
    set(&mut p, "", "t_ambient");
    let r =
        sweep_circuit_project(&p, &Library::default(), &mut no_observer(), &mut |_, _| {}).unwrap();
    let t: Vec<f64> = r
        .points
        .iter()
        .map(|x| x.result.as_ref().unwrap().devices[0].t_j)
        .collect();
    // Same loss rise per kelvin: the hotter ambient gives the hotter junction, by more than
    // the 40 K step (positive temperature coefficient).
    assert!(t[1] - t[0] > 40.0, "{t:?}");
    for (sym, par) in [("RL", "c"), ("X9", "r"), ("", "nope"), ("M1", "r_on")] {
        set(&mut p, sym, par);
        let e = sweep_circuit_project(&p, &Library::default(), &mut no_observer(), &mut |_, _| {})
            .unwrap_err();
        assert!(
            matches!(e, CircuitRunError::Settings(_)),
            "{sym}.{par}: {e:?}"
        );
    }
}

#[test]
fn version_10_keys_round_trip_and_are_rejected_in_version_9() {
    let mut p = project(
        circuit_a(),
        analysis(1e-3, 1e-6, 1e-4),
        mosfet_part(),
        per_device(25.0, "m1", 2.0),
    );
    if let Study::Circuit {
        junction_temperature,
        sweep,
        ..
    } = &mut p.study
    {
        *junction_temperature = Some(80.0);
        *sweep = Some(CircuitSweep {
            symbol: "V1".into(),
            parameter: "value".into(),
            values: vec![5.0, 10.0],
        });
    }
    let s = p.to_json().unwrap();
    assert!(s.starts_with("{\n  \"format_version\": 12,"));
    assert!(s.contains("\"part\": \"m1\""));
    let q = Project::from_json(&s).unwrap();
    assert_eq!(q, p);
    let old = s.replacen("\"format_version\": 12,", "\"format_version\": 9,", 1);
    let e = ProjectDocument::from_json(&old).unwrap_err();
    assert!(matches!(e, IoError::Invalid(_)), "{e:?}");
    assert!(e.to_string().contains("added in version 10"), "{e}");
}

#[test]
fn bad_part_references_are_rejected() {
    // Unknown part id: structural error on validate.
    let mut s = circuit_a();
    s.symbols.iter_mut().find(|s| s.name == "M1").unwrap().part = Some("nope".into());
    let p = project(
        s,
        analysis(1e-3, 1e-6, 1e-4),
        mosfet_part(),
        per_device(25.0, "m1", 2.0),
    );
    assert!(p.validate().is_err());
    // Kind mismatch: an IGBT part on a MOSFET symbol.
    let mut parts = igbt_part();
    parts[0].id = "m1".into();
    let p = project(
        circuit_a(),
        analysis(1e-3, 1e-6, 1e-4),
        parts,
        per_device(25.0, "m1", 2.0),
    );
    let e = simulate_circuit_project(&p, &Library::default(), &mut no_observer()).unwrap_err();
    assert!(e.to_string().contains("kind"), "{e}");
    // A part on a resistor.
    let mut s = circuit_a();
    s.symbols.iter_mut().find(|s| s.name == "RL").unwrap().part = Some("m1".into());
    s.symbols.iter_mut().find(|s| s.name == "M1").unwrap().part = None;
    let p = project(
        s,
        analysis(1e-3, 1e-6, 1e-4),
        mosfet_part(),
        per_device(25.0, "m1", 2.0),
    );
    let e = simulate_circuit_project(&p, &Library::default(), &mut no_observer()).unwrap_err();
    assert!(matches!(e, CircuitRunError::Setup(_)), "{e:?}");
}
