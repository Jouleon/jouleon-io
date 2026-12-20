//! Git workspace files (Git support G1/G2, jouleon/jouleon#352 and #353): canonical bytes of
//! every example, one-line diffs, readable changes and a table of hand-written merge cases for
//! projects, library record files and the workspace manifest.

use jouleon_io::workspace::{
    canonical, content_kind, diff_files, merge_file, FileMerge, WorkspaceFileKind as Kind,
};
use jouleon_io::ProjectDocument;
use jouleon_library::merge::Side;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

const BUCK: &str = include_str!("shared/examples/projects/buck-inductor.jouleon");
const USER: &str = include_str!("shared/examples/projects/user-component.jouleon");

/// Every example and stored test project of this repo.
fn all_projects() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for dir in ["tests/shared/examples/projects", "tests/data"] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "jouleon") {
                out.push((
                    p.display().to_string(),
                    std::fs::read_to_string(&p).unwrap(),
                ));
            }
        }
    }
    assert!(out.len() >= 20, "found only {} projects", out.len());
    out
}

#[test]
fn save_load_save_gives_identical_bytes_for_all_examples() {
    for (name, text) in all_projects() {
        let first = ProjectDocument::from_json(&text)
            .and_then(|d| d.to_json())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let second = ProjectDocument::from_json(&first)
            .unwrap()
            .to_json()
            .unwrap();
        assert_eq!(first, second, "{name}");
        assert_eq!(canonical(Kind::Project, &first).unwrap(), first, "{name}");
    }
}

/// Lines that differ between `a` and `b` (same line count asserted).
fn changed_lines(a: &str, b: &str) -> Vec<(String, String)> {
    assert_eq!(a.lines().count(), b.lines().count());
    a.lines()
        .zip(b.lines())
        .filter(|(x, y)| x != y)
        .map(|(x, y)| (x.trim().to_string(), y.trim().to_string()))
        .collect()
}

type Edit = fn(&mut Value);

fn with(text: &str, edit: impl FnOnce(&mut Value)) -> String {
    let mut v: Value = serde_json::from_str(text).unwrap();
    edit(&mut v);
    v.to_string()
}

fn save(json: &str) -> String {
    ProjectDocument::from_json(json).unwrap().to_json().unwrap()
}

#[test]
fn changing_one_parameter_is_a_one_line_diff() {
    let base = save(BUCK);
    let edits: [(&str, Edit); 4] = [
        ("f_sw", |v| {
            v["study"]["operating_point"]["f_sw"] = json!(250e3)
        }),
        ("t_ambient", |v| v["thermal"]["t_ambient"] = json!(55.0)),
        ("library_id", |v| {
            v["parts"][0]["library_id"] = json!("example-sic-650v")
        }),
        ("r_th", |v| {
            v["study"]["inductor"]["thermal"]["r_th"] = json!(12.5)
        }),
    ];
    for (key, edit) in edits {
        let new = save(&with(&base, edit));
        let lines = changed_lines(&base, &new);
        assert_eq!(lines.len(), 1, "{key}: {lines:?}");
        assert!(lines[0].1.starts_with(&format!("\"{key}\"")), "{lines:?}");
    }
}

#[test]
fn diff_is_readable_with_units() {
    let base = save(BUCK);
    let new = save(&with(&base, |v| {
        v["study"]["operating_point"]["f_sw"] = json!(250e3);
        v["thermal"]["t_ambient"] = json!(55.0);
        v["name"] = json!("Buck, faster");
    }));
    let text: Vec<String> = diff_files(Kind::Project, &base, &new)
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    for want in [
        "study.operating_point.f_sw: 200 kHz → 250 kHz",
        "thermal.t_ambient: 40 °C → 55 °C",
    ] {
        assert!(text.iter().any(|t| t == want), "{want} not in {text:?}");
    }
    assert!(text.iter().any(|t| t.starts_with("name: \"")), "{text:?}");
    assert_eq!(text.len(), 3, "{text:?}");
    assert!(diff_files(Kind::Project, &base, &base).unwrap().is_empty());
}

#[test]
fn content_kind_detects_files() {
    assert_eq!(content_kind(BUCK), Kind::Project);
    assert_eq!(content_kind(RECORD), Kind::LibraryRecord);
    assert_eq!(
        content_kind("{\"format_version\": 1, \"name\": \"w\", \"libraries\": []}"),
        Kind::Manifest
    );
    assert_eq!(content_kind("not json"), Kind::Other);
}

