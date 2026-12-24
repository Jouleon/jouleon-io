//! Closer look at a switching edge (`jouleon_io::detail`): the mapping of a run with ideal
//! switches and of datasheet records to the detailed transient of `jouleon-core`. The model
//! itself is verified there (against ngspice).

use jouleon_core::circuit::detailed::{GateDrive, WindowDeviceKind};
use jouleon_core::circuit::{
    Circuit, Control, NodeId, Pwm, SwitchingOptions, SwitchingResult, Waveform,
};
use jouleon_core::Error;
use jouleon_io::detail::{
    detail_window, gate_edges, look_closer, nearest_edge, DetailSettings, DeviceChoice,
    DoublePulseSetup,
};
use jouleon_library::{find_detailed_mosfet, DetailedMosfet};

const GND: NodeId = NodeId::GROUND;

fn device() -> DetailedMosfet {
    find_detailed_mosfet("example-detailed-sic-1200v").unwrap()
}

fn drive() -> GateDrive {
    GateDrive {
        v_on: 15.0,
        v_off: -4.0,
        r_g_on: 10.0,
        r_g_off: 10.0,
        t_edge: 5e-9,
    }
}

/// Boost half bridge 200 V → 400 V at 100 kHz .
fn boost(t_dead: f64) -> (Circuit, SwitchingResult) {
    let mut gate = Pwm::new(100e3, 0.5);
    gate.t_dead = t_dead;
    let dc = |value| Waveform::Dc { value };
    let mut c = Circuit::new();
    let (vin, sw) = (c.add_node("in"), c.add_node("sw"));
    let bus = c.add_node("bus");
    c.voltage_source("V_in", vin, GND, dc(200.0))
        .inductor("L", vin, sw, 200e-6, 27.5)
        .capacitor("C_bus", bus, GND, 50e-6, 400.0)
        .resistor("R_load", bus, GND, 400.0 / 15.0)
        .mosfet("Q1", sw, GND, 0.04, 1e5, gate.clone(), 0.02, 2.5)
        .mosfet("Q2", bus, sw, 0.04, 1e5, gate.complement(), 0.02, 2.5);
    let run = c
        .switching_transient(&SwitchingOptions::new(25e-6, 0.1e-6), None)
        .unwrap();
    (c, run)
}

fn settings(t_edge: f64) -> DetailSettings {
    DetailSettings {
        t_edge,
        t_before: 150e-9,
        t_after: 400e-9,
        t_dead: 0.0,
        t_j: 25.0,
        l_stray: 5e-9,
        drive: drive(),
        device: device(),
        devices: vec![],
    }
}

#[test]
fn edges_are_those_of_the_gates() {
    let (c, run) = boost(200e-9);
    let edges = gate_edges(&c, &run);
    assert!(edges.iter().all(|e| ["Q1", "Q2"].contains(&&*e.element)));
    // Period 10 µs, duty 0.5, dead time 200 ns: Q1 on at 10.2 µs, off at 15 µs.
    let on = nearest_edge(&edges, 10.3e-6, Some("Q1")).unwrap();
    assert!(on.on && (on.t - 10.2e-6).abs() < 1e-12, "{on:?}");
    let off = nearest_edge(&edges, 14.9e-6, None).unwrap();
    assert!(!off.on && off.element == "Q1" && (off.t - 15e-6).abs() < 1e-12);
    assert!((off.current - 32.0).abs() < 3.0, "{off:?}");
    assert!(nearest_edge(&edges, 1e-6, Some("R_load")).is_none());
}

#[test]
fn closer_look_shows_the_edge_of_the_run() {
    let (c, run) = boost(200e-9);
    let t = 10.2e-6;
    let v = look_closer(&c, &run, &settings(t), &mut |_| Control::Continue).unwrap();
    // The times are those of the ideal run.
    let times = &v.result.times;
    assert!((times[0] - (t - 150e-9)).abs() < 1e-15);
    assert!((times.last().unwrap() - (t + 400e-9)).abs() < 1e-15);
    let q1 = v.result.device("Q1").unwrap();
    assert!(v.result.value_at(&q1.v_ds, t) > 380.0);
    assert!(v.result.value_at(&q1.v_ds, t + 390e-9) < 20.0);
    // Both MOSFETs with their body diodes, no other device.
    let names: Vec<_> = v.devices.iter().map(|d| d.element.as_str()).collect();
    assert_eq!(names, ["Q1", "Q2"]);
    assert!(v.window.devices.iter().all(|d| matches!(&d.kind,
        WindowDeviceKind::Mosfet { body: Some(b), .. } if *b == format!("{}.body", d.element))));
    let f = &v.devices[0];
    assert_eq!(f.heat, *q1.e_heat.last().unwrap());
    assert!(f.heat > 10e-6 && f.i_d_peak > 20.0, "{f:?}");
    assert_eq!(f.v_ds_max, Some(1200.0));
    assert!(v.notes.is_empty(), "{:?}", v.notes);
}

