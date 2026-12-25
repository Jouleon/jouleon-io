//! Format version 15: the inductor of every topology with a plain filter inductor
//! (jouleon/jouleon#398) and the output capacitor's RMS current and ESR loss
//! (jouleon/jouleon#399).
//!
//! `tests/data/v14_boost.jouleon` is the boost of the get-started guide as release 3.9.0 stored
//! it: 400 V to 850 V, 11.76 A, 5 A ripple, 100 kHz, C_out = 7.5 µF.

use jouleon_core::circuit::Control;
use jouleon_core::losses::Excitation;
use jouleon_io::{
    apply_edits, evaluate_document, evaluate_magnetics_design, evaluate_mission,
    magnetics_design_inputs, set_parameter, sweep_project, template_default_project, Edit,
    EditValue, IoError, Project, ProjectDocument, ProjectLoadProfile, ProjectParameter,
    ProjectResult, ProjectSweep, ProjectSweepAxis, SimulationMode, SweepRange, SweepTarget,
    TemplateTopology, INDUCTOR_DEVICE,
};
use jouleon_library::Library;
use serde_json::{json, Value};

const V14_BOOST: &str = include_str!("data/v14_boost.jouleon");

/// The guide's inductor: E core of 800 mm², 50 turns, 8.6 mm gap, 424 µH.
fn inductor() -> Value {
    json!({
        "l": 424e-6, "v_e": 1.6e-4, "a_e": 8e-4, "turns": 50,
        "core": { "type": "library", "material": "example-ferrite" },
        "winding": { "r_dc_20": 0.02, "alpha_t": 0.0 },
        "thermal": { "r_th": 2.0, "reference": "ambient" }
    })
}

fn with(text: &str, f: impl FnOnce(&mut Value)) -> ProjectDocument {
    let mut v: Value = serde_json::from_str(text).unwrap();
    v["format_version"] = 15.into();
    f(&mut v);
    ProjectDocument::from_json(&v.to_string()).unwrap()
}

fn result(text: &str, f: impl FnOnce(&mut Value)) -> ProjectResult {
    evaluate_document(&with(text, f)).unwrap()
}

fn close(a: f64, b: f64, rel: f64) {
    assert!((a - b).abs() <= rel * b.abs(), "{a} vs {b}");
}

#[test]
fn a_stored_v14_file_opens_and_is_written_as_version_15() {
    let current = V14_BOOST.replacen("\"format_version\": 14,", "\"format_version\": 15,", 1);
    assert_ne!(current, V14_BOOST);
    let doc = ProjectDocument::from_json(V14_BOOST).unwrap();
    assert_eq!(doc.to_json().unwrap(), current);
    assert!(doc.project.study.inductor().is_none());
    assert!(doc.project.simulation.esr.is_none());
}

#[test]
fn version_15_keys_are_rejected_in_older_versions() {
    for what in ["study.inductor", "simulation.esr"] {
        let mut v: Value = serde_json::from_str(V14_BOOST).unwrap();
        if what == "simulation.esr" {
            v["simulation"]["esr"] = json!(0.01);
        } else {
            v["study"]["inductor"] = inductor();
        }
        let e = Project::from_json(&v.to_string()).unwrap_err().to_string();
        assert!(e.contains(what) && e.contains("added in version 15"), "{e}");
        v["format_version"] = 15.into();
        let p = Project::from_json(&v.to_string()).unwrap();
        // Lossless round trip.
        assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
    }
}

/// jouleon/jouleon#398: the boost is calculated with its own inductor, without a buck project,
/// and the efficiency contains it. The winding loss is a hand value: R = 20 mΩ (no temperature
/// dependence, no AC factor) times I_rms² = I_L² + ΔI²/12, I_L = I_out·V_out/V_in.
#[test]
fn the_boost_inductor_counts_in_the_loss_balance() {
    let without = result(V14_BOOST, |_| {});
    let r = result(V14_BOOST, |v| v["study"]["inductor"] = inductor());
    let l = r.inductor.as_ref().unwrap();
    let i_l: f64 = 11.76 * 850.0 / 400.0;
    close(l.p_winding, 0.02 * (i_l * i_l + 25.0 / 12.0), 1e-9);
    assert!(l.p_core > 0.0);
    // T = T_a + R_th·P with the constant winding resistance; the core loss is given.
    close(l.t_winding, 40.0 + 2.0 * (l.p_core + l.p_winding), 1e-6);
    close(
        r.total_loss,
        without.total_loss + l.p_core + l.p_winding,
        1e-12,
    );
    let p_out = 850.0 * 11.76;
    close(r.efficiency.unwrap(), p_out / (p_out + r.total_loss), 1e-12);
    // The semiconductors do not see the inductor.
    assert_eq!(r.devices, without.devices);
}