// ---------------------------------------------------------------------------------------------
// Merge cases

const RECORD: &str = r#"{
  "format_version": 4,
  "kind": "mosfet",
  "id": "example-team-si-60v",
  "description": "Generic 60 V silicon MOSFET (example values, team library test)",
  "technology": "Si MOSFET",
  "v_ds_max": 60.0,
  "electrical": { "r_ds_on_25": 0.003, "r_ds_on_tc": 0.006, "e_on_ref": 3e-5,
                  "e_off_ref": 2e-5, "i_ref": 40.0, "v_ref": 30.0 },
  "z_th_jc": { "elements": [ { "r": 0.2, "tau": 0.0003 }, { "r": 0.3, "tau": 0.004 } ] },
  "source": { "kind": "example", "note": "Illustrative values for tests." }
}"#;

const MANIFEST: &str = r#"{ "format_version": 1, "name": "Team",
  "libraries": [ { "name": "team-parts", "url": "https://example.com/p.git", "tag": "library/v1.0.0" } ] }"#;

enum Want {
    /// Clean; the check runs on the merged JSON.
    Clean(fn(&Value) -> bool),
    /// Conflicts at exactly these paths, with these (ours, theirs) texts for the first.
    Conflicts(
        &'static [&'static str],
        Option<(&'static str, &'static str)>,
    ),
    Invalid,
}

struct Case {
    name: &'static str,
    kind: Kind,
    base: Option<String>,
    ours: String,
    theirs: String,
    resolve: &'static [(&'static str, Side)],
    want: Want,
}

fn op(v: &mut Value) -> &mut Value {
    &mut v["study"]["operating_point"]
}

