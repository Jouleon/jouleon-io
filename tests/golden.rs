//! Golden files: one stored project per format version 1 to 8 (`tests/golden/vN.jouleon`),
//! each loaded, migrated to the current version and evaluated (V1-IO-01, V20-IO-02).
//!
//! All seven files describe the same study, the inputs of the reference case
//! `tests/reference/topology/buck-48v-12v-20a-si` (buck 48 V → 12 V, 20 A, ΔI = 4 A, 200 kHz,
//! two `example-si-100v`, 2 K/W case to ambient, 40 °C), each in the syntax of its version:
//! v6 gives the ripple as L = 1.125e-5 H (ΔI = (V_in − V_out)·D/(L·f_sw) = 36·0.25 /
//! (1.125e-5·2e5) = 4 A by hand), v7 uses an embedded copy of the part (`components`). The
//! expected losses are the independent closed-form values of that reference case (its
//! `case.json`, with its own tolerances), not values produced by the code under test.

use jouleon_core::losses::TurnOnBasis;
use jouleon_io::{
    evaluate, evaluate_document, resolve_component, ComponentOrigin, IoError, PartKind, Project,
    ProjectDocument, ProjectFile, ProjectResult, Study, FORMAT_VERSION,
};
use jouleon_library::datasheet::LibraryRecord;
use jouleon_library::Library;
use serde_json::{json, Value};

const GOLDEN: [(u32, &str); 8] = [
    (1, include_str!("golden/v1.jouleon")),
    (2, include_str!("golden/v2.jouleon")),
    (3, include_str!("golden/v3.jouleon")),
    (4, include_str!("golden/v4.jouleon")),
    (5, include_str!("golden/v5.jouleon")),
    (6, include_str!("golden/v6.jouleon")),
    (7, include_str!("golden/v7.jouleon")),
    (8, include_str!("golden/v8.jouleon")),
];
const V7: &str = include_str!("golden/v7.jouleon");
const V8: &str = include_str!("golden/v8.jouleon");

/// `text` with its `"format_version": 7` replaced by the current version 16: the migrations
/// v7 → v8 → … → v13 change nothing else.
fn as_v8(text: &str) -> String {
    let s = text.replacen("\"format_version\": 7,", "\"format_version\": 23,", 1);
    assert_ne!(s, text);
    s
}
const CASE: &str = include_str!("shared/reference/topology/buck-48v-12v-20a-si/case.json");
const EXAMPLE: &str = include_str!("shared/examples/projects/user-component.jouleon");

/// The result in the shape of the reference case's expected paths.
fn view(r: &ProjectResult) -> Value {
    assert_eq!(r.devices.len(), 2);
    let side = |k: usize| {
        let d = &r.devices[k];
        json!({ "conduction_w": d.conduction, "switching_w": d.switching, "t_j_c": d.t_j })
    };
    json!({ "high_side": side(0), "low_side": side(1), "total_w": r.total_loss })
}

/// Checks the result against every expected value of the reference case that `evaluate`
/// reports (all but `/duty`), with the case's tolerances.
fn check_reference_case(r: &ProjectResult, file: &str) {
    let case: Value = serde_json::from_str(CASE).unwrap();
    let got = view(r);
    let mut checked = 0;
    for e in case["expected"].as_array().unwrap() {
        let path = e["path"].as_str().unwrap();
        let Some(got) = got.pointer(path) else {
            continue;
        };
        let (got, want) = (got.as_f64().unwrap(), e["value"].as_f64().unwrap());
        let ok = match (e.get("rel_tol"), e.get("abs_tol")) {
            (Some(rel), _) => (got - want).abs() <= rel.as_f64().unwrap() * want.abs(),
            (None, Some(abs)) => (got - want).abs() <= abs.as_f64().unwrap(),
            _ => panic!("{path}: no tolerance"),
        };
        assert!(ok, "{file}: {path} = {got}, expected {want}");
        checked += 1;
    }
    assert_eq!(checked, 7, "{file}");
}

#[test]
fn golden_files_have_their_version() {
    assert_eq!(FORMAT_VERSION, 23);
    for (version, text) in GOLDEN {
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["format_version"], version);
    }
}