#[test]
fn window_is_cut_and_devices_are_chosen_by_name() {
    let (c, run) = boost(200e-9);
    let mut s = settings(24.9e-6);
    let mut slow = device();
    slow.id = "example-slow".into();
    slow.r_g_int = 7.0;
    s.devices = vec![DeviceChoice {
        element: "Q2".into(),
        device: slow,
    }];
    let w = detail_window(&c, &run, &s).unwrap();
    assert_eq!(w.t_stop, 25e-6);
    // The stray inductance adds to the 3 nH of the package.
    assert!(w.devices.iter().all(|d| matches!(&d.kind,
        WindowDeviceKind::Mosfet { package, .. } if (package.l_d - 8e-9).abs() < 1e-18)));
    let r_g: Vec<_> = w
        .devices
        .iter()
        .map(|d| match &d.kind {
            WindowDeviceKind::Mosfet { model, .. } => model.r_g_int,
            WindowDeviceKind::Diode(_) => f64::NAN,
        })
        .collect();
    assert_eq!(r_g, [2.0, 7.0]);
}

/// A drawn diode keeps its drawn values; an ideal one gets a small resistance.
#[test]
fn drawn_diodes_stay_as_drawn() {
    let dc = |value| Waveform::Dc { value };
    let mut c = Circuit::new();
    let (vin, sw, bus) = (c.add_node("in"), c.add_node("sw"), c.add_node("bus"));
    c.voltage_source("V_in", vin, GND, dc(200.0))
        .inductor("L", vin, sw, 200e-6, 27.5)
        .capacitor("C_bus", bus, GND, 50e-6, 400.0)
        .resistor("R_load", bus, GND, 400.0 / 15.0)
        .switch("S1", sw, GND, 0.04, 1e5, Pwm::new(100e3, 0.5))
        .diode("D1", sw, bus, 0.0, 1e5, 1.2);
    let run = c
        .switching_transient(&SwitchingOptions::new(20e-6, 0.1e-6), None)
        .unwrap();
    let w = detail_window(&c, &run, &settings(5e-6)).unwrap();
    assert!(matches!(
        &w.devices[0].kind,
        WindowDeviceKind::Mosfet { body: None, .. }
    ));
    match &w.devices[1].kind {
        WindowDeviceKind::Diode(d) => assert_eq!((d.v_f0, d.r_f), (1.2, 1e-3)),
        k => panic!("{k:?}"),
    }
    let s = DetailSettings {
        l_stray: 0.0,
        ..settings(5e-6)
    };
    let v = look_closer(&c, &run, &s, &mut |_| Control::Continue).unwrap();
    assert_eq!(v.devices[1].v_gs_peak, None);
    assert!(v.notes.iter().any(|n| n.contains("stray inductance")));
    let of_diode = |n: &String| n.starts_with("D1: a drawn diode has no capacitance");
    assert!(v.notes.iter().any(of_diode), "{:?}", v.notes);
}

/// An extra dead time delays the turn-on: the window moves its end with it.
#[test]
fn a_long_dead_time_stays_in_the_window() {
    let (c, run) = boost(0.0);
    let heat = |t_dead: f64| {
        let s = DetailSettings {
            t_dead,
            ..settings(10e-6)
        };
        let v = look_closer(&c, &run, &s, &mut |_| Control::Continue).unwrap();
        assert!(v.notes.is_empty(), "{:?}", v.notes);
        assert!((v.window.t_stop - (10.4e-6 + t_dead)).abs() < 1e-15);
        v.devices[0].heat
    };
    // The turn-on of Q1 is the same edge, 0.5 µs later.
    let (short, long) = (heat(100e-9), heat(600e-9));
    assert!((long / short - 1.0).abs() < 0.05, "{short} J, {long} J");
}

