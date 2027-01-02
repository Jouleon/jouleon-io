//! Format version 14: the controller script of an own circuit (`analysis.controller`), its run,
//! its errors and its edits.
//!
//! Independent expected values: the same control law written in Rust and given to the core
//! directly must give the same samples; an integral controller at rest holds the sampled
//! voltage at the set point, whatever the losses; and in the averaged buck of ideal switches the
//! duty cycle at rest is V_ref / V_in.

use jouleon_core::circuit::{
    Circuit, Control, ControlLaw, ControlLoop, ControlPlant, ControlSample, ControlSignal,
    DesignTarget, DutyOutput, NodeId, PlantKind, Pwm, SwitchingOptions, Waveform,
};
use jouleon_io::schematic::Schematic;
use jouleon_io::{
    apply_edits, controller_gates, controller_signals, controller_steps, editable_parameters,
    new_circuit_project, new_controller, simulate_controlled, simulate_schematic, CircuitAnalysis,
    CircuitAnalysisMode, CircuitController, CircuitRun, CircuitRunError, ControllerError,
    ControllerOutput, ControllerParameter, ControllerTemplate, Edit, EditValue, ProjectDocument,
    Study,
};
use jouleon_library::Library;

const V_IN: f64 = 48.0;
const F_SW: f64 = 200e3;

/// Synchronous buck of ideal switches: 48 V, 4.7 µH, 200 µF, 1.2 Ω, and a second 1.2 Ω that a
/// slow switch connects after 2 ms.
fn buck() -> Circuit {
    let g = NodeId::GROUND;
    let mut c = Circuit::new();
    let (vin, sw, out, x) = (
        c.add_node("in"),
        c.add_node("sw"),
        c.add_node("out"),
        c.add_node("step"),
    );
    let pwm = Pwm::new(F_SW, 0.25);
    let mut load = Pwm::new(250.0, 0.5);
    load.phase = 0.5;
    c.voltage_source("Vin", vin, g, Waveform::Dc { value: V_IN })
        .switch("S1", vin, sw, 2e-3, 1e6, pwm.clone())
        .switch("S2", sw, g, 2e-3, 1e6, pwm.complement())
        .inductor("L1", sw, out, 4.7e-6, 0.0)
        .capacitor("C1", out, g, 200e-6, 0.0)
        .resistor("R1", out, g, 1.2)
        .resistor("R2", out, x, 1.2)
        .switch("S3", x, g, 1e-3, 1e6, load);
    c
}

fn schematic() -> Schematic {
    Schematic::from_circuit(&buck(), "buck").unwrap()
}

/// The PI template with the gains of the Python example.
fn pi(s: &Schematic) -> CircuitController {
    let mut c = new_controller(s, ControllerTemplate::Pi);
    set(&mut c, "kp", 0.008);
    set(&mut c, "ki", 60.0);
    c
}

fn set(c: &mut CircuitController, name: &str, value: f64) {
    let p = c.parameters.iter_mut().find(|p| p.name == name);
    p.unwrap().value = value;
}

fn run(
    s: &Schematic,
    c: Option<CircuitController>,
    t_stop: f64,
) -> Result<CircuitRun, CircuitRunError> {
    let a = CircuitAnalysis {
        t_stop,
        h_max: 0.25e-6,
        controller: c,
        ..CircuitAnalysis::default()
    };
    simulate_schematic(s, &a, &mut |_| Control::Continue)
}

fn script_error(s: &Schematic, script: &str) -> ControllerError {
    let mut c = pi(s);
    c.script = script.into();
    match run(s, Some(c), 50e-6) {
        Err(CircuitRunError::Controller(e)) => e,
        other => panic!("{script}: {other:?}"),
    }
}

#[test]
fn the_template_is_connected_to_the_drawing() {
    let s = schematic();
    // S3 switches at another frequency, so it is not part of the phase leg.
    assert_eq!(controller_gates(&s), ["S1", "S2", "S3"]);
    let signals = controller_signals(&s);
    for x in ["v(out)", "v(in)", "i(L1)", "i(Vin)"] {
        assert!(signals.iter().any(|s| s == x), "{x} in {signals:?}");
    }
    // The templates that also measure the current; the others are in tests/v21.rs.
    for t in ControllerTemplate::TUNABLE
        .into_iter()
        .chain([ControllerTemplate::Hysteresis])
    {
        let c = new_controller(&s, t);
        assert_eq!(c.inputs[0].signal, "v(out)");
        assert_eq!(c.inputs[1].signal, "i(L1)");
        assert_eq!(c.outputs[0].gates, ["S1", "S2"]);
        c.check(&s).unwrap();
        assert_eq!(ControllerTemplate::from_key(t.key()), Some(t));
    }
}

/// Script and Rust closure give the core the same law, so the samples agree to the last bit.
#[test]
fn the_script_equals_the_same_law_in_rust() {
    let s = schematic();
    let t_stop = 1.4975e-3;
    let r = run(&s, Some(pi(&s)), t_stop).unwrap();
    let trace = r.controller.unwrap();

    let t_s = 1.0 / F_SW;
    let circuit = s.to_circuit().unwrap().circuit;
    let mut l = ControlLoop::new(t_s);
    l.t_delay = t_s;
    l.inputs = vec![ControlSignal::Voltage {
        a: circuit.node("out").unwrap(),
        b: NodeId::GROUND,
    }];
    l.outputs = vec![DutyOutput {
        gates: vec!["S1".into(), "S2".into()],
        initial: Some(0.0),
    }];
    let mut integral = 0.0f64;
    let mut law = |x: &ControlSample, d: &mut [f64]| -> jouleon_core::Result<()> {
        let e = 12.0 - x.inputs[0];
        integral = (integral + 60.0 * t_s * e).clamp(0.0, 0.9);
        d[0] = (integral + 0.008 * e).clamp(0.0, 0.9);
        Ok(())
    };
    let direct = circuit
        .switching_transient_controlled(
            &SwitchingOptions::new(t_stop, 0.25e-6),
            None,
            &l,
            &mut law,
            &mut |_| Control::Continue,
        )
        .unwrap()
        .trace;
    assert_eq!(trace.times.len(), 300);
    assert_eq!(trace.times, direct.times);
    assert_eq!(trace.inputs[0].values, direct.inputs[0]);
    assert_eq!(trace.outputs[0].values, direct.duties[0]);
    let names = |s: &[jouleon_io::ControllerSeries]| -> Vec<(String, String)> {
        s.iter().map(|s| (s.name.clone(), s.unit.clone())).collect()
    };
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(names(&trace.inputs), [pair("v_out", "V"), pair("i_l", "A")]);
    assert_eq!(names(&trace.outputs), [pair("duty", "1")]);
    assert_eq!(names(&trace.signals), [pair("error", "")]);
    for (e, v) in trace.signals[0].values.iter().zip(&trace.inputs[0].values) {
        assert_eq!(*e, 12.0 - v);
    }
}