#[test]
fn every_golden_file_loads_migrates_and_evaluates_to_the_reference_case() {
    for (version, text) in GOLDEN {
        let file = format!("golden/v{version}.jouleon");
        let doc = ProjectDocument::from_json(text).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(doc.components.is_empty(), version < 7, "{file}");
        let r = evaluate_document(&doc).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(r.devices[0].part, "high_side");
        assert_eq!(r.devices[1].part, "low_side");
        check_reference_case(&r, &file);

        // Migrated to the current version: written as version 16, read back equal, and
        // written again byte for byte.
        let s = doc.to_json().unwrap();
        assert!(s.starts_with("{\n  \"format_version\": 23,"), "{file}");
        let again = ProjectDocument::from_json(&s).unwrap();
        assert_eq!(again, doc, "{file}");
        assert_eq!(again.to_json().unwrap(), s, "{file}");
    }
}

#[test]
fn versions_1_to_6_also_open_as_project_and_project_file() {
    for (version, text) in &GOLDEN[..6] {
        let p = Project::from_json(text).unwrap();
        assert_eq!(ProjectDocument::from_json(text).unwrap().project, p);
        assert_eq!(ProjectFile::from_json(text).unwrap().project.parts, p.parts);
        // Without embedded components `evaluate` and `evaluate_document` agree exactly.
        assert_eq!(
            evaluate(&p).unwrap(),
            evaluate_document(&ProjectDocument::from(p.clone())).unwrap(),
            "v{version}"
        );
    }
}

#[test]
fn v1_to_v5_give_identical_projects_and_v6_the_same_losses() {
    let projects: Vec<Project> = GOLDEN[..6]
        .iter()
        .map(|(_, t)| Project::from_json(t).unwrap())
        .collect();
    // v1 → v2 names the placements high_side / low_side; from then on the files are the same
    // project in the syntax of their version.
    for p in &projects[1..5] {
        assert_eq!(p, &projects[0]);
    }
    let Study::Buck {
        operating_point: op,
        ..
    } = &projects[5].study
    else {
        unreachable!()
    };
    assert_eq!((op.i_ripple, op.l), (None, Some(1.125e-5)));
    let (r1, r6) = (
        evaluate(&projects[0]).unwrap(),
        evaluate(&projects[5]).unwrap(),
    );
    // ΔI from L equals 4 A up to the rounding of 1.125e-5 (a few ulp), so every loss and
    // temperature agrees to 1e-12 relative.
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-12 * a.abs().max(b.abs());
    for (d1, d6) in r1.devices.iter().zip(&r6.devices) {
        assert_eq!(d1.part, d6.part);
        for (a, b) in [
            (d1.conduction, d6.conduction),
            (d1.switching, d6.switching),
            (d1.t_j, d6.t_j),
        ] {
            assert!(close(a, b), "{}: {a} vs {b}", d1.part);
        }
    }
    assert!(close(r1.total_loss, r6.total_loss));
}

#[test]
fn v7_round_trip_is_byte_stable() {
    let doc = ProjectDocument::from_json(V7).unwrap();
    assert_eq!(doc.to_json().unwrap(), as_v8(V7));
    // The v8 golden file is the v7 one plus a load profile and optimizer settings: written
    // back byte for byte, and without the two sections it is the migrated v7 document.
    let v8 = ProjectDocument::from_json(V8).unwrap();
    assert_eq!(
        v8.to_json().unwrap(),
        V8.replacen("\"format_version\": 8,", "\"format_version\": 23,", 1)
    );
    assert!(v8.project.load_profile.is_some() && v8.project.optimizer.is_some());
    let mut stripped = v8.clone();
    stripped.project.load_profile = None;
    stripped.project.optimizer = None;
    assert_eq!(stripped, doc);
    // Every element of the embedded records survives: the MOSFET copy equals the built-in
    // part apart from id, description and source note; the IGBT copy keeps its source.
    let mut builtin = jouleon_library::find("example-si-100v").unwrap();
    let embedded = &doc.components.parts[0];
    builtin.id = embedded.id.clone();
    builtin.description = embedded.description.clone();
    builtin.source = embedded.source.clone();
    // The stored v7 file predates T_j,max (v2.7.0) and the freewheeling device of E_on (v3.17.2): its copies
    // state none.
    assert_eq!(embedded.t_j_max, None);
    builtin.t_j_max = None;
    assert!(embedded.electrical.freewheel.is_empty());
    builtin.electrical.freewheel = Default::default();
    assert_eq!(embedded, &builtin);
    let mut builtin_igbt = jouleon_library::find_igbt("example-igbt-1200v").unwrap();
    let embedded_igbt = &doc.components.igbts[0];
    builtin_igbt.id = embedded_igbt.id.clone();
    builtin_igbt.description = embedded_igbt.description.clone();
    assert_eq!(embedded_igbt.t_j_max, None);
    builtin_igbt.t_j_max = None;
    assert_eq!(embedded_igbt, &builtin_igbt);
}

