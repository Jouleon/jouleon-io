//! Editing by (parameter, value) pairs (`jouleon_io::apply_edits`, jouleon/jouleon#380): every
//! listed parameter can be set and read back, the result is the file that the same fields
//! written by hand give, and wrong input changes nothing.

use jouleon_io::{
    apply_edits, changed_parameters, editable_parameters, find_parameter, new_circuit_project,
    new_project, AppliedEdit, Edit, EditValue, PartKind, Project, ProjectDocument, SimulationMode,
    Study, TemplateTopology, ThermalSetup, MAX_EDITS,
};
use jouleon_library::Library;
use serde_json::{json, Value};

fn document(topology: TemplateTopology) -> ProjectDocument {
    jouleon_io::template_default_project(topology).into()
}

fn apply(
    doc: &ProjectDocument,
    edits: &[(&str, EditValue)],
) -> Result<(ProjectDocument, Vec<AppliedEdit>), String> {
    let edits: Vec<Edit> = edits
        .iter()
        .map(|(k, v)| Edit::new(*k, v.clone()))
        .collect();
    apply_edits(doc, &edits, &Library::default())
        .map(|o| (o.document, o.changes))
        .map_err(|e| e.to_string())
}

fn num(x: f64) -> EditValue {
    EditValue::Number(x)
}

fn text(s: &str) -> EditValue {
    EditValue::Text(s.into())
}

fn file(doc: &ProjectDocument) -> Value {
    serde_json::from_str(&doc.to_json().unwrap()).unwrap()
}