/// At rest an integral part holds the sampled voltage at the set point, with both templates and their
/// starting values; the PID controller is at rest before the load step as well. Duty: the
/// averaged buck with r_on = 2 mΩ in either switch state gives V_in·D = V_ref + I·r_on, so
/// D = (12 + 2e-3·I)/48 with I = 10 A and 20 A. (The sample at the start of the period is off
/// the average voltage by less than the ripple.)
#[test]
fn an_integral_part_holds_the_set_point_through_a_load_step() {
    let s = schematic();
    let step = 400; // 2 ms
    let runs = [
        (new_controller(&s, ControllerTemplate::Pi), false),
        (new_controller(&s, ControllerTemplate::Pid), true),
    ];
    for (c, rest_before) in runs {
        let r = run(&s, Some(c), 4e-3 - 1e-6).unwrap().controller.unwrap();
        let (v, d) = (&r.inputs[0].values, &r.outputs[0].values);
        let last = v.len() - 1;
        let mut at = vec![(last, 20.0)];
        if rest_before {
            at.push((step, 10.0));
            let dip = v[step..].iter().copied().fold(f64::INFINITY, f64::min);
            assert!(dip < 11.9, "the load step is visible: {dip}");
        }
        for (k, i) in at {
            assert!((v[k] - 12.0).abs() < 0.03, "v[{k}] = {}", v[k]);
            let expected = (12.0 + 2e-3 * i) / V_IN;
            assert!((d[k] - expected).abs() < 1.5e-3, "d[{k}] = {}", d[k]);
        }
    }
}

/// The steps of the circuit are found (the start and the load switch at 2 ms, not the PWM
/// switches), and their figures are those of the samples, evaluated here by hand.
#[test]
fn steps_and_their_figures() {
    let s = schematic();
    let c = new_controller(&s, ControllerTemplate::Pid);
    let r = run(&s, Some(c.clone()), 3.9e-3)
        .unwrap()
        .controller
        .unwrap();
    let steps = controller_steps(&s, &c, &r);
    // Only v_out has a set point (v_ref), i_l has none.
    assert_eq!(steps.len(), 2);
    let (start, load) = (&steps[0], &steps[1]);
    assert_eq!((start.t, start.t_end), (0.0, 2e-3));
    assert!(start.symbols.is_empty());
    assert_eq!(load.symbols, ["S3"]);
    assert_eq!(load.t, 2e-3);
    assert_eq!(
        (load.input.as_str(), load.unit.as_str(), load.reference),
        ("v_out", "V", 12.0)
    );
    assert!((load.band - 0.12).abs() < 1e-12);
    let v = &r.inputs[0].values;
    let after = &v[400..];
    let dip = after.iter().copied().fold(f64::INFINITY, f64::min);
    assert!((load.figures.undershoot - (12.0 - dip)).abs() < 1e-12);
    let outside = after.iter().rposition(|x| (x - 12.0).abs() > 0.12).unwrap() as f64;
    let t = load.figures.t_settling.unwrap() * F_SW;
    assert!(t > outside && t < outside + 1.0, "{t} periods, {outside}");
    // The start from 0 V falls short by the whole set point.
    assert_eq!(start.figures.undershoot, 12.0);

    // Without a set point there is nothing to evaluate; other names work by the same rule.
    let mut other = c.clone();
    other.parameters[0].name = "v_soll".into();
    assert!(controller_steps(&s, &other, &r).is_empty());
    other.parameters[0].name = "v_out_ref".into();
    assert_eq!(controller_steps(&s, &other, &r), steps);
}

/// Sources that step count, sources and switches at the speed of the PWM do not.
#[test]
fn steps_of_sources() {
    let g = NodeId::GROUND;
    let mut c = buck();
    let (vin, out) = (NodeId(1), NodeId(3));
    let pulse = |delay: f64, period: f64| Waveform::Pulse {
        v_low: 0.0,
        v_high: 1.0,
        delay,
        width: 0.5 * period,
        period,
    };
    let step = |t0| Waveform::Step {
        v0: 0.0,
        v1: 1.0,
        t0,
    };
    let ramp = |t: f64| Waveform::Pwl {
        points: vec![(0.0, 0.0), (0.3e-3, 0.0), (0.3e-3 + t, 1.0), (1.0, 1.0)],
    };
    c.current_source("I1", out, g, step(0.1e-3))
        .current_source("I2", out, g, step(0.2e-3))
        .current_source("I3", vin, g, step(0.2e-3))
        .current_source("I4", out, g, ramp(1e-9))
        .current_source("I5", out, g, ramp(0.2e-3))
        .current_source("I6", out, g, pulse(0.4e-3, 0.4e-3))
        .current_source("I7", out, g, pulse(0.0, 1.0 / F_SW));
    let s = Schematic::from_circuit(&c, "steps").unwrap();
    let c = new_controller(&s, ControllerTemplate::Pid);
    let r = run(&s, Some(c.clone()), 0.7e-3)
        .unwrap()
        .controller
        .unwrap();
    let found: Vec<(f64, String)> = controller_steps(&s, &c, &r)
        .iter()
        .map(|x| ((x.t * 1e7).round() / 1e4, x.symbols.join("+")))
        .collect();
    let expected = [
        (0.0, ""),
        (0.1, "I1"),
        (0.2, "I2+I3"),
        (0.3, "I4"),
        (0.4, "I6"),
        (0.6, "I6"),
    ];
    assert_eq!(found, expected.map(|(t, n)| (t, n.to_string())));
}