#[test]
fn v7_with_embedded_part_gives_the_losses_of_the_builtin_part() {
    let doc = ProjectDocument::from_json(V7).unwrap();
    let v1 = Project::from_json(GOLDEN[0].1).unwrap();
    let a = evaluate_document(&doc).unwrap();
    let mut b = evaluate(&v1).unwrap();
    // Same losses and temperatures; only the limit and the statement on the turn-on energy differ: the stored
    // v7 copy of the part predates T_j,max (v2.7.0) and the freewheeling device of E_on (v3.17.2) and states
    // none, the built-in part 175 °C (far above T_j) and the usual body diode.
    assert!(a.devices.iter().all(|d| d.t_j_max.is_none()));
    assert!(b
        .devices
        .iter()
        .all(|d| d.t_j_max == Some(175.0) && d.t_j < 175.0));
    let not_stated = Some(TurnOnBasis::NotStated);
    assert_eq!(a.devices[0].turn_on, not_stated);
    assert_eq!(b.devices[0].turn_on, Some(TurnOnBasis::IncludesRecovery));
    b.devices[0].turn_on = not_stated;
    for d in &mut b.devices {
        d.t_j_max = None;
    }
    assert_eq!(a, b);
}

#[test]
fn example_user_component_evaluates_like_the_builtin_part() {
    let doc = ProjectDocument::from_json(EXAMPLE).unwrap();
    // The file is in the canonical format of the current version (23, with the stored
    // template schematic since V23-IO-01) and is written back byte for byte.
    assert_eq!(doc.to_json().unwrap(), EXAMPLE);
    // The embedded part is a generic example part (named and sourced as such).
    assert_eq!(doc.components.parts.len(), 1);
    let part = &doc.components.parts[0];
    assert!(part.id.starts_with("example-"));
    assert!(part.source.is_example());
    assert_eq!(
        part.electrical,
        jouleon_library::find("example-si-100v").unwrap().electrical
    );

    let resolved = doc.resolve_parts();
    assert_eq!(
        resolved[0].1.as_ref().unwrap().origin,
        ComponentOrigin::Project
    );
    assert_eq!(
        resolved[1].1.as_ref().unwrap().origin,
        ComponentOrigin::Builtin
    );

    // The same project with the built-in part in place of the embedded one.
    let mut builtin = doc.project.clone();
    builtin.parts[0].library_id = "example-si-100v".into();
    let r = evaluate_document(&doc).unwrap();
    assert_eq!(r, evaluate(&builtin).unwrap());
    // Its inputs are those of the reference case, so the independent values hold too.
    check_reference_case(&r, "examples/projects/user-component.jouleon");
}

#[test]
fn project_from_json_refuses_to_drop_embedded_components() {
    let e = Project::from_json(V7).unwrap_err();
    assert!(matches!(e, IoError::Unsupported(_)), "{e:?}");
    assert!(e.to_string().contains("ProjectDocument"), "{e}");
    assert!(ProjectFile::from_json(V7).is_err());
    // Without components a v7 file opens as a plain project.
    let mut v: Value = serde_json::from_str(V7).unwrap();
    v.as_object_mut().unwrap().remove("components");
    let p = Project::from_json(&v.to_string()).unwrap();
    assert_eq!(p.parts[0].library_id, "example-embedded-si-100v");
}