fn cases() -> Vec<Case> {
    let b = save(BUCK);
    let u = save(USER);
    // `aux`: an extra part without a thermal entry (allowed), used by the invalid case.
    let b_aux = save(&with(&b, |v| {
        v["parts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": "aux", "library_id": "example-si-100v", "kind": "mosfet"}))
    }));
    let c = |kind, base: &str, ours: String, theirs: String, name, want| Case {
        name,
        kind,
        base: Some(base.to_string()),
        ours,
        theirs,
        resolve: &[],
        want,
    };
    let p = Kind::Project;
    let mut v = vec![
        c(
            p,
            &b,
            with(&b, |v| op(v)["f_sw"] = json!(250e3)),
            with(&b, |v| op(v)["v_in"] = json!(60.0)),
            "1 different parameters",
            Want::Clean(|m| {
                m["study"]["operating_point"]["f_sw"] == json!(250e3)
                    && m["study"]["operating_point"]["v_in"] == json!(60.0)
            }),
        ),
        c(
            p,
            &b,
            with(&b, |v| op(v)["f_sw"] = json!(250e3)),
            with(&b, |v| op(v)["f_sw"] = json!(250e3)),
            "2 same change on both sides",
            Want::Clean(|m| m["study"]["operating_point"]["f_sw"] == json!(250e3)),
        ),
        c(
            p,
            &b,
            with(&b, |v| op(v)["f_sw"] = json!(250e3)),
            with(&b, |v| op(v)["f_sw"] = json!(300e3)),
            "3 same parameter, different values",
            Want::Conflicts(
                &["study.operating_point.f_sw"],
                Some(("250 kHz", "300 kHz")),
            ),
        ),
        Case {
            resolve: &[("study.operating_point.f_sw", Side::Theirs)],
            ..c(
                p,
                &b,
                with(&b, |v| op(v)["f_sw"] = json!(250e3)),
                with(&b, |v| op(v)["f_sw"] = json!(300e3)),
                "4 conflict resolved to theirs",
                Want::Clean(|m| m["study"]["operating_point"]["f_sw"] == json!(300e3)),
            )
        },
        c(
            p,
            &b,
            with(&b, |v| v["name"] = json!("Renamed")),
            with(&b, |v| v["thermal"]["t_ambient"] = json!(55.0)),
            "5 name and thermal",
            Want::Clean(|m| {
                m["name"] == json!("Renamed") && m["thermal"]["t_ambient"] == json!(55.0)
            }),
        ),
        c(
            p,
            &b,
            with(&b, |v| {
                v["parts"][0]["library_id"] = json!("example-sic-650v")
            }),
            with(&b, |v| {
                v["parts"][1]["library_id"] = json!("example-gan-100v")
            }),
            "6 different parts by id",
            Want::Clean(|m| {
                m["parts"][0]["library_id"] == json!("example-sic-650v")
                    && m["parts"][1]["library_id"] == json!("example-gan-100v")
            }),
        ),
        c(
            p,
            &b,
            with(&b, |v| {
                v["parts"][0]["library_id"] = json!("example-sic-650v")
            }),
            with(&b, |v| {
                v["parts"][0]["library_id"] = json!("example-gan-100v")
            }),
            "7 same part, different library parts",
            Want::Conflicts(
                &["parts[high_side].library_id"],
                Some(("\"example-sic-650v\"", "\"example-gan-100v\"")),
            ),
        ),
        c(
            p,
            &b,
            with(&b, |v| {
                v["thermal"]["devices"][0]["r_case_ambient"] = json!(1.5)
            }),
            with(&b, |v| {
                v["thermal"]["devices"][1]["r_case_ambient"] = json!(2.5)
            }),
            "8 thermal devices by part",
            Want::Clean(|m| {
                m["thermal"]["devices"][0]["r_case_ambient"] == json!(1.5)
                    && m["thermal"]["devices"][1]["r_case_ambient"] == json!(2.5)
            }),
        ),
        c(
            p,
            &b,
            with(&b, |v| {
                v["study"].as_object_mut().unwrap().remove("inductor");
            }),
            with(&b, |v| v["study"]["inductor"]["l"] = json!(2.2e-5)),
            "9 removed here, changed there",
            Want::Conflicts(&["study.inductor"], None),
        ),
        c(
            p,
            &b,
            with(&b, |v| {
                v["study"].as_object_mut().unwrap().remove("inductor");
            }),
            with(&b, |v| op(v)["i_out"] = json!(25.0)),
            "10 removed here, other change there",
            Want::Clean(|m| {
                m["study"].get("inductor").is_none()
                    && m["study"]["operating_point"]["i_out"] == json!(25.0)
            }),
        ),
        c(
            p,
            &u,
            with(&u, |v| {
                v["components"]["parts"][0]["electrical"]["r_ds_on_25"] = json!(0.005)
            }),
            with(&u, |v| {
                v["components"]["parts"][0]["v_ds_max"] = json!(120.0)
            }),
            "11 embedded component, different fields",
            Want::Clean(|m| {
                let c = &m["components"]["parts"][0];
                c["electrical"]["r_ds_on_25"] == json!(0.005) && c["v_ds_max"] == json!(120.0)
            }),
        ),
        c(
            p,
            &u,
            with(&u, |v| {
                v["components"]["parts"][0]["electrical"]["r_ds_on_25"] = json!(0.005)
            }),
            with(&u, |v| {
                v["components"]["parts"][0]["electrical"]["r_ds_on_25"] = json!(0.006)
            }),
            "12 embedded component, same field",
            Want::Conflicts(
                &["components.parts[example-user-si-100v].electrical.r_ds_on_25"],
                Some(("5 mΩ", "6 mΩ")),
            ),
        ),
        c(
            p,
            &b_aux,
            with(&b_aux, |v| {
                v["parts"].as_array_mut().unwrap().pop();
            }),
            with(&b_aux, |v| {
                v["thermal"]["devices"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"part": "aux", "r_case_ambient": 3.0}))
            }),
            "13 removed part gets a thermal entry there",
            Want::Invalid,
        ),
    ];
    let r = Kind::LibraryRecord;
    let rec = |edit: fn(&mut Value)| with(RECORD, edit);
    v.extend([
        c(
            r,
            RECORD,
            rec(|v| v["electrical"]["r_ds_on_25"] = json!(0.0025)),
            rec(|v| {
                v["description"] = json!("Generic 60 V silicon MOSFET (example values, edited)")
            }),
            "14 record: different fields",
            Want::Clean(|m| {
                m["electrical"]["r_ds_on_25"] == json!(0.0025)
                    && m["description"].as_str().unwrap().ends_with("edited)")
            }),
        ),
        c(
            r,
            RECORD,
            rec(|v| v["electrical"]["r_ds_on_25"] = json!(0.0025)),
            rec(|v| v["electrical"]["r_ds_on_25"] = json!(0.0035)),
            "15 record: same field",
            Want::Conflicts(&["electrical.r_ds_on_25"], Some(("2.5 mΩ", "3.5 mΩ"))),
        ),
        Case {
            base: None,
            ..c(
                r,
                RECORD,
                RECORD.into(),
                RECORD.into(),
                "16 record added on both sides alike",
                Want::Clean(|m| m["id"] == json!("example-team-si-60v")),
            )
        },
        Case {
            base: None,
            ..c(
                r,
                RECORD,
                RECORD.into(),
                rec(|v| v["v_ds_max"] = json!(80.0)),
                "17 record added on both sides differently",
                Want::Conflicts(&["v_ds_max"], Some(("60 V", "80 V"))),
            )
        },
    ]);
    let m = Kind::Manifest;
    let lib = |name: &str, tag: &str| json!({"name": name, "url": "https://example.com/x.git", "tag": tag});
    v.extend([
        c(
            m,
            MANIFEST,
            with(MANIFEST, |v| {
                v["libraries"].as_array_mut().unwrap().push(lib("a", "v1"))
            }),
            with(MANIFEST, |v| {
                v["libraries"].as_array_mut().unwrap().push(lib("b", "v2"))
            }),
            "18 manifest: two libraries pinned",
            Want::Clean(|m| m["libraries"].as_array().unwrap().len() == 3),
        ),
        c(
            m,
            MANIFEST,
            with(MANIFEST, |v| {
                v["libraries"][0]["tag"] = json!("library/v1.1.0")
            }),
            with(MANIFEST, |v| {
                v["libraries"][0]["tag"] = json!("library/v1.2.0")
            }),
            "19 manifest: same library bumped differently",
            Want::Conflicts(
                &["libraries[team-parts].tag"],
                Some(("\"library/v1.1.0\"", "\"library/v1.2.0\"")),
            ),
        ),
        c(
            m,
            MANIFEST,
            with(MANIFEST, |v| {
                v["libraries"].as_array_mut().unwrap().push(lib("x", "v1"))
            }),
            with(MANIFEST, |v| {
                v["libraries"].as_array_mut().unwrap().push(lib("X", "v1"))
            }),
            "20 manifest: names that clash by case",
            Want::Invalid,
        ),
    ]);
    v
}