/// Many steps: the first 16 count and each ends at the next step, also the last one. Steps a few
/// samples apart are one; a source that never changes is none, also when it is written as a pulse.
#[test]
fn steps_that_are_many_close_or_none() {
    let g = NodeId::GROUND;
    let pulse = |delay: f64, width: f64, period: f64| Waveform::Pulse {
        v_low: 0.0,
        v_high: 2.0,
        delay,
        width,
        period,
    };
    let steps = |sources: &[(&str, Waveform)]| -> Vec<(f64, f64, String)> {
        let mut c = buck();
        for (name, w) in sources {
            c.current_source(name, NodeId(3), g, w.clone());
        }
        let s = Schematic::from_circuit(&c, "steps").unwrap();
        let c = new_controller(&s, ControllerTemplate::Pid);
        let r = run(&s, Some(c.clone()), 1.5e-3);
        let ms = |t: f64| (t * 1e7).round() / 1e4;
        controller_steps(&s, &c, &r.unwrap().controller.unwrap())
            .iter()
            .map(|x| (ms(x.t), ms(x.t_end), x.symbols.join("+")))
            .collect()
    };

    // Edges every 0.05 ms from 0.2 ms on; the 17th at 1 ms is not evaluated.
    let many = steps(&[("I1", pulse(0.2e-3, 0.05e-3, 0.1e-3))]);
    assert_eq!(many.len(), 17);
    assert_eq!(many[16], (0.95, 1.0, "I1".into()));

    // Always on after the first edge, and never on.
    let still = steps(&[
        ("I1", pulse(0.2e-3, 0.2e-3, 0.2e-3)),
        ("I2", pulse(0.3e-3, 0.0, 0.2e-3)),
    ]);
    assert_eq!(still.len(), 2);
    assert_eq!((still[1].0, still[1].2.as_str()), (0.2, "I1"));

    // 7.5 µs are 1.5 samples: one step at the first time, whatever the order of the symbols.
    let step = |t0| Waveform::Step {
        v0: 0.0,
        v1: 1.0,
        t0,
    };
    let close = steps(&[
        ("I1", step(0.5075e-3)),
        ("I2", step(0.5e-3)),
        ("I3", step(5e-6)),
    ]);
    assert_eq!(close.len(), 2);
    assert_eq!(close[0].1, 0.5);
    assert_eq!((close[1].0, close[1].2.as_str()), (0.5, "I2+I1"));
}

/// The design of the core, put into the template, does in the full simulation of the script what
/// it promises: the dip after the load step from 10 A to 20 A. (The prediction is for small
/// steps at a fixed load, so the two loads bracket it.)
#[test]
fn a_designed_controller_behaves_as_predicted() {
    let s = schematic();
    let mut plant = ControlPlant::new(PlantKind::Buck, V_IN, 12.0, 20.0, 4.7e-6, 200e-6, F_SW);
    plant.r_l = 2e-3;
    let mut target = DesignTarget::new(&plant);
    target.i_out_min = 10.0;
    let d = plant.design(ControlLaw::Pid, &target).unwrap();
    let mut c = new_controller(&s, ControllerTemplate::Pid);
    for (name, value) in [
        ("kp", d.gains.kp),
        ("ki", d.gains.ki),
        ("kd", d.gains.kd),
        ("t_f", d.gains.t_f),
    ] {
        set(&mut c, name, value);
    }
    let r = run(&s, Some(c.clone()), 3.9e-3)
        .unwrap()
        .controller
        .unwrap();
    let steps = controller_steps(&s, &c, &r);
    let dip = steps[1].figures.undershoot / 10.0;
    let (a, b) = (
        d.full_load.deviation_per_ampere.unwrap(),
        d.min_load.deviation_per_ampere.unwrap(),
    );
    assert!(dip > 0.93 * a && dip < 1.07 * b, "{dip} V/A, {a} to {b}");
    assert!(steps[1].figures.t_settling.unwrap() < 0.5e-3);
    assert!(steps[1].figures.final_ripple < 1e-3);
}

#[test]
fn own_solver_options_give_the_same_run() {
    let s = schematic();
    let n = s.to_circuit().unwrap();
    let opts = SwitchingOptions::new(100e-6, 0.25e-6);
    let go = &mut |_| Control::Continue;
    let (w, trace) = simulate_controlled(&s, &n, &pi(&s), &opts, None, go).unwrap();
    let r = run(&s, Some(pi(&s)), 100e-6).unwrap();
    assert_eq!(Some(trace), r.controller);
    assert_eq!(w.times, r.waveforms.times);
    let mut bad = pi(&s);
    bad.script = "fn control(m, p) { m.x }".into();
    let e = simulate_controlled(&s, &n, &bad, &opts, None, go).unwrap_err();
    assert!(matches!(e, CircuitRunError::Controller(_)), "{e}");
}

#[test]
fn without_or_with_a_disabled_controller_the_run_is_the_open_loop() {
    let s = schematic();
    let open = run(&s, None, 100e-6).unwrap();
    let mut c = pi(&s);
    c.enabled = false;
    let off = run(&s, Some(c), 100e-6).unwrap();
    assert!(open.controller.is_none() && off.controller.is_none());
    assert_eq!(open.waveforms.times, off.waveforms.times);
}

#[test]
fn a_bare_number_two_outputs_and_whole_numbers_work() {
    let s = schematic();
    let mut c = pi(&s);
    c.script = "fn control(m, p) { if m.t < 20e-6 { 0 } else { 1 } }".into();
    let r = run(&s, Some(c.clone()), 50e-6).unwrap().controller.unwrap();
    assert_eq!(r.outputs[0].values[0], 0.0);
    assert_eq!(*r.outputs[0].values.last().unwrap(), 1.0);
    c.outputs = ["a", "b"]
        .iter()
        .zip(["S1", "S2"])
        .map(|(n, g)| ControllerOutput {
            name: n.to_string(),
            kind: Default::default(),
            gates: vec![g.into()],
            initial: None,
        })
        .collect();
    c.script = "fn control(m, p) { #{ a: 0.2, b: 0.2, on: m.v_out > 1.0, text: \"x\" } }".into();
    let r = run(&s, Some(c), 50e-6).unwrap().controller.unwrap();
    assert_eq!(r.outputs.len(), 2);
    assert_eq!(r.signals.len(), 1);
    assert_eq!(r.signals[0].values[0], 0.0);
}