/// A switch that holds a negative voltage in the ideal run would be a conducting body diode.
#[test]
fn a_switch_that_blocks_in_reverse_has_a_note() {
    let dc = |value| Waveform::Dc { value };
    let look = |v_out: f64| {
        let mut c = Circuit::new();
        let (a, b, d) = (c.add_node("a"), c.add_node("b"), c.add_node("d"));
        c.voltage_source("V1", a, GND, dc(100.0))
            .switch("S1", a, b, 0.04, 1e6, Pwm::new(100e3, 0.5))
            .resistor("R1", b, GND, 10.0)
            .voltage_source("V2", d, GND, dc(v_out))
            .switch("S2", d, b, 0.04, 1e6, Pwm::new(100e3, 0.5).complement());
        let run = c
            .switching_transient(&SwitchingOptions::new(20e-6, 0.1e-6), None)
            .unwrap();
        let s = DetailSettings {
            t_dead: 50e-9,
            ..settings(10e-6)
        };
        look_closer(&c, &run, &s, &mut |_| Control::Continue)
            .unwrap()
            .notes
    };
    // S1 on: 100 V at b, S2 holds 50 V − 100 V.
    let notes = look(50.0);
    assert!(notes
        .iter()
        .any(|n| n.starts_with("S2: blocks a negative voltage")));
    assert!(!look(150.0).iter().any(|n| n.starts_with("S2: blocks")));
}

#[test]
fn a_bridge_without_dead_time_has_a_note() {
    let (c, run) = boost(0.0);
    let s = settings(15e-6);
    let v = look_closer(&c, &run, &s, &mut |_| Control::Continue).unwrap();
    assert!(
        v.notes.iter().any(|n| n.contains("dead time")),
        "{:?}",
        v.notes
    );
    let s = DetailSettings {
        t_dead: 100e-9,
        ..s
    };
    let v = look_closer(&c, &run, &s, &mut |_| Control::Continue).unwrap();
    assert!(v.notes.is_empty(), "{:?}", v.notes);
}

#[test]
fn wrong_settings_are_errors() {
    let (c, run) = boost(200e-9);
    let text = |change: fn(&mut DetailSettings)| {
        let mut s = settings(10.2e-6);
        change(&mut s);
        look_closer(&c, &run, &s, &mut |_| Control::Continue)
            .unwrap_err()
            .to_string()
    };
    assert!(text(|s| s.t_edge = 1.0).contains("outside the run"));
    assert!(text(|s| s.t_edge = f64::NAN).contains("outside the run"));
    assert!(text(|s| s.l_stray = -1e-9).contains("l_stray"));
    assert!(text(|s| s.t_after = 0.0).contains("t_after"));
    assert!(text(|s| s.drive.v_on = -10.0).contains("v_on"));
    assert!(text(|s| s.device.capacitances.clear()).contains("capacitances"));
    assert!(text(|s| {
        s.devices = vec![DeviceChoice {
            element: "R_load".into(),
            device: device(),
        }]
    })
    .contains("no MOSFET called R_load"));
    let stop = look_closer(&c, &run, &settings(10.2e-6), &mut |_| Control::Stop);
    assert_eq!(stop.unwrap_err(), Error::Cancelled);
}

/// The setup gives the test of the core; a small current gets the time it needs.
#[test]
fn double_pulse_from_records() {
    let setup = DoublePulseSetup {
        v_bus: 800.0,
        i_load: 30.0,
        t_j: 25.0,
        device: device(),
        freewheel: None,
        drive: drive(),
        l_loop: 20e-9,
        r_loop: 0.05,
        c_load: 0.0,
    };
    let r = setup.run().unwrap();
    assert!(r.on.energy > 50e-6 && r.off.energy > 10e-6);
    // The overshoot is at least L·di/dt of the loop without the packages.
    assert!(r.off.v_ds_peak > 800.0 + 20e-9 * r.off.di_dt * 0.5);
    let small = DoublePulseSetup {
        i_load: 0.5,
        ..setup.clone()
    };
    assert!(*small.run().unwrap().turn_off.times.last().unwrap() > 400e-9);
    let text = serde_json::to_string(&setup).unwrap();
    assert_eq!(
        serde_json::from_str::<DoublePulseSetup>(&text).unwrap(),
        setup
    );
    assert!(setup.notes(&r).unwrap().is_empty());
    // A long loop: overvoltage of both and a gate that is lifted above the threshold.
    let long = DoublePulseSetup {
        l_loop: 100e-9,
        ..setup.clone()
    };
    let r = long.run().unwrap();
    let notes = long.notes(&r).unwrap();
    let v_gs = r.freewheel_v_gs_peak.unwrap();
    assert!(v_gs > 5.0, "{v_gs} V");
    assert!(notes
        .iter()
        .any(|n| n.starts_with("other MOSFET: the peak voltage")));
    assert!(
        notes.iter().any(|n| n.ends_with("parasitic turn-on")),
        "{notes:?}"
    );
    let bad = DoublePulseSetup {
        l_loop: 0.0,
        ..setup
    };
    assert!(bad.run().unwrap_err().to_string().contains("l_loop"));
}