#[test]
fn hand_written_merge_cases() {
    let cases = cases();
    assert_eq!(cases.len(), 20);
    for case in cases {
        let res: BTreeMap<String, Side> = case
            .resolve
            .iter()
            .map(|(p, s)| (p.to_string(), *s))
            .collect();
        let run = |ours: &str, theirs: &str| {
            merge_file(case.kind, case.base.as_deref(), ours, theirs, &res)
                .unwrap_or_else(|e| panic!("{}: {e}", case.name))
        };
        let got = run(&case.ours, &case.theirs);
        match (&case.want, &got) {
            (Want::Clean(check), FileMerge::Clean(text)) => {
                let v: Value = serde_json::from_str(text).unwrap();
                assert!(check(&v), "{}: {text}", case.name);
                // Canonical output, and the same result with the sides swapped.
                assert_eq!(canonical(case.kind, text).unwrap(), *text, "{}", case.name);
                if case.resolve.is_empty() {
                    let FileMerge::Clean(swapped) = run(&case.theirs, &case.ours) else {
                        panic!("{}: swapped merge not clean", case.name)
                    };
                    let sv: Value = serde_json::from_str(&swapped).unwrap();
                    assert!(check(&sv), "{} (swapped)", case.name);
                }
            }
            (Want::Conflicts(paths, values), FileMerge::Conflicts(cs)) => {
                let got: Vec<&str> = cs.iter().map(|c| c.path.as_str()).collect();
                assert_eq!(&got, paths, "{}", case.name);
                if let Some((o, t)) = values {
                    assert_eq!(cs[0].ours.as_deref(), Some(*o), "{}", case.name);
                    assert_eq!(cs[0].theirs.as_deref(), Some(*t), "{}", case.name);
                }
            }
            (Want::Invalid, FileMerge::Invalid(msg)) => assert!(!msg.is_empty()),
            (_, other) => panic!("{}: unexpected {other:?}", case.name),
        }
    }
}

#[test]
fn other_files_do_not_merge_by_meaning() {
    assert!(merge_file(Kind::Other, Some("a"), "b", "c", &BTreeMap::new()).is_err());
    assert!(merge_file(Kind::Project, Some("{"), BUCK, BUCK, &BTreeMap::new()).is_err());
}