#[test]
fn script_errors_name_their_place() {
    let s = schematic();
    for (script, line, text) in [
        ("fn control(m, p) {\n  let x = ;\n}", Some(2), ""),
        ("fn control(m, p) {\n  m.v_aus\n}", Some(2), "v_aus"),
        ("fn control(m, p) {\n\n  p.kpp * 2.0\n}", Some(3), "kpp"),
        ("fn control(m, p) {\n  loop {}\n}", None, "too long"),
        ("fn control(m, p) { throw \"stop\" }", Some(1), "stop"),
        ("fn control(m) { 0.5 }", None, "control(m, p)"),
        ("fn regler(m, p) { 0.5 }", None, "control(m, p)"),
        (
            "fn init() { #{} } fn control(m, p) { 0.5 }",
            None,
            "init(p)",
        ),
        ("fn init(p) { 3 } fn control(m, p) { 0.5 }", None, "init(p)"),
        ("let k = 2; fn control(m, p) { 0.5 }", None, "outside"),
        ("fn control(m, p) { \"x\" }", None, "duty"),
        ("fn control(m, p) { #{ dutty: 0.5 } }", None, "duty"),
        ("fn control(m, p) { 0.0 / 0.0 }", None, "finite"),
        (
            "fn control(m, p) { if m.t > 0.0 { #{ duty: 0.5, x: 1 } } else { 0.5 } }",
            None,
            "\"x\" at every sample",
        ),
        (
            "fn control(m, p) { if m.t > 0.0 { 0.5 } else { #{ duty: 0.5, x: 1 } } }",
            None,
            "\"x\" at every sample",
        ),
        ("fn control(m, p) { eval(\"0.5\") }", Some(1), "eval"),
        ("fn control(m, p) { clamp(1, 2, 1) }", Some(1), "clamp"),
    ] {
        let e = script_error(&s, script);
        assert!(e.message.contains(text), "{script}: {e:?}");
        if line.is_some() {
            assert_eq!(e.line, line, "{script}: {e:?}");
        }
    }
}