/// jouleon/jouleon#399: closed form of the synchronous boost: −I_out during D·T, I_L ± ΔI/2
/// minus I_out during the rest.
#[test]
fn the_capacitor_of_the_boost_matches_the_closed_form_in_every_mode() {
    let (v_in, v_out, i_out, di): (f64, f64, f64, f64) = (400.0, 850.0, 11.76, 5.0);
    let d = 1.0 - v_in / v_out;
    let i_l = i_out / (1.0 - d);
    let i_rms = (d * i_out.powi(2) + (1.0 - d) * ((i_l - i_out).powi(2) + di * di / 12.0)).sqrt();
    let esr = 0.05;
    for mode in ["analytic", "shooting", "switching"] {
        let set = |v: &mut Value, esr: Option<f64>| {
            // The simulating modes have no shared heat sink.
            v["thermal"] = json!({ "type": "per_device", "t_ambient": 40.0, "devices": [
                { "part": "high_side", "r_case_ambient": 1.0 },
                { "part": "low_side", "r_case_ambient": 1.0 }
            ] });
            v["simulation"]["mode"] = json!(mode);
            if let Some(x) = esr {
                v["simulation"]["esr"] = json!(x);
            }
        };
        let r0 = result(V14_BOOST, |v| set(v, None));
        let r = result(V14_BOOST, |v| set(v, Some(esr)));
        let c = r.capacitor.unwrap();
        // The simulated circuit has on-resistances, dead time and output ripple: 1 %.
        let tol = if mode == "analytic" { 1e-9 } else { 1e-2 };
        close(c.i_rms, i_rms, tol);
        close(c.p_esr, esr * i_rms * i_rms, 2.0 * tol);
        close(r.total_loss, r0.total_loss + c.p_esr, 1e-9);
        assert!(r.efficiency < r0.efficiency, "{mode}");
        let c0 = r0.capacitor.unwrap();
        assert_eq!((c0.i_rms, c0.p_esr), (c.i_rms, 0.0), "{mode}");
        // The capacitive ripple is I_out·D·T/C; the ESR adds at most ESR·(I_L + ΔI/2).
        let dv = i_out * d / 100e3 / 7.5e-6;
        close(
            c0.v_ripple.unwrap(),
            dv,
            if tol < 1e-3 { 1e-9 } else { 0.03 },
        );
        let more = c.v_ripple.unwrap() - c0.v_ripple.unwrap();
        assert!(
            more > 0.0 && more <= 1.01 * esr * (i_l + di / 2.0),
            "{mode}: {more}"
        );
    }
}

#[test]
fn every_topology_with_a_filter_inductor_takes_it_in_every_mode() {
    for t in [
        TemplateTopology::Buck,
        TemplateTopology::HalfBridge,
        TemplateTopology::Boost,
        TemplateTopology::FullBridge,
        TemplateTopology::PushPull,
    ] {
        let mut doc: ProjectDocument = template_default_project(t).into();
        let base = evaluate_document(&doc).unwrap();
        let l = serde_json::from_value(inductor()).unwrap();
        *doc.project.study.inductor_slot().unwrap() = Some(l);
        doc.project.simulation.esr = Some(1e-3);
        let r = evaluate_document(&doc).unwrap();
        let (x, c) = (r.inductor.as_ref().unwrap(), r.capacitor.unwrap());
        let sum = base.total_loss + x.p_core + x.p_winding + c.p_esr;
        close(r.total_loss, sum, 1e-9);
        assert!(c.p_esr > 0.0 && r.efficiency < base.efficiency, "{t}");

        doc.project.simulation.mode = SimulationMode::Shooting;
        doc.project.simulation.c_out = Some(200e-6);
        let s = evaluate_document(&doc).unwrap_or_else(|e| panic!("{t}: {e}"));
        let y = s.inductor.as_ref().unwrap();
        // Simulated against analytic waveform: the winding carries the same current.
        close(y.p_winding, x.p_winding, 0.05);
        close(y.p_core, x.p_core, 0.05);
        close(s.capacitor.unwrap().i_rms, c.i_rms, 0.05);
    }
}

#[test]
fn topologies_without_a_filter_inductor_have_no_place_for_it() {
    for t in [
        TemplateTopology::B6,
        TemplateTopology::Dab,
        TemplateTopology::Flyback,
        TemplateTopology::Cllc,
    ] {
        let mut doc: ProjectDocument = template_default_project(t).into();
        assert!(doc.project.study.inductor_slot().is_none(), "{t}");
        assert!(evaluate_document(&doc).unwrap().inductor.is_none(), "{t}");
        assert!(matches!(
            jouleon_io::study_inductor_waveform(&doc.project),
            Err(IoError::Invalid(_))
        ));
        assert!(matches!(
            magnetics_design_inputs(&doc.project),
            Err(IoError::Invalid(_))
        ));
        let e = set_parameter(&mut doc.project, ProjectParameter::Turns, 20.0);
        assert!(e.unwrap_err().to_string().contains("inductor"), "{t}");
    }
    // The flyback has an output capacitor all the same.
    let doc: ProjectDocument = template_default_project(TemplateTopology::Flyback).into();
    let r = evaluate_document(&doc).unwrap();
    assert!(r.capacitor.unwrap().i_rms > 0.0);
}