#[test]
fn newer_version_is_a_typed_error() {
    for v in [24_u64, 1000] {
        let text = V8.replacen(
            "\"format_version\": 8,",
            &format!("\"format_version\": {v},"),
            1,
        );
        for e in [
            ProjectDocument::from_json(&text).unwrap_err(),
            Project::from_json(&text).unwrap_err(),
        ] {
            assert!(
                matches!(e, IoError::UnsupportedVersion(x) if x == v),
                "{e:?}"
            );
            assert!(e.is_newer_version());
            let msg = e.to_string();
            assert!(
                msg.contains("newer") && msg.contains("update Jouleon"),
                "{msg}"
            );
        }
    }
    let old = IoError::UnsupportedVersion(0);
    assert!(!old.is_newer_version());
}

fn edit(f: impl FnOnce(&mut Value)) -> String {
    let mut v: Value = serde_json::from_str(V7).unwrap();
    f(&mut v);
    v.to_string()
}

fn invalid(text: &str) -> String {
    match ProjectDocument::from_json(text) {
        Err(IoError::Invalid(m)) => m,
        other => panic!("expected IoError::Invalid, got {other:?}"),
    }
}

#[test]
fn component_id_clash_with_builtin_part_is_a_validation_error() {
    for builtin in ["example-si-100v", "example-igbt-1200v"] {
        let text = edit(|v| v["components"]["parts"][0]["id"] = builtin.into());
        let m = invalid(&text);
        assert!(m.contains(builtin) && m.contains("built-in library"), "{m}");
        let text = edit(|v| v["components"]["igbts"][0]["id"] = builtin.into());
        assert!(invalid(&text).contains("built-in library"));
    }
    // Writing refuses it too.
    let mut doc = ProjectDocument::from_json(V7).unwrap();
    doc.components.parts[0].id = "example-gan-650v".into();
    assert!(matches!(doc.to_json(), Err(IoError::Invalid(_))));
    assert!(matches!(evaluate_document(&doc), Err(IoError::Invalid(_))));
}

/// A project stored with its own record of a part number stays readable when the built-in library
/// gets that part, and keeps its own values.
#[test]
fn own_record_of_a_real_part_wins_over_the_builtin_one() {
    let mut own = jouleon_library::find("G3R40MT12K").unwrap();
    own.electrical.r_ds_on_25 *= 2.0;
    let mut doc = ProjectDocument::from_json(V7).unwrap();
    for p in &mut doc.project.parts {
        if p.library_id == "example-embedded-si-100v" {
            p.library_id = own.id.clone();
        }
    }
    doc.components.parts = vec![own.clone()];
    let doc = ProjectDocument::from_json(&doc.to_json().unwrap()).unwrap();
    let c = doc.resolve_component("G3R40MT12K").unwrap();
    assert_eq!(c.origin, ComponentOrigin::Project);
    assert!(matches!(&c.record, LibraryRecord::Mosfet(s) if *s == own));
    let with_own = evaluate_document(&doc).unwrap();
    let mut builtin = doc.clone();
    builtin.components.parts.clear();
    let with_builtin = evaluate_document(&builtin).unwrap();
    assert_ne!(with_own, with_builtin);
}