/// A project of somebody else can neither hang the program, nor fill the memory, nor read files.
#[test]
fn a_hostile_script_is_stopped() {
    // Every array, map and text is as large as allowed, and every operation copies one.
    let copies = "let a = zeros(999); loop { let b = a; b[0] = 2; }";
    for body in [
        "let a = []; loop { a.push(1); }",
        "let a = \"x\"; loop { a += a; }",
        "let a = #{}; let i = 0; loop { a[i.to_string()] = 1; i += 1; }",
        "control(m, p)",
        "import \"x\" as y; 0.5",
        "open_file(\"/etc/passwd\")",
        "let a = []; for i in 0..100 { a.push(a); } 0.5",
        "let a = []; loop { a = [a]; }",
        "let a = #{}; loop { a = #{ a: a }; }",
        copies,
        "let a = zeros(998); loop { a.shift(); a.push(1.5); }",
        // No waiting, no way out, no function values.
        "sleep(1); 0.5",
        "sleep(0.5); 0.5",
        "exit(0.5)",
        "let f = Fn(\"control\"); 0.5",
        "let f = |x| x; 0.5",
        "let f = || 1; 0.5",
        // A script function by its name.
        "let f = control; f",
        "[1.0].map(\"control\"); 0.5",
        // The state grows over the run, or within one call.
        "let k = m.t.to_string(); for i in 0..3 { this[k + i.to_string()] = zeros(900); } 0.5",
        "let a = zeros(900); let i = 0; loop { this[i.to_string()] = a; i += 1; }",
        "this.b = zeros(999); let i = 0; loop { this.b[i] = zeros(999); i += 1; }",
        "this.a = 1; loop { this.a = [this.a]; }",
        "this.a = this; 0.5",
        "let c = this; c.x = 1; 0.5",
        "this = #{ b: 1 }; 0.5",
        // Rhai checks the value that is put into an array, not the array.
        "let a = zeros(999); let b = zeros(999); for i in 0..999 { b[i] = a; } loop { let c = b; }",
        "let b = zeros(999); for i in 0..999 { b[i] = zeros(999); } let c = b; 0.5",
        "let a = #{}; for i in 0..200 { a[\"x\" + i.to_string()] = zeros(999); } loop { let c = a; }",
        "let k = \"x\"; for i in 0..9 { k += k; } let a = #{}; let i = 0; loop { a[k + i.to_string()] = 1; i += 1; }",
        "let a = zeros(999); loop { [a, a, a, a, a, a, a, a]; }",
        "for i in 0..4 { this[i.to_string()] = zeros(990); } loop { [this, this, this, this]; }",
        "let a = zeros(999); loop { #{ a: a, b: a, c: a, d: a }; }",
        "let a = []; loop { a.push(a); }",
        "let a = #{}; loop { a.a = a; a.b = a; }",
        "let a = zeros(499); for i in 0..499 { a[i] = [0]; } loop { let b = a; }",
        "loop { try { throw zeros(999); } catch (e) { let x = e; } }",
        "loop { let a = switch 1 { 1 => zeros(999), _ => 0 }; let b = a; }",
        "for i in range(0, 9223372036854775807, 3) { let x = i; }",
        "let k = \"x\"; for i in 0..9 { k += k; } loop { `${k}`; #{ a: k, b: k }; }",
        "let a = [0]; a.deep(); 0.5",
        "let a = #{ a: 0 }; a.deep_map(); 0.5",
        "let a = [0]; a.deep_text(); 0.5",
        "let a = [0]; a.deep_mixed(); 0.5",
        "let a = [0]; \"${a}\".x; 0.5",
        // Values nested so deep that comparing, printing or freeing them overflows the stack.
        "let a = [1.5]; for i in 0..998 { a = [a]; } let b = a; a == b",
        "let a = [1.5]; for i in 0..998 { a = [a]; } a.to_string(); 0.5",
        "let a = #{}; for i in 0..198 { a = #{ a: a }; } a in [a]",
        "let a = [1.5]; loop { a[0] = a; }",
    ] {
        // Script functions with an array or a map as their `this`.
        let helpers = "
            fn deep() { loop { this[0] = [this[0]]; } }
            fn deep_map() { loop { this.a = #{ a: this.a }; } }
            fn deep_text() { for i in 0..990 { this[0] = [this[0]]; } this.to_string(); }
            fn deep_mixed() {
                for i in 0..190 { this[0] = #{ a: this[0] }; }
                for i in 0..700 { this[0] = [this[0]]; }
                print(this);
            }";
        // In control, in init and outside the functions, on a small stack.
        for (script, limit) in [
            (format!("{helpers} fn control(m, p) {{ {body} }}"), 10.0),
            (
                format!("fn init(p) {{ let m = #{{ t: 0.0 }}; {body} }} fn control(m, p) {{ 0.5 }}"),
                10.0,
            ),
            (
                format!("let m = #{{ t: 0.0 }}; {body}; fn control(m, p) {{ 0.5 }}"),
                1.0,
            ),
        ] {
            let start = std::time::Instant::now();
            let e = on_small_stack(script).unwrap_err();
            let t = start.elapsed().as_secs_f64();
            assert!(matches!(e, CircuitRunError::Controller(_)), "{body}: {e}");
            assert!(t < limit, "{body}: {t} s");
        }
    }
}

/// A run with `script` on a stack of 1.5 MB in a debug build and 256 kB in an optimised one,
/// which needs far less. Worker threads have 2 MB, the web demo has 1 MB; an overflow would end
/// the whole program.
fn on_small_stack(script: String) -> Result<(), CircuitRunError> {
    let work = move || {
        let s = schematic();
        let mut c = pi(&s);
        c.script = script;
        run(&s, Some(c), 20e-6).map(|_| ())
    };
    let stack = if cfg!(debug_assertions) {
        3 << 19
    } else {
        1 << 18
    };
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(work)
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn a_script_with_arrays_and_a_state_works() {
    // A moving average in a buffer, a lookup table, a helper function that sees `this`.
    let script = "
        fn init(p) { #{ buf: zeros(64), n: 0, pi: #{ integral: 0 }, mode: \"start\" } }
        fn filter(x) {
            this.buf.push(x);
            this.buf.shift();
            let sum = 0.0;
            for v in this.buf { sum += v; }
            sum / this.buf.len
        }
        fn control(m, p) {
            this.n += 1;
            this.pi.integral += 1;
            let y = this.filter(m.v_out);
            let table = [[0.0, 0.1], [1.0, 0.2]];
            if \"v_ref\" in p { this.n += 0; }
            if !(\"last\" in this) { this.last = 0.0; }
            this.last = y;
            this.buf[0] = 1.0;
            switch this.mode { \"start\" if this.n > 2 => this.mode = \"run\", _ => () }
            #{ duty: clamp(table[1][1] + min(this.last, 0.1), 0, 1), n: this.n, i: this.pi.integral, len: this.buf.len() }
        }";
    let s = schematic();
    let mut c = pi(&s);
    c.script = script.into();
    c.check(&s).unwrap();
    let r = run(&s, Some(c), 50e-6).unwrap();
    let t = r.controller.unwrap();
    let signal = |n: &str| &t.signals.iter().find(|x| x.name == n).unwrap().values;
    assert_eq!(signal("n")[..3], [1.0, 2.0, 3.0]);
    assert_eq!(signal("i")[..3], [1.0, 2.0, 3.0]);
    assert!(signal("len").iter().all(|x| *x == 64.0));
}

/// Controllers as one writes them for a converter are within the limits and run closed loop.
#[test]
fn ordinary_controllers_are_not_refused() {
    let s = schematic();
    let with = |script: &str| {
        let mut c = pi(&s);
        c.script = script.into();
        c
    };
    // Soft start as a state machine, inner limit of the measured current.
    let soft = "
        fn init(p) { #{ state: \"wait\", n: 0, v: 0.0, i: 0.0 } }
        fn control(m, p) {
            switch this.state {
                \"wait\" => { this.n += 1; if this.n >= 5 { this.state = \"ramp\"; } }
                \"ramp\" => { this.v += p.v_ref * p.t_s / 200e-6; if this.v >= p.v_ref { this.v = p.v_ref; this.state = \"run\"; } }
                _ => ()
            }
            let e = this.v - m.v_out;
            this.i = clamp(this.i + p.ki * p.t_s * e, 0.0, p.d_max);
            let d = if this.state == \"wait\" { 0.0 } else { this.i + p.kp * e };
            if m.i_l > 30.0 { d = 0.0; }
            #{ duty: clamp(d, 0.0, p.d_max), v_set: this.v, running: this.state == \"run\" }
        }";
    let r = run(&s, Some(with(soft)), 400e-6).unwrap();
    let t = r.controller.unwrap();
    let signal = |n: &str| &t.signals.iter().find(|x| x.name == n).unwrap().values;
    assert!(signal("v_set")[..5].iter().all(|v| *v == 0.0));
    assert!((signal("v_set").last().unwrap() - 12.0).abs() < 1e-12);
    // The largest buffer, two buffers filled in steps, and a chain of 20 cases.
    let largest = "
        fn init(p) { #{ buf: zeros(999), k: 0 } }
        fn control(m, p) {
            this.buf[this.k] = m.v_out;
            this.k = (this.k + 1) % this.buf.len;
            let sum = 0.0;
            for v in this.buf { sum += v; }
            #{ duty: 0.25, mean: sum / 999.0 }
        }";
    run(&s, Some(with(largest)), 50e-6).unwrap();
    let two = "
        fn control(m, p) {
            if !(\"a\" in this) { this.a = zeros(900); this.b = zeros(900); }
            this.a[0] = m.v_out; this.b[0] = m.i_l;
            0.25
        }";
    run(&s, Some(with(two)), 50e-6).unwrap();
    let chain = |n: usize| {
        let more: String = (1..n)
            .map(|k| format!(" else if m.v_out < {k}.0 {{ 0.2 }}"))
            .collect();
        format!("fn control(m, p) {{ if m.v_out < 0.0 {{ 0.1 }}{more} else {{ 0.3 }} }}")
    };
    run(&s, Some(with(&chain(20))), 50e-6).unwrap();
    // Beyond the limits the message says what to do.
    let e = script_error(&s, &chain(60));
    assert!(e.message.contains("as a switch"), "{e:?}");
    let e = script_error(
        &s,
        "fn init(p) { #{ a: zeros(600), b: zeros(600) } } fn control(m, p) { 0.2 }",
    );
    assert!(e.message.contains("in several steps"), "{e:?}");
}

/// The deepest scripts that compile run on a small stack.
#[test]
fn the_deepest_script_fits_on_a_small_stack() {
    let nest = |open: &str, core: &str, close: &str, n: usize| {
        format!("{}{core}{}", open.repeat(n), close.repeat(n))
    };
    // Shapes of nesting around a recursive call; for each the deepest one that compiles.
    let shapes: [(&str, &str); 6] = [
        ("if n > 99 { 1.0 } else ", ""),
        ("(1.0 + ", ")"),
        ("abs(", ")"),
        ("if true { ", " } else { 0.0 }"),
        ("[", "][0]"),
        ("#{ a: ", " }.a"),
    ];
    for (open, close) in shapes {
        let script = |n: usize| {
            format!(
                "fn f(n) {{ if n <= 0 {{ 0.0 }} else {{ {} }} }} fn control(m, p) {{ f(3); 0.5 }}",
                nest(open, "{ f(n - 1) }", close, n)
            )
        };
        let s = schematic();
        let deepest = (1..64)
            .take_while(|&n| {
                let mut c = pi(&s);
                c.script = script(n);
                c.check(&s).is_ok()
            })
            .last()
            .unwrap();
        assert!(deepest >= 6, "{open}: {deepest}");
        on_small_stack(script(deepest)).unwrap();
        // One call more than allowed is an error, not a crash.
        let over = script(deepest).replace("f(3)", "f(60)");
        assert!(on_small_stack(over).is_err());
    }
    // A text that nests without end is refused while it is read.
    for (open, close) in shapes {
        let over = format!("fn control(m, p) {{ {} }}", nest(open, "1.0", close, 2_000));
        assert!(on_small_stack(over).is_err());
    }
}

#[test]
fn wrong_settings_are_refused() {
    let s = schematic();
    type Change = fn(&mut CircuitController);
    let cases: [(Change, &str); 12] = [
        (|c| c.inputs[0].signal = "v(aus)".into(), "aus"),
        (|c| c.inputs[0].signal = "i(L9)".into(), "L9"),
        (|c| c.inputs[0].signal = "out".into(), "v(net)"),
        (|c| c.outputs[0].gates = vec!["L1".into()], "L1"),
        (|c| c.outputs[0].gates.clear(), "at least one switch"),
        (|c| c.outputs.clear(), "no output"),
        (|c| c.outputs[0].initial = Some(1.5), "0 to 1"),
        (|c| c.t_sample = Some(0.0), "t_sample"),
        (|c| c.inputs[1].name = "v_out".into(), "twice"),
        (|c| c.inputs[1].name = "t".into(), "taken"),
        (|c| c.parameters[0].name = "v ref".into(), "letters"),
        (|c| c.parameters[0].value = f64::NAN, "finite"),
    ];
    for (change, text) in cases {
        let mut c = pi(&s);
        change(&mut c);
        let e = c.check(&s).unwrap_err();
        assert!(e.to_string().contains(text), "{text}: {e}");
        let run = run(&s, Some(c), 50e-6);
        assert!(
            matches!(run, Err(CircuitRunError::Controller(_))),
            "{text}: {run:?}"
        );
    }
    // The periodic analyses have no controller.
    let a = CircuitAnalysis {
        mode: CircuitAnalysisMode::PeriodicShooting,
        period: Some(5e-6),
        controller: Some(pi(&s)),
        ..CircuitAnalysis::default()
    };
    let e = simulate_schematic(&s, &a, &mut |_| Control::Continue).unwrap_err();
    assert!(e.to_string().contains("transient"), "{e}");
}

fn project() -> ProjectDocument {
    let mut doc =
        new_circuit_project("RC\nV1 in 0 DC 1\nR1 in out 1k\nC1 out 0 1u\n", None).unwrap();
    let Study::Circuit { schematic: s, .. } = &mut doc.project.study else {
        panic!("own circuit");
    };
    *s = schematic();
    doc
}

fn controller(doc: &ProjectDocument) -> Option<&CircuitController> {
    match &doc.project.study {
        Study::Circuit { analysis, .. } => analysis.controller.as_ref(),
        _ => None,
    }
}

#[test]
fn a_controller_round_trips_and_needs_version_14() {
    let mut doc = project();
    let s = schematic();
    let Study::Circuit { analysis, .. } = &mut doc.project.study else {
        panic!("own circuit");
    };
    analysis.controller = Some(CircuitController {
        t_sample: Some(1e-5),
        t_delay: Some(0.0),
        ..pi(&s)
    });
    let text = doc.to_json().unwrap();
    let back = ProjectDocument::from_json(&text).unwrap();
    assert_eq!(back, doc);
    assert_eq!(back.to_json().unwrap(), text);
    // One line of the script is one line of the file.
    assert!(text.contains("\"fn control(m, p) {\",\n"), "{text}");
    let old = text.replacen("\"format_version\": 24,", "\"format_version\": 13,", 1);
    let e = ProjectDocument::from_json(&old).unwrap_err().to_string();
    assert!(e.contains("added in version 14"), "{e}");
    // The script as one text is read as well, e.g. from an assistant.
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["study"]["analysis"]["controller"]["script"] = ControllerTemplate::Pi.script().into();
    assert_eq!(ProjectDocument::from_json(&v.to_string()).unwrap(), doc);
}

fn edit(
    doc: &ProjectDocument,
    edits: &[(&str, EditValue)],
) -> Result<(ProjectDocument, Vec<String>), String> {
    let edits: Vec<Edit> = edits
        .iter()
        .map(|(k, v)| Edit::new(*k, v.clone()))
        .collect();
    let o = apply_edits(doc, &edits, &Library::default()).map_err(|e| e.to_string())?;
    let changes = o.changes.iter().map(ToString::to_string).collect();
    Ok((o.document, changes))
}

#[test]
fn edits_put_in_change_and_remove_a_controller() {
    let mut doc = project();
    let Study::Circuit { analysis, .. } = &mut doc.project.study else {
        panic!("own circuit");
    };
    analysis.mode = CircuitAnalysisMode::PeriodicShooting;
    // Everything in one call, in any order, with a new parameter of an own script.
    let script = "fn control(m, p) {\n  0.1 + p.slope * m.t\n}";
    let (new, changes) = edit(
        &doc,
        &[
            ("controller.slope", 100.0.into()),
            ("controller.script", script.into()),
            ("controller.inputs", "v = v(out, 0), i = i(L1)".into()),
            ("controller.outputs", "duty = S1 + S2".into()),
            ("controller.t_sample", 1e-5.into()),
            ("controller", "pi".into()),
            ("t_stop", 5e-5.into()),
        ],
    )
    .unwrap();
    let c = controller(&new).unwrap();
    assert_eq!(c.script, format!("{script}\n"));
    assert_eq!(c.inputs[0].signal, "v(out, 0)");
    assert_eq!(c.t_sample, Some(1e-5));
    assert_eq!(
        c.parameters.last(),
        Some(&ControllerParameter {
            name: "slope".into(),
            value: 100.0
        })
    );
    for x in [
        "mode: periodic_shooting → transient",
        "controller: none → on",
        "controller.slope: – → 100",
        "controller.script: – → 3 lines",
        "controller.outputs: – → duty = S1 + S2",
        "t_stop: 1 ms → 50 µs",
    ] {
        assert!(changes.iter().any(|c| c == x), "{x} in {changes:#?}");
    }
    let Study::Circuit {
        schematic,
        analysis,
        ..
    } = &new.project.study
    else {
        panic!("own circuit");
    };
    simulate_schematic(schematic, analysis, &mut |_| Control::Continue).unwrap();

    // Each listed value of the controller can be set alone.
    for p in editable_parameters(&new.project) {
        let Some(name) = p.key.strip_prefix("controller.") else {
            continue;
        };
        let value: EditValue = match name {
            "inputs" => "w = v(in)".into(),
            "outputs" => "d = S1".into(),
            "comparators" => "u = v(in) > 1".into(),
            "script" => "fn control(m, p) { 0.5 }".into(),
            "t_sample" | "t_offset" | "t_delay" | "t_comparator" => 1e-6.into(),
            _ => 0.5.into(),
        };
        let (_, changes) = edit(&new, &[(&p.key, value)]).unwrap();
        assert_eq!(changes.len(), 1, "{}: {changes:?}", p.key);
    }
    let (off, changes) = edit(&new, &[("controller", "off".into())]).unwrap();
    assert_eq!(changes, ["controller: on → off"]);
    assert!(!controller(&off).unwrap().enabled);
    let (none, changes) = edit(&new, &[("controller", "none".into())]).unwrap();
    assert!(controller(&none).is_none());
    assert_eq!(changes[0], "controller: on → none");
    assert!(changes.contains(&"controller.slope: 100 → –".to_string()));

    for (edits, text) in [
        (vec![("controller.kp", 1.0.into())], "no parameter"),
        (vec![("controller", "on".into())], "not one of"),
        (
            vec![("controller", "pi".into()), ("controller", "pid".into())],
            "twice",
        ),
        (
            vec![
                ("controller", "pi".into()),
                ("controller.a b", EditValue::Number(1.0)),
            ],
            "letters",
        ),
        (
            vec![("controller", "pi".into()), ("controller.x", "a".into())],
            "needs a number",
        ),
        // A controller that cannot run is refused with its reason and line.
        (
            vec![
                ("controller", "pi".into()),
                (
                    "controller.script",
                    "fn control(m, p) {\n  let x = ;\n}".into(),
                ),
            ],
            "line 2",
        ),
        (
            vec![
                ("controller", "pi".into()),
                ("controller.outputs", "duty = S1 + S7".into()),
            ],
            "S7",
        ),
        (
            vec![
                ("controller", "pi".into()),
                ("controller.inputs", "v_out = v(aus)".into()),
            ],
            "aus",
        ),
        (
            vec![
                ("controller", "pi".into()),
                ("controller.t_offset", 1.0.into()),
            ],
            "t_offset",
        ),
    ] {
        let e = edit(&doc, &edits).unwrap_err();
        assert!(e.contains(text), "{text}: {e}");
    }
}

#[test]
fn a_controller_that_was_broken_before_can_be_edited() {
    let mut doc = project();
    let s = schematic();
    let Study::Circuit { analysis, .. } = &mut doc.project.study else {
        panic!("own circuit");
    };
    let mut c = pi(&s);
    c.script = "fn control(m, p) { let x = ; }".into();
    analysis.controller = Some(c);
    edit(&doc, &[("controller.kp", 0.1.into())]).unwrap();
    edit(&doc, &[("controller", "off".into())]).unwrap();
    edit(&doc, &[("t_stop", 5e-5.into())]).unwrap();
    let e = edit(
        &doc,
        &[("controller.script", "fn control(m, p) { let y = ; }".into())],
    );
    assert!(e.unwrap_err().contains("line 1"));
    // Two faults: one can be repaired without the other, and no new one comes in.
    let Study::Circuit { analysis, .. } = &mut doc.project.study else {
        panic!("own circuit");
    };
    analysis.controller.as_mut().unwrap().inputs[0].signal = "v(gone)".into();
    let good = ("controller.script", "fn control(m, p) { 0.5 }".into());
    edit(&doc, std::slice::from_ref(&good)).unwrap();
    let e = edit(&doc, &[good, ("controller.outputs", "duty = S9".into())]);
    assert!(e.unwrap_err().contains("S9"));
    let Study::Circuit { analysis, .. } = &mut doc.project.study else {
        panic!("own circuit");
    };
    analysis.controller.as_mut().unwrap().inputs[0].signal = "v(out)".into();
    let (fixed, _) = edit(
        &doc,
        &[("controller.script", "fn control(m, p) { 0.5 }".into())],
    )
    .unwrap();
    controller(&fixed).unwrap().check(&s).unwrap();
}

/// A fault of one connection hides no other fault (review finding): one that an edit adds is
/// refused, and repairing the first one afterwards is not refused because of the second.
#[test]
fn a_broken_connection_hides_no_fault_of_the_loop() {
    let with = |change: &dyn Fn(&mut CircuitController)| {
        let mut doc = project();
        let mut c = pi(&schematic());
        c.inputs[0].signal = "v(gone)".into();
        change(&mut c);
        let Study::Circuit { analysis, .. } = &mut doc.project.study else {
            panic!("own circuit");
        };
        analysis.controller = Some(c);
        doc
    };
    let doc = with(&|_| {});
    for (key, value, message) in [
        ("controller.t_offset", 1.0.into(), "t_offset"),
        ("controller.t_delay", 1.0.into(), "t_delay"),
        (
            "controller.outputs",
            "a = S1, b = S1".into(),
            "S1 is set twice",
        ),
    ] {
        let e = edit(&doc, &[(key, value)]).expect_err(message);
        assert!(e.contains(message), "{e}");
    }
    let inputs = ("controller.inputs", "v_out = v(out)".into());
    for doc in [
        with(&|c| c.t_offset = 1.0),
        with(&|c| c.t_delay = Some(1.0)),
        with(&|c| {
            c.t_offset = 1.0;
            c.t_delay = Some(1.0);
        }),
        with(&|c| {
            let mut second = c.outputs[0].clone();
            second.name = "second".into();
            c.outputs.push(second);
        }),
    ] {
        edit(&doc, std::slice::from_ref(&inputs)).unwrap();
    }
}

#[test]
fn a_switch_may_have_a_plus_in_its_name() {
    let mut doc = project();
    let Study::Circuit { schematic: s, .. } = &mut doc.project.study else {
        panic!("own circuit");
    };
    for (old, new) in [("S1", "P_a+"), ("S2", "P_a-")] {
        let x = s.symbols.iter_mut().find(|x| x.name == old).unwrap();
        x.name = new.into();
    }
    for (text, gates) in [
        ("duty = P_a+ + P_a-", vec!["P_a+", "P_a-"]),
        ("duty = P_a+", vec!["P_a+"]),
    ] {
        let (new, _) = edit(
            &doc,
            &[
                ("controller", "pi".into()),
                ("controller.outputs", text.into()),
            ],
        )
        .unwrap();
        assert_eq!(controller(&new).unwrap().outputs[0].gates, gates);
    }
    let (tight, _) = edit(
        &project(),
        &[
            ("controller", "pi".into()),
            ("controller.outputs", "duty = S1+S2".into()),
        ],
    )
    .unwrap();
    assert_eq!(controller(&tight).unwrap().outputs[0].gates, ["S1", "S2"]);
}

/// `v13_boost.jouleon` is the boost example as release 3.5.0 has it.
#[test]
fn a_stored_v13_file_opens_and_is_written_in_the_current_version() {
    let text = include_str!("data/v13_boost.jouleon");
    let current = text.replacen("\"format_version\": 13,", "\"format_version\": 24,", 1);
    assert_ne!(current, text);
    let doc = ProjectDocument::from_json(text).unwrap();
    assert_eq!(doc.to_json().unwrap(), current);
}

#[test]
fn the_difference_of_two_scripts_shows_the_changed_lines() {
    let s = schematic();
    let text = |script: &str| {
        let mut doc = project();
        let Study::Circuit { analysis, .. } = &mut doc.project.study else {
            panic!("own circuit");
        };
        let mut c = pi(&s);
        c.script = script.into();
        analysis.controller = Some(c);
        doc.to_json().unwrap()
    };
    let changes = |a: &str, b: &str| {
        let kind = jouleon_io::workspace::WorkspaceFileKind::Project;
        let d = jouleon_io::workspace::diff_files(kind, &text(a), &text(b)).unwrap();
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].path.ends_with("script"), "{d:?}");
        (d[0].old.clone(), d[0].new.clone())
    };
    let base = "// A long first line that is the same on both sides of the comparison, as usual\n\
                fn control(m, p) {\n    0.5\n}\n";
    let (old, new) = changes(base, &base.replace("0.5", "0.25"));
    assert_eq!(old.as_deref(), Some("line 3: 0.5"));
    assert_eq!(new.as_deref(), Some("line 3: 0.25"));
    let (old, new) = changes(
        base,
        &base.replace("    0.5\n", "    let a = 1;\n    0.5\n"),
    );
    assert_eq!(old.as_deref(), Some("–"));
    assert_eq!(new.as_deref(), Some("line 3: let a = 1;"));
}

/// The project with `controller`.
fn document(controller: Option<CircuitController>) -> ProjectDocument {
    let mut doc = project();
    if let Study::Circuit { analysis, .. } = &mut doc.project.study {
        analysis.controller = controller;
    }
    doc
}

/// New gains keep a controller that takes them, with everything the user made of it; `pid` puts in a
/// fresh one. A controller of the other form changes its script and keeps the rest, an own
/// script without the parameters is not replaced silently.
#[test]
fn new_gains_keep_the_controller_of_the_user() {
    let mut doc = document(None);
    let gains: [(&str, EditValue); 5] = [
        ("controller", "tune_pid".into()),
        ("controller.kp", 0.0025.into()),
        ("controller.ki", 63.0.into()),
        ("controller.kd", 6e-7.into()),
        ("controller.t_f", 2.5e-6.into()),
    ];
    // Without a controller it is the ready-made one.
    let (fresh, _) = edit(&doc, &gains).unwrap();
    let (same, _) = edit(
        &doc,
        &[&[("controller", "pid".into())], &gains[1..]].concat(),
    )
    .unwrap();
    assert_eq!(controller(&fresh), controller(&same));

    // An edited one stays, but is switched on.
    let mut own = new_controller(&schematic(), ControllerTemplate::Pid);
    own.enabled = false;
    own.t_sample = Some(1e-5);
    own.t_delay = Some(2e-6);
    own.script = format!("// mine\n{}", own.script);
    own.outputs[0].initial = Some(0.25);
    own.parameters.push(ControllerParameter {
        name: "d_start".into(),
        value: 0.25,
    });
    set(&mut own, "d_max", 0.5);
    doc = document(Some(own.clone()));
    let (tuned, _) = edit(&doc, &gains).unwrap();
    let mut expected = own.clone();
    expected.enabled = true;
    for (name, x) in [("kp", 0.0025), ("ki", 63.0), ("kd", 6e-7), ("t_f", 2.5e-6)] {
        set(&mut expected, name, x);
    }
    assert_eq!(controller(&tuned), Some(&expected));

    // PI gains do not fit into an own PID script: its derivative part would stay.
    let pi_gains: [(&str, EditValue); 3] = [
        ("controller", "tune_pi".into()),
        ("controller.kp", 0.001.into()),
        ("controller.ki", 10.0.into()),
    ];
    let e = edit(&doc, &pi_gains).unwrap_err();
    assert!(
        e.contains("own script") && e.contains("controller = pi"),
        "{e}"
    );

    // The ready-made script changes its form; connections, timing and own numbers stay.
    own.script = ControllerTemplate::Pid.script().into();
    doc = document(Some(own.clone()));
    let (pi, _) = edit(&doc, &pi_gains).unwrap();
    let c = controller(&pi).unwrap();
    assert_eq!(c.script, ControllerTemplate::Pi.script());
    assert_eq!((c.t_sample, c.t_delay), (own.t_sample, own.t_delay));
    assert_eq!((&c.inputs, &c.outputs), (&own.inputs, &own.outputs));
    let names: Vec<&str> = c.parameters.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["v_ref", "kp", "ki", "d_max", "d_start"]);
    let (pid, _) = edit(&pi, &gains).unwrap();
    let c = controller(&pid).unwrap();
    assert_eq!(c.script, ControllerTemplate::Pid.script());
    assert_eq!(c.parameters.len(), 7);
}