#[test]
fn a_negative_or_non_finite_esr_is_an_error() {
    for bad in [-1e-3, f64::NAN] {
        let mut doc = ProjectDocument::from_json(V14_BOOST).unwrap();
        doc.project.simulation.esr = Some(bad);
        assert!(evaluate_document(&doc).is_err(), "{bad}");
        assert!(doc.project.simulation.validate().is_err(), "{bad}");
    }
}

/// `loss:capacitor` is a sweep output as soon as an ESR is set, also where the ripple is 0.
#[test]
fn the_esr_loss_is_a_sweep_output() {
    let mut doc = ProjectDocument::from_json(V14_BOOST).unwrap();
    let sweep = ProjectSweep {
        axes: vec![ProjectSweepAxis {
            target: SweepTarget::Project(ProjectParameter::LoadCurrent),
            range: SweepRange::Values(vec![0.0, 11.76]),
        }],
        outputs: Vec::new(),
    };
    doc.project.simulation.esr = None;
    let r = sweep_project(&doc, &sweep, &mut |_| Control::Continue).unwrap();
    assert!(r.output("loss:capacitor").is_none());
    doc.project.simulation.esr = Some(5e-3);
    let r = sweep_project(&doc, &sweep, &mut |_| Control::Continue).unwrap();
    let k = r.output("loss:capacitor").unwrap();
    assert_eq!(r.outputs[k].unit, "W");
    for p in &r.points {
        assert!(p.values[k].unwrap() > 0.0);
    }
}

/// The boost inductor is a device of the mission that ends at the temperature of mode 1.
#[test]
fn the_boost_inductor_is_in_the_mission() {
    let mut doc = with(V14_BOOST, |v| {
        v["study"]["inductor"] = inductor();
        v["study"]["inductor"]["thermal"]["c_th"] = json!(0.05);
    });
    let steady = evaluate_document(&doc).unwrap();
    let profile: ProjectLoadProfile = serde_json::from_value(json!({
        "channels": ["load_current"], "time": [0.0, 2.0], "values": [[11.76], [11.76]],
        "h_max": 0.01
    }))
    .unwrap();
    doc.project.load_profile = Some(profile);
    let m = evaluate_mission(&doc).unwrap();
    let k = m.devices.iter().position(|d| d == INDUCTOR_DEVICE).unwrap();
    // τ = 2 K/W · 0.05 J/K = 0.1 s: after 20 τ the start is forgotten.
    let t = *m.result.t_j[k].last().unwrap();
    let t_1 = steady.inductor.unwrap().t_winding;
    assert!((t - t_1).abs() < 0.05, "{t} vs {t_1}");
}

/// jouleon/jouleon-io#16: `c_out` can be edited for every template with an output capacitor.
#[test]
fn output_capacitor_and_esr_are_edited_like_other_parameters() {
    for t in [
        TemplateTopology::Buck,
        TemplateTopology::HalfBridge,
        TemplateTopology::Boost,
        TemplateTopology::FullBridge,
        TemplateTopology::Flyback,
        TemplateTopology::PushPull,
    ] {
        let doc: ProjectDocument = template_default_project(t).into();
        let edits = [
            Edit::new("c_out", EditValue::Number(33e-6)),
            Edit::new("esr", EditValue::Number(4e-3)),
        ];
        let new = apply_edits(&doc, &edits, &Library::default())
            .unwrap_or_else(|e| panic!("{t}: {e}"))
            .document;
        assert_eq!(new.project.simulation.c_out, Some(33e-6), "{t}");
        assert_eq!(new.project.simulation.esr, Some(4e-3), "{t}");
    }
    let doc: ProjectDocument = template_default_project(TemplateTopology::B6).into();
    let edit = [Edit::new("esr", EditValue::Number(4e-3))];
    assert!(apply_edits(&doc, &edit, &Library::default()).is_err());
}

/// The magnetics designer works on the boost's own current: I_L = I_out·V_out/V_in, the low
/// side's duty 1 − V_in/V_out and the ripple of the project (before, only a buck study could be
/// designed).
#[test]
fn the_boost_inductor_can_be_designed() {
    let doc = with(V14_BOOST, |v| {
        v["study"]["inductor"] = inductor();
        v["study"]["inductor"]["design"] = json!({
            "core": "example-ee-core", "gap": 1.33e-3, "fringing": true,
            "conductor": { "type": "round", "d": 2.1e-3, "d_outer": 2.2e-3 }
        });
    });
    let (_, excitation, t_a) = magnetics_design_inputs(&doc.project).unwrap();
    let Excitation::Triangle {
        f,
        i_dc,
        delta_i,
        duty,
    } = excitation
    else {
        panic!("{excitation:?}")
    };
    assert_eq!((f, t_a), (100e3, 40.0));
    close(delta_i, 5.0, 1e-12);
    close(i_dc, 11.76 * 850.0 / 400.0, 1e-12);
    close(duty, 1.0 - 400.0 / 850.0, 1e-12);
    let d = evaluate_magnetics_design(&doc).unwrap();
    close(d.i_peak, 11.76 * 850.0 / 400.0 + 2.5, 1e-12);
}