#[test]
fn bad_components_sections_are_errors_not_panics() {
    for bad in [
        edit(|v| v["components"] = json!([])),
        edit(|v| v["components"] = "parts".into()),
        edit(|v| v["components"]["parts"] = json!({})),
        edit(|v| {
            v["components"]["parts"][0]
                .as_object_mut()
                .unwrap()
                .remove("source");
        }),
        edit(|v| v["components"]["parts"][0]["electrical"]["r_ds_on_25"] = "4 mΩ".into()),
        // Duplicate ids across both lists.
        edit(|v| v["components"]["igbts"][0]["id"] = "example-embedded-si-100v".into()),
        // An example id with a datasheet source (provenance rule of the library).
        edit(|v| {
            v["components"]["parts"][0]["source"] = json!({ "kind": "datasheet",
                "title": "t", "manufacturer": "m", "revision": "r", "page": "1",
                "extracted_by": { "method": "manual" } })
        }),
        // A components section in a file older than version 7.
        edit(|v| v["format_version"] = 6.into()),
    ] {
        invalid(&bad);
    }
    // The provenance rule itself (not a parse error): an example id may not claim a datasheet.
    let m = invalid(&edit(|v| {
        v["components"]["parts"][0]["source"] = json!({ "kind": "datasheet", "title": "t",
            "manufacturer": "m", "revision": "r", "page": "1",
            "extracted_by": { "method": "manual" } })
    }));
    assert!(m.contains("example-embedded-si-100v"), "{m}");
    assert!(!m.contains("parts 0"), "{m}");
    // Truncated text never panics.
    for (k, _) in V7.char_indices().step_by(7) {
        assert!(ProjectDocument::from_json(&V7[..k]).is_err());
    }
    // Both lists are optional; an empty section reads as no components and is not written.
    // (Placements are resolved when evaluating, like library ids of older versions.)
    let doc = ProjectDocument::from_json(&edit(|v| v["components"] = json!({}))).unwrap();
    assert!(doc.components.is_empty());
    let e = evaluate_document(&doc).unwrap_err().to_string();
    assert!(e.contains("unknown library part"), "{e}");
    let mut v: Value = serde_json::from_str(GOLDEN[5].1).unwrap();
    v["format_version"] = 7.into();
    v["components"] = json!({});
    let doc = ProjectDocument::from_json(&v.to_string()).unwrap();
    assert!(doc.components.is_empty());
    assert!(!doc.to_json().unwrap().contains("components"));
}

#[test]
fn placements_of_unknown_ids_and_wrong_kinds_fail_on_evaluate() {
    let mut doc = ProjectDocument::from_json(V7).unwrap();
    doc.project.parts[0].library_id = "example-embedded-igbt-1200v".into();
    let e = evaluate_document(&doc).unwrap_err().to_string();
    assert!(e.contains("is an IGBT"), "{e}");
    doc.project.parts[0].library_id = "example-nowhere".into();
    let e = evaluate_document(&doc).unwrap_err().to_string();
    assert!(e.contains("unknown library part"), "{e}");
    // A plain `evaluate` does not see the embedded components.
    let doc = ProjectDocument::from_json(V7).unwrap();
    assert!(matches!(evaluate(&doc.project), Err(IoError::Invalid(_))));
}

#[test]
fn resolve_component_prefers_project_components_then_builtin() {
    let doc = ProjectDocument::from_json(V7).unwrap();
    let c = doc.resolve_component("example-embedded-si-100v").unwrap();
    assert_eq!(c.origin, ComponentOrigin::Project);
    assert!(c.fits(PartKind::Mosfet) && !c.fits(PartKind::Igbt));
    let c = doc
        .resolve_component("example-embedded-igbt-1200v")
        .unwrap();
    assert_eq!(c.origin, ComponentOrigin::Project);
    assert!(c.fits(PartKind::Igbt) && c.fits(PartKind::Diode) && !c.fits(PartKind::Mosfet));
    let c = doc.resolve_component("example-igbt-1200v").unwrap();
    assert_eq!(c.origin, ComponentOrigin::Builtin);
    assert!(matches!(c.record, LibraryRecord::Igbt(_)));
    assert_eq!(c.id(), "example-igbt-1200v");
    assert!(doc.resolve_component("example-nowhere").is_none());
    // Free function with no project components: the built-in library only.
    let c = resolve_component(&Library::default(), "example-si-100v").unwrap();
    assert_eq!(c.origin, ComponentOrigin::Builtin);
    assert!(resolve_component(&Library::default(), "example-embedded-si-100v").is_none());
    // Serialisable for tool output.
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(v["origin"], "builtin");
    assert_eq!(v["record"]["kind"], "mosfet");
    assert_eq!(v["record"]["id"], "example-si-100v");
}