fn example(name: &str) -> ProjectDocument {
    let path = format!(
        "{}/tests/shared/examples/projects/{name}.jouleon",
        env!("CARGO_MANIFEST_DIR")
    );
    ProjectDocument::from_json(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn circuit() -> ProjectDocument {
    let path = format!(
        "{}/tests/data/v12_circuit_sweep.jouleon",
        env!("CARGO_MANIFEST_DIR")
    );
    ProjectDocument::from_json(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The file after the edits equals the file with the same keys written by hand.
#[test]
fn edits_give_the_file_written_by_hand() {
    let doc = document(TemplateTopology::Buck);
    let mut by_hand = file(&doc);
    by_hand["study"]["operating_point"]["f_sw"] = json!(400e3);
    by_hand["study"]["operating_point"]["i_out"] = json!(25.0);
    by_hand["thermal"]["t_ambient"] = json!(55.0);
    by_hand["thermal"]["devices"][0]["r_case_ambient"] = json!(1.5);
    by_hand["thermal"]["devices"][1]["r_case_ambient"] = json!(1.5);
    by_hand["simulation"]["mode"] = json!("shooting");
    by_hand["simulation"]["c_out"] = json!(100e-6);
    by_hand["name"] = json!("Variante B");
    let gan = jouleon_library::builtin()
        .into_iter()
        .find(|s| s.id != "example-si-100v")
        .unwrap()
        .id;
    by_hand["parts"][0]["library_id"] = json!(gan);

    let (new, changes) = apply(
        &doc,
        &[
            ("f_sw", num(400e3)),
            ("i_out", num(25.0)),
            ("t_ambient", num(55.0)),
            ("r_case_ambient", num(1.5)),
            ("high_side", text(&gan)),
            ("mode", text("shooting")),
            ("c_out", num(100e-6)),
            ("name", text("Variante B")),
        ],
    )
    .unwrap();
    assert_eq!(file(&new), by_hand);
    let shown: Vec<String> = changes.iter().map(ToString::to_string).collect();
    assert_eq!(
        shown,
        [
            "name: Buck 48→12 V, 20 A → Variante B".to_string(),
            "i_out: 20 A → 25 A".into(),
            "f_sw: 200 kHz → 400 kHz".into(),
            format!("high_side: example-si-100v → {gan}"),
            "mode: analytic → shooting".into(),
            "c_out: – → 100 µF".into(),
            "t_ambient: 40 °C → 55 °C".into(),
            "r_case_ambient: 2 K/W → 1.5 K/W".into(),
        ]
    );
}

#[test]
fn a_dimensionless_value_is_shown_without_prefix() {
    let (_, c) = apply(&document(TemplateTopology::B6), &[("m", num(0.65))]).unwrap();
    let shown = c[0].to_string();
    assert!(
        shown.starts_with("m: 0.") && shown.ends_with(" → 0.65"),
        "{shown}"
    );
}

/// Going back to the old values gives the old file.
#[test]
fn the_old_values_undo_the_change() {
    let doc = document(TemplateTopology::Buck);
    let edits = [("v_in", num(36.0)), ("i_out", num(5.0))];
    let (new, changes) = apply(&doc, &edits).unwrap();
    let back: Vec<(&str, EditValue)> = changes
        .iter()
        .map(|c| (c.parameter.as_str(), c.old.clone().unwrap()))
        .collect();
    assert_eq!(file(&apply(&new, &back).unwrap().0), file(&doc));
}

/// Every parameter that is listed for a project can be set to a new value, and only it changes.
#[test]
fn every_listed_parameter_can_be_set() {
    let mut docs: Vec<ProjectDocument> = TemplateTopology::ALL.map(document).into();
    docs.extend([
        example("buck-inductor"),
        example("buck-inductor-design"),
        example("user-component"),
        circuit(),
    ]);
    for doc in &docs {
        let name = &doc.project.name;
        for p in editable_parameters(&doc.project) {
            if p.key == "controller" {
                continue; // brings its own values with it: tests/controller.rs
            }
            let value = match &p.value {
                Some(EditValue::Text(old)) if !p.choices.is_empty() => {
                    text(p.choices.iter().find(|c| *c != old).unwrap())
                }
                Some(EditValue::Text(_)) if p.is_part => continue,
                Some(EditValue::Text(old)) => text(&format!("{old} neu")),
                Some(EditValue::Number(x)) if p.key == "turns" => num(x + 1.0),
                Some(EditValue::Number(x)) => num(x * 0.5 + 0.01),
                None => num(0.123),
            };
            let (new, changes) = apply(doc, &[(&p.key, value.clone())])
                .unwrap_or_else(|e| panic!("{name}: {}: {e}", p.key));
            let own = changes
                .iter()
                .find(|c| c.parameter == p.key)
                .unwrap_or_else(|| panic!("{name}: {} did not change", p.key));
            assert_eq!(own.old, p.value, "{name}: {}", p.key);
            assert_eq!(own.new, Some(value), "{name}: {}", p.key);
            let exclusive = ["i_ripple", "l"].contains(&p.key.as_str());
            // These switch the temperatures over time on.
            let switch = ["t_j_start", "t_j_update_interval", "c_sink"].contains(&p.key.as_str())
                && changes[0].parameter == "junction_over_time"
                && changes.len() == 2;
            assert!(
                changes.len() == 1 || exclusive || switch,
                "{name}: {} changed {changes:?}",
                p.key
            );
            let again = ProjectDocument::from_json(&new.to_json().unwrap()).unwrap();
            assert_eq!(again, new, "{name}: {}", p.key);
        }
    }
}

/// Giving the inductance of a buck clears the ripple, and the report says so.
#[test]
fn side_effects_are_reported() {
    let doc = document(TemplateTopology::Buck);
    let (new, changes) = apply(&doc, &[("L", num(10e-6))]).unwrap();
    let Study::Buck {
        operating_point, ..
    } = &new.project.study
    else {
        panic!()
    };
    assert_eq!(
        (operating_point.l, operating_point.i_ripple),
        (Some(10e-6), None)
    );
    let shown: Vec<String> = changes.iter().map(ToString::to_string).collect();
    assert_eq!(shown, ["i_ripple: 4 A → –", "l: – → 10 µH"]);
    let e = apply(&doc, &[("l", num(1e-6)), ("i_ripple", num(1.0))]).unwrap_err();
    assert!(e.contains("not both"), "{e}");
}

#[test]
fn names_are_matched_like_people_write_them() {
    let buck = document(TemplateTopology::Buck);
    for (name, key) in [
        ("V_in", "v_in"),
        ("Vin", "v_in"),
        ("fsw", "f_sw"),
        ("switching_frequency", "f_sw"),
        ("Switching frequency", "f_sw"),
        ("load_current", "i_out"),
        ("ΔI_L", "i_ripple"),
        ("T_amb", "t_ambient"),
        ("Low side", "low_side"),
    ] {
        let value = if key == "low_side" {
            text("example-sic-1200v")
        } else {
            num(1.25)
        };
        let (_, c) = apply(&buck, &[(name, value)]).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(c[0].parameter, key, "{name}");
    }
    let e = apply(&buck, &[("cos_phi", num(1.0))]).unwrap_err();
    assert!(
        e.contains("no parameter \"cos_phi\"") && e.contains("f_sw"),
        "{e}"
    );
}

/// A role with several positions changes as a whole or at one position.
#[test]
fn roles_and_devices_change_together_or_alone() {
    let dab = document(TemplateTopology::Dab);
    let (one, c) = apply(&dab, &[("primary.a_upper", text("example-gan-650v"))]).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].parameter, "primary.a_upper");
    let keys = |p: &Project| -> Vec<String> {
        editable_parameters(p).into_iter().map(|p| p.key).collect()
    };
    assert!(keys(&dab.project).contains(&"primary".into()));
    assert!(keys(&one.project).contains(&"primary.b_lower".into()));
    let (all, c) = apply(&one, &[("primary", text("example-gan-650v"))]).unwrap();
    assert_eq!(c.len(), 3, "{c:?}");
    assert!(keys(&all.project).contains(&"primary".into()));

    let (_, c) = apply(&dab, &[("r_case_ambient", num(1.0))]).unwrap();
    assert_eq!(c.len(), 1);
    let (new, c) = apply(&dab, &[("r_case_ambient.primary_a_upper", num(1.0))]).unwrap();
    assert_eq!(c[0].parameter, "r_case_ambient.primary_a_upper");
    let ThermalSetup::PerDevice { devices, .. } = &new.project.thermal else {
        panic!()
    };
    assert_eq!(
        devices.iter().filter(|d| d.r_case_ambient == 1.0).count(),
        1
    );
}

/// The device class follows the part where the role allows it, and is refused elsewhere.
#[test]
fn a_part_must_fit_its_position() {
    let boost = document(TemplateTopology::Boost);
    let (new, _) = apply(&boost, &[("high_side", text("example-igbt-1200v"))]).unwrap();
    assert_eq!(new.project.part("high_side").unwrap().kind, PartKind::Diode);
    let e = apply(&boost, &[("low_side", text("example-igbt-1200v"))]).unwrap_err();
    assert!(e.contains("does not fit"), "{e}");
    let e = apply(&boost, &[("low_side", text("IRF0000"))]).unwrap_err();
    assert!(e.contains("no part \"IRF0000\""), "{e}");
}

/// Another part brings its own junction-to-case resistance: T_j - T_sink = P·(R_th,jc + R_th,cs)
/// with the library's sum of the new part (0.3 K/W), not the value given for the old one.
#[test]
fn another_part_brings_its_own_junction_resistance() {
    let r_jc = |id: &str| -> f64 {
        let igbts = jouleon_library::builtin_igbts();
        let r = igbts.iter().find(|r| r.id == id).unwrap();
        r.igbt.z_th_jc.elements.iter().map(|e| e.r).sum()
    };
    let new_part = "example-igbt-1200v-100a";
    let stored =
        ProjectDocument::from_json(include_str!("data/v3_b6_shared_heatsink.jouleon")).unwrap();
    for doc in [document(TemplateTopology::B6), stored.clone()] {
        let (new, _) = apply(&doc, &[("igbts", text(new_part))]).unwrap();
        let r = jouleon_io::evaluate(&new.project).unwrap();
        let d = r.devices.iter().find(|d| d.part == "igbt_a_upper").unwrap();
        let expected = d.total() * (r_jc(new_part) + 0.05);
        let rise = d.t_j - r.t_sink.unwrap();
        assert!(
            (rise - expected).abs() < 1e-6 * expected,
            "{rise} {expected}"
        );
    }
    // The stored project gave 0.2 K/W for every IGBT: that is gone, and the changes say so. The
    // diodes keep theirs.
    let (new, changes) = apply(&stored, &[("igbts", text(new_part))]).unwrap();
    let gone: Vec<_> = changes.iter().filter(|c| c.symbol == "R_th,jc").collect();
    assert_eq!(gone.len(), 6);
    assert_eq!(gone[0].to_string(), "r_th_jc.igbt_a_upper: 0.2 K/W → –");
    let ThermalSetup::SharedHeatsink { devices, .. } = &new.project.thermal else {
        panic!("shared heat sink");
    };
    for d in devices {
        assert_eq!(
            d.junction_case.is_none(),
            d.part.starts_with("igbt"),
            "{}",
            d.part
        );
    }
    let undo = changed_parameters(&new.project, &stored.project);
    assert_eq!(undo.iter().filter(|c| c.symbol == "R_th,jc").count(), 6);
    // The same part again is no change.
    let same = [("igbts", text("example-igbt-1200v"))];
    assert_eq!(apply(&stored, &same).unwrap(), (stored, vec![]));
}

/// The user's own record of a real part counts, not the built-in one with the same part number;
/// a project that already uses the built-in part keeps it.
#[test]
fn an_own_record_of_a_builtin_real_part_is_embedded() {
    const ID: &str = "G3R40MT12K";
    let mut own = jouleon_library::find(ID).unwrap();
    own.electrical.r_ds_on_25 *= 2.0;
    let library = Library {
        parts: vec![own.clone()],
        ..Library::default()
    };
    let doc = document(TemplateTopology::Buck);
    let edit = |place: &str| [Edit::new(place, ID)];
    let new = apply_edits(&doc, &edit("low_side"), &library)
        .unwrap()
        .document;
    assert_eq!(new.components.parts, [own]);
    // Without an own record: the built-in part, nothing embedded.
    let builtin = apply_edits(&doc, &edit("low_side"), &Library::default())
        .unwrap()
        .document;
    assert!(builtin.components.parts.is_empty());
    assert_eq!(builtin.project.part("low_side").unwrap().library_id, ID);
    // The low side keeps its values when the high side gets the same part.
    let both = apply_edits(&builtin, &edit("high_side"), &library)
        .unwrap()
        .document;
    assert!(both.components.parts.is_empty());
    assert_eq!(both.project.part("high_side").unwrap().library_id, ID);
}

/// A part of the user's library is embedded, so that the file stays self-contained.
#[test]
fn a_part_of_the_user_library_is_embedded() {
    let library = example("user-component").components;
    let id = library.parts[0].id.clone();
    let doc = document(TemplateTopology::Buck);
    let edit = [Edit::new("low_side", id.as_str())];
    assert!(apply_edits(&doc, &edit, &Library::default()).is_err());
    let new = apply_edits(&doc, &edit, &library).unwrap().document;
    assert_eq!(new.components.parts, library.parts[..1]);
    assert_eq!(new.project.part("low_side").unwrap().library_id, id);
}

#[test]
fn an_own_circuit_changes_by_symbol() {
    let doc = circuit();
    let first = editable_parameters(&doc.project)
        .into_iter()
        .find(|p| p.key.ends_with(".r"))
        .unwrap();
    let symbol = first.key.trim_end_matches(".r");
    let (a, c) = apply(&doc, &[(&first.key, num(0.75))]).unwrap();
    assert_eq!((c[0].unit, c[0].new.clone()), ("Ω", Some(num(0.75))));
    // The bare symbol name means its first parameter.
    assert_eq!(apply(&doc, &[(symbol, num(0.75))]).unwrap().0, a);
}

/// The solver's rules for a symbol value hold when it is written, not only at the calculation.
#[test]
fn a_symbol_value_the_solver_refuses_is_refused() {
    let doc = circuit();
    let key = |end: &str| {
        editable_parameters(&doc.project)
            .into_iter()
            .find(|p| p.key.ends_with(end))
            .unwrap()
            .key
    };
    for (end, x) in [(".r", -5.0), (".r", 0.0), (".c", -1e-6)] {
        let e = apply(&doc, &[(&key(end), num(x))]).unwrap_err();
        assert!(e.contains(&key(end)) && e.contains("> 0"), "{e}");
    }
    let e = apply(&doc, &[("t_j", num(1e9))]).unwrap_err();
    assert!(e.contains("at most 1000 °C"), "{e}");
    // A bad value that is already there does not block the others, and can be repaired.
    let mut bad = doc.clone();
    let Study::Circuit { schematic, .. } = &mut bad.project.study else {
        panic!("own circuit");
    };
    let (r, c) = (key(".r"), key(".c"));
    let name = r.trim_end_matches(".r");
    let s = schematic.symbols.iter_mut().find(|s| s.name == name);
    jouleon_io::schematic::set_symbol_parameter(s.unwrap(), "r", -1.0).unwrap();
    assert!(apply(&bad, &[(&c, num(1e-6))]).is_ok());
    assert!(apply(&bad, &[(&r, num(1.0))]).is_ok());
}

/// A change below the four digits of the short form is still visible.
#[test]
fn a_small_change_is_shown() {
    let doc = document(TemplateTopology::Buck);
    let shown = |k: &str, x: f64| apply(&doc, &[(k, num(x))]).unwrap().1[0].to_string();
    assert_eq!(shown("f_sw", 200_004.0), "f_sw: 200000 Hz → 200004 Hz");
    assert_eq!(shown("f_sw", 4e5), "f_sw: 200 kHz → 400 kHz");
    assert_eq!(
        shown("r_case_ambient", 0.0004),
        "r_case_ambient: 2 K/W → 0.0004 K/W"
    );
}

#[test]
fn wrong_input_is_refused_as_a_whole() {
    let doc = document(TemplateTopology::B6);
    for (edits, part) in [
        (vec![("m", num(1.5))], "m = 1.5 must be at most 1"),
        (
            vec![("v_dc", num(0.0))],
            "v_dc = 0 V must be greater than 0 V",
        ),
        (vec![("v_dc", num(f64::NAN))], "not finite"),
        (vec![("t_ambient", num(-300.0))], "greater than -273.15 °C"),
        (vec![("v_dc", text("800"))], "needs a number in V"),
        (vec![("mode", num(2.0))], "needs a text"),
        (
            vec![("mode", text("schnell"))],
            "not one of analytic, switching, shooting",
        ),
        (vec![("name", text("  "))], "name is empty"),
        (vec![("v_dc", num(1.0)), ("V_dc", num(2.0))], "given twice"),
        (vec![], "give 1 to"),
        (vec![("v_dc", num(1.0)); MAX_EDITS + 1], "give 1 to"),
        (vec![("", num(1.0))], "no parameter"),
        // The first edit is fine, the second is not.
        (vec![("v_dc", num(700.0)), ("m", num(-1.0))], "at least 0"),
    ] {
        let e = apply(&doc, &edits).unwrap_err();
        assert!(e.contains(part), "{edits:?}: {e}");
    }
}

#[test]
fn the_same_value_is_no_change() {
    let doc = document(TemplateTopology::Buck);
    let (new, changes) = apply(&doc, &[("v_in", num(48.0))]).unwrap();
    assert_eq!((new, changes.len()), (doc, 0));
}

#[test]
fn a_new_project_takes_its_values() {
    let o = new_project(
        TemplateTopology::HalfBridge,
        &[Edit::new("v_dc", 400.0), Edit::new("v_out", 200.0)],
        &Library::default(),
    )
    .unwrap();
    assert_eq!(o.changes.len(), 2);
    assert_eq!(o.document.project.simulation.mode, SimulationMode::Analytic);
    assert_eq!(
        jouleon_io::template_value(&o.document.project.study, "v_dc"),
        Some(400.0)
    );
}

/// The wire form of an edit: `{"parameter": …, "value": number or text}`.
#[test]
fn edits_read_from_json() {
    let edits: Vec<Edit> = serde_json::from_value(json!([
        { "parameter": "f_sw", "value": 400000 },
        { "parameter": "mode", "value": "shooting" },
    ]))
    .unwrap();
    assert_eq!(
        edits,
        [Edit::new("f_sw", 400e3), Edit::new("mode", "shooting")]
    );
}

#[test]
fn a_name_is_looked_up_and_two_states_are_compared() {
    let dab = document(TemplateTopology::Dab);
    assert_eq!(
        find_parameter(&dab.project, "Primary").unwrap().key,
        "primary"
    );
    let p = find_parameter(&dab.project, "r_case_ambient").unwrap();
    assert_eq!((p.key.as_str(), p.unit), ("r_case_ambient", "K/W"));
    assert!(find_parameter(&dab.project, "warum").is_err());

    let (new, changes) = apply(&dab, &[("primary.a_upper", text("example-gan-650v"))]).unwrap();
    assert_eq!(changed_parameters(&dab.project, &new.project), changes);
    // The parts of the role now differ, so there is no common value.
    assert_eq!(find_parameter(&new.project, "primary").unwrap().value, None);
    let buck = document(TemplateTopology::Buck);
    assert!(changed_parameters(&dab.project, &buck.project).is_empty());
}

#[test]
fn a_netlist_becomes_an_own_circuit() {
    let net = "RC filter\nV1 in 0 10\nR1 in out 1k\nC1 out 0 1u\n.tran 1u 5m UIC\n.end\n";
    let doc = new_circuit_project(net, None).unwrap();
    assert_eq!(doc.project.name, "RC filter");
    let Study::Circuit { analysis, .. } = &doc.project.study else {
        panic!()
    };
    assert_eq!((analysis.t_stop, analysis.h_max), (5e-3, 1e-6));
    assert!(!analysis.dc_start);
    let (_, c) = apply(&doc, &[("R1", num(2e3)), ("C1", num(2e-6))]).unwrap();
    let shown: Vec<String> = c.iter().map(ToString::to_string).collect();
    assert_eq!(shown, ["R1.r: 1 kΩ → 2 kΩ", "C1.c: 1 µF → 2 µF"]);
    assert_eq!(
        new_circuit_project(net, Some("Filter"))
            .unwrap()
            .project
            .name,
        "Filter"
    );
    assert!(new_circuit_project("x\nQ1 a b\n", None)
        .unwrap_err()
        .to_string()
        .contains("netlist: "));
}
