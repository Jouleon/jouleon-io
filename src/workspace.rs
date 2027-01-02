//! Jouleon Git workspace: layout, manifest, readable diff and semantic merge of its files (Git
//! support G1/G2, jouleon/jouleon#352 and #353; plan `docs/roadmap/git-in-the-app.md` in the
//! umbrella repo).
//!
//! A workspace is an ordinary Git repository with a fixed layout:
//!
//! ```text
//! jouleon-workspace.json        manifest (WorkspaceManifest): name, pinned library workspaces
//! projects/<slug>.jouleon       one project per file (ProjectDocument::to_json)
//! library/parts/<id>.json       one library record per file (jouleon_library::write_record)
//! .gitignore                    GITIGNORE: the results cache and temporary files
//! .gitattributes                GITATTRIBUTES: merge driver "jouleon" for the files above
//! ```
//!
//! Every file is canonical JSON: the writers emit keys in a fixed order, numbers in their
//! shortest exact form and one value per line, so the same content always gives the same bytes
//! and a changed value is a one-line diff. Results are never stored in the workspace; they are
//! recalculated (cache in [`CACHE_DIR`], ignored by Git).
//!
//! [`diff_files`] lists the changes between two versions of a file in readable form
//! (`study.operating_point.f_sw: 200 kHz → 250 kHz`), [`merge_file`] merges two edits of a file
//! by meaning ([`jouleon_library::merge`]) and writes the result canonically again. Neither
//! computes physics: values are only compared and chosen.

use crate::{IoError, ProjectDocument};
use jouleon_library::merge::{self, Conflict, JsonPath, Side};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Version of the workspace manifest format ([`WorkspaceManifest`]).
pub const WORKSPACE_FORMAT_VERSION: u32 = 1;
/// File name of the manifest at the workspace root.
pub const MANIFEST_FILE: &str = "jouleon-workspace.json";
/// Folder of the project files (`projects/<slug>.jouleon`).
pub const PROJECTS_DIR: &str = "projects";
/// Folder of the library record files (`library/parts/<id>.json`).
pub const LIBRARY_PARTS_DIR: &str = "library/parts";
/// Folder of recalculated results and clones of pinned libraries; never committed.
pub const CACHE_DIR: &str = ".jouleon-cache";
/// Content of the `.gitignore` that a new workspace gets.
pub const GITIGNORE: &str =
    "# Written by Jouleon. Results are recalculated after a pull; never commit them.\n\
.jouleon-cache/\n\
*.tmp\n\
*.jouleon.bak\n";
/// Content of the `.gitattributes` that a new workspace gets: the semantic merge as Git merge
/// driver `jouleon` for users of command-line Git, who register it once per clone with
/// `git config merge.jouleon.driver "jouleon merge %O %A %B --path %P"` (the app merges by
/// meaning itself and needs no driver).
pub const GITATTRIBUTES: &str =
    "# Written by Jouleon: merge by meaning (`jouleon merge`), not line by line; LF line\n\
# endings on every system, so the files stay canonical (same content, same bytes).\n\
*.jouleon text eol=lf merge=jouleon\n\
library/**/*.json text eol=lf merge=jouleon\n\
jouleon-workspace.json text eol=lf merge=jouleon\n";

/// Manifest of a workspace (`jouleon-workspace.json`).
///
/// ```json
/// {
///   "format_version": 1,
///   "name": "Power stage team",
///   "libraries": [
///     { "name": "team-parts", "url": "https://github.com/acme/team-parts.git", "tag": "library/v1.3.0" }
///   ]
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceManifest {
    /// Display name of the workspace.
    pub name: String,
    /// Library workspaces whose parts this workspace uses, each pinned at a tag. Empty: only
    /// the workspace's own library and the built-in parts.
    #[serde(default)]
    pub libraries: Vec<PinnedLibrary>,
}

/// A library workspace pinned at a tag ([`WorkspaceManifest::libraries`]). Its parts are read
/// from that tag, read-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedLibrary {
    /// Short name, unique within the manifest; also the folder of its clone below
    /// [`CACHE_DIR`]`/libraries/`. Letters, digits, `-`, `_` and `.` only.
    pub name: String,
    /// Clone URL of the library workspace (https or a local path).
    pub url: String,
    /// The tag the parts are read from, e.g. `library/v1.3.0`.
    pub tag: String,
}

impl WorkspaceManifest {
    /// A manifest with name `name` and no pinned libraries.
    pub fn new(name: impl Into<String>) -> Self {
        WorkspaceManifest {
            name: name.into(),
            libraries: Vec::new(),
        }
    }

    /// Checks that the name is not blank and that every pinned library has a valid unique
    /// name, a URL and a tag.
    ///
    /// # Errors
    ///
    /// [`IoError::Invalid`] naming the first problem.
    pub fn validate(&self) -> Result<(), IoError> {
        if self.name.trim().is_empty() {
            return Err(IoError::Invalid("workspace name is empty".into()));
        }
        let mut seen = std::collections::BTreeSet::new();
        for l in &self.libraries {
            let ok_name = !l.name.is_empty()
                && !l.name.starts_with('.')
                && l.name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
            if !ok_name {
                return Err(IoError::Invalid(format!(
                    "pinned library name `{}` must use letters, digits, '-', '_' or '.' only",
                    l.name
                )));
            }
            if !seen.insert(l.name.to_lowercase()) {
                return Err(IoError::Invalid(format!(
                    "pinned library `{}` is listed twice",
                    l.name
                )));
            }
            if l.url.trim().is_empty() || l.tag.trim().is_empty() {
                return Err(IoError::Invalid(format!(
                    "pinned library `{}` needs a URL and a tag",
                    l.name
                )));
            }
        }
        Ok(())
    }

    /// Writes the manifest (canonical, `format_version` first, trailing newline) after
    /// [`WorkspaceManifest::validate`].
    ///
    /// # Errors
    ///
    /// As [`WorkspaceManifest::validate`].
    pub fn to_json(&self) -> Result<String, IoError> {
        self.validate()?;
        #[derive(Serialize)]
        struct Out<'a> {
            format_version: u32,
            #[serde(flatten)]
            manifest: &'a WorkspaceManifest,
        }
        let mut s = serde_json::to_string_pretty(&Out {
            format_version: WORKSPACE_FORMAT_VERSION,
            manifest: self,
        })?;
        s.push('\n');
        Ok(s)
    }

    /// Reads and validates a manifest.
    ///
    /// # Errors
    ///
    /// [`IoError::Json`] for malformed JSON, [`IoError::MissingVersion`],
    /// [`IoError::UnsupportedVersion`] for a version other than 1, and the errors of
    /// [`WorkspaceManifest::validate`]. Never panics.
    pub fn from_json(s: &str) -> Result<Self, IoError> {
        let v: Value = serde_json::from_str(s)?;
        let version = v
            .get("format_version")
            .and_then(Value::as_u64)
            .ok_or(IoError::MissingVersion)?;
        if version != u64::from(WORKSPACE_FORMAT_VERSION) {
            return Err(IoError::UnsupportedVersion(version));
        }
        let m: WorkspaceManifest = serde_json::from_value(v)?;
        m.validate()?;
        Ok(m)
    }
}

/// What a file of a workspace is, from its path relative to the workspace root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceFileKind {
    /// `jouleon-workspace.json`.
    Manifest,
    /// `*.jouleon` (normally below `projects/`).
    Project,
    /// `library/**/*.json`.
    LibraryRecord,
    /// Anything else (merged by Git as text, not by Jouleon).
    Other,
}

/// The kind of the workspace file at `path` (relative, `/` or `\` separated).
pub fn file_kind(path: &str) -> WorkspaceFileKind {
    let p = path.replace('\\', "/");
    let p = p.trim_start_matches("./");
    if p == MANIFEST_FILE {
        WorkspaceFileKind::Manifest
    } else if p.ends_with(".jouleon") {
        WorkspaceFileKind::Project
    } else if p.starts_with("library/") && p.ends_with(".json") {
        WorkspaceFileKind::LibraryRecord
    } else {
        WorkspaceFileKind::Other
    }
}

/// The kind of a file from its content: a manifest, a library record file or a project file
/// (for `jouleon merge` and `jouleon diff` on files outside a workspace).
pub fn content_kind(json: &str) -> WorkspaceFileKind {
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(json) else {
        return WorkspaceFileKind::Other;
    };
    if o.contains_key("study") || o.contains_key("parts") && o.contains_key("thermal") {
        WorkspaceFileKind::Project
    } else if o.contains_key("kind") && o.contains_key("source") {
        WorkspaceFileKind::LibraryRecord
    } else if o.contains_key("libraries")
        || o.contains_key("name") && o.keys().all(|k| k == "name" || k == "format_version")
    {
        WorkspaceFileKind::Manifest
    } else {
        WorkspaceFileKind::Other
    }
}

/// File-name part of a project name: lower case ASCII letters and digits, every other run of
/// characters one `-` (German umlauts and ß spelled out); `project` if nothing is left. At
/// most 60 bytes.
pub fn project_slug(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in name.chars() {
        let spelled: Option<&str> = match ch {
            'ä' | 'Ä' => Some("ae"),
            'ö' | 'Ö' => Some("oe"),
            'ü' | 'Ü' => Some("ue"),
            'ß' => Some("ss"),
            _ => None,
        };
        if let Some(s) = spelled {
            out.push_str(s);
            dash = false;
        } else if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
        if out.len() >= 60 {
            break;
        }
    }
    let s = out.trim_end_matches('-');
    if s.is_empty() {
        "project".into()
    } else {
        s.into()
    }
}

/// Path of the project file of `name` in a workspace: `projects/<slug>.jouleon`.
pub fn project_path(name: &str) -> String {
    format!("{PROJECTS_DIR}/{}.jouleon", project_slug(name))
}

/// Path of the record file of library record `id`: `library/parts/<file name>`.
pub fn library_record_path(id: &str) -> String {
    format!(
        "{LIBRARY_PARTS_DIR}/{}",
        jouleon_library::record_file_name(id)
    )
}

// ---------------------------------------------------------------------------------------------
// Readable diff

/// One change between two versions of a workspace file, ready to show.
#[derive(Debug, Clone, PartialEq)]
pub struct FileChange {
    /// Location in the file, e.g. `study.operating_point.f_sw` or `parts[high_side]`.
    pub path: String,
    /// The value before with its unit (`200 kHz`); `None` if it was added.
    pub old: Option<String>,
    /// The value after with its unit; `None` if it was removed.
    pub new: Option<String>,
}

impl std::fmt::Display for FileChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.old, &self.new) {
            (Some(o), Some(n)) => write!(f, "{}: {o} → {n}", self.path),
            (None, Some(n)) => write!(f, "{}: added ({n})", self.path),
            (Some(o), None) => write!(f, "{}: removed ({o})", self.path),
            (None, None) => write!(f, "{}", self.path),
        }
    }
}

/// The changes from `old` to `new`, two versions of a workspace file of kind `kind`, in
/// readable form (path, values with SI prefix and unit). `format_version` changes are left
/// out. For [`WorkspaceFileKind::Other`] the files are compared as JSON if they parse, else as
/// one value.
///
/// # Errors
///
/// [`IoError::Json`] if one of the files is not JSON (for every kind except `Other`).
pub fn diff_files(
    kind: WorkspaceFileKind,
    old: &str,
    new: &str,
) -> Result<Vec<FileChange>, IoError> {
    let (a, b) = match (
        serde_json::from_str::<Value>(old),
        serde_json::from_str::<Value>(new),
    ) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) if kind != WorkspaceFileKind::Other => return Err(e.into()),
        _ => {
            return Ok(if old == new {
                Vec::new()
            } else {
                vec![FileChange {
                    path: String::new(),
                    old: Some(format!("{} bytes", old.len())),
                    new: Some(format!("{} bytes", new.len())),
                }]
            })
        }
    };
    Ok(merge::diff(&a, &b)
        .into_iter()
        .filter(|c| c.path.to_string() != "format_version")
        .map(|c| {
            let lines = match (&c.old, &c.new) {
                (Some(a), Some(b)) if c.path.leaf_key() == Some("script") => changed_lines(a, b),
                _ => None,
            };
            let (old, new) = lines.unwrap_or_else(|| {
                let [old, new] = format_values(&c.path, [c.old.as_ref(), c.new.as_ref()]);
                (old, new)
            });
            FileChange {
                path: c.path.to_string(),
                old,
                new,
            }
        })
        .collect())
}

/// Two texts stored as arrays of lines (the script of a controller), for display: only the part
/// that differs, each line with its number. `None` if the values are no such texts. Shortened,
/// the texts would often look the same, because a change is rarely in the first line.
fn changed_lines(old: &Value, new: &Value) -> Option<(Option<String>, Option<String>)> {
    const SHOWN: usize = 5;
    let lines = |v: &Value| -> Option<Vec<String>> {
        let a = v.as_array()?;
        a.iter().map(|l| Some(l.as_str()?.to_string())).collect()
    };
    let (a, b) = (lines(old)?, lines(new)?);
    let same = |(x, y): &(&String, &String)| x == y;
    let head = a.iter().zip(&b).take_while(same).count();
    let (rest_a, rest_b) = (&a[head..], &b[head..]);
    let pairs = rest_a.iter().rev().zip(rest_b.iter().rev());
    let tail = pairs.take_while(same).count();
    let show = |rest: &[String]| {
        let changed = &rest[..rest.len() - tail];
        let mut text: Vec<String> = changed
            .iter()
            .take(SHOWN)
            .enumerate()
            .map(|(k, l)| {
                let l: String = l.trim().chars().take(80).collect();
                format!("line {}: {l}", head + k + 1)
            })
            .collect();
        if changed.len() > SHOWN {
            text.push(format!("… and {} more lines", changed.len() - SHOWN));
        }
        if text.is_empty() {
            // Lines were only added or only taken out.
            text.push("–".into());
        }
        Some(text.join("; "))
    };
    Some((show(rest_a), show(rest_b)))
}

/// Unit of a numeric field by its key (the names of the project and library formats); `None`
/// for a key without a fixed unit or a dimensionless one.
pub fn unit_of_key(key: &str) -> Option<&'static str> {
    Some(match key {
        "v_in" | "v_out" | "v_ds_max" | "v_ces_max" | "v_ref" | "v_dc" | "v_clamp" | "v_f0"
        | "v_ce0" | "v0" | "v_0_ref" | "v" | "amplitude" => "V",
        "i_out" | "i_ripple" | "i_ref" | "i_c_nom" | "i_peak" | "i_l_avg" | "i0" | "i"
        | "i_sat" | "i_max" => "A",
        "f_sw" | "f" | "f_m" | "f_min" | "f_max" | "f_out" => "Hz",
        "r_ds_on_25" | "r_on" | "r_off" | "r_dc_20" | "r_g_on" | "r_g_off" | "r_ref" | "r"
        | "esr" | "r_measure" | "r_bleed" => "Ω",
        "r_th" | "r_case_sink" | "r_sink_ambient" | "r_case_ambient" | "r_th_case_ambient" => "K/W",
        "l" | "l_leak" | "l_lk" | "l_m" | "l_p" | "l_s" | "l_r1" | "l_r2" | "l_stray" | "l_min"
        | "esl" => "H",
        "c" | "c_out" | "c_oss" | "c_s" | "c_r1" | "c_r2" | "c_supply" | "c_couple" | "c_par"
        | "c_case" => "F",
        "c_th" | "c_sink" => "J/K",
        "t" | "t_ref" | "t_ambient" | "t_j_max" | "t_j_ref" => "°C",
        "t_dead" | "t_stop" | "h_max" | "tau" | "t_sample" | "t_offset" | "t_delay"
        | "update_interval" => "s",
        "e_on_ref" | "e_off_ref" | "e_rec_ref" | "e_ref" => "J",
        "r_ds_on_tc" | "e_on_tc" | "e_off_tc" | "tc" => "1/K",
        "b_peak_max" | "b_peak_min" | "b_sat" => "T",
        "gap" | "l_g" | "l_e" | "d" | "d_outer" | "thickness" | "insulation" | "length"
        | "height" | "distance" => "m",
        "a_e" | "area" => "m²",
        "v_e" => "m³",
        "rho_20" => "Ω·m",
        "p_out" | "p" => "W",
        "psi" => "Wb",
        "q" => "C",
        _ => return None,
    })
}

/// A value for display: a number with SI prefix and the unit of its key ([`unit_of_key`]),
/// a string in quotes, an object or array as compact JSON (shortened after 80 characters).
pub fn format_value(path: &JsonPath, v: &Value) -> String {
    match v {
        Value::Number(n) => match (n.as_f64(), path.leaf_key().and_then(unit_of_key)) {
            (Some(x), Some(unit)) => format_quantity(x, unit),
            _ => n.to_string(),
        },
        Value::String(s) => format!("\"{s}\""),
        other => {
            let s = other.to_string();
            if s.chars().count() > 80 {
                let cut: String = s.chars().take(77).collect();
                format!("{cut}…")
            } else {
                s
            }
        }
    }
}

/// Values of one field to show side by side (old and new, or both sides of a conflict): as
/// [`format_value`], but values that differ also look different. Numbers get as many significant
/// digits as that takes (`200 kHz → 200.01 kHz`), long objects and arrays are shown from the
/// first place where they differ.
pub fn format_values<const N: usize>(
    path: &JsonPath,
    values: [Option<&Value>; N],
) -> [Option<String>; N] {
    let clear = |shown: &[Option<String>; N]| {
        (0..N).all(|i| (0..i).all(|k| values[i] == values[k] || shown[i] != shown[k]))
    };
    let mut shown = values.map(|v| v.map(|v| format_value(path, v)));
    if clear(&shown) {
        return shown;
    }
    if let Some(unit) = path.leaf_key().and_then(unit_of_key) {
        // 17 significant digits tell any two doubles apart.
        for digits in 5..=17 {
            shown = values.map(|v| {
                v.map(|v| match v.as_f64() {
                    Some(x) => format_digits(x, unit, digits),
                    None => format_value(path, v),
                })
            });
            if clear(&shown) {
                return shown;
            }
        }
    }
    let texts = values.map(|v| v.map(|v| v.to_string().chars().collect::<Vec<char>>()));
    // A window onto the texts, from a little before a place where two of them differ.
    let window = |same: usize| {
        let start = same.saturating_sub(20);
        texts.each_ref().map(|t| {
            t.as_ref().map(|t| {
                let part: String = t.iter().skip(start).take(77).collect();
                let before = if start > 0 { "…" } else { "" };
                let after = if t.len() > start + 77 { "…" } else { "" };
                format!("{before}{part}{after}")
            })
        })
    };
    let mut places: Vec<usize> = Vec::new();
    for i in 0..N {
        for k in 0..i {
            if let (Some(a), Some(b)) = (&texts[i], &texts[k]) {
                if a != b {
                    places.push(a.iter().zip(b).take_while(|(a, b)| a == b).count());
                }
            }
        }
    }
    places.sort_unstable();
    // Three texts can differ in two places that no window shows together. Then the last pair
    // counts: in a conflict both sides, which one has to choose from.
    let last = match N {
        0 | 1 => None,
        _ => match (&texts[N - 1], &texts[N - 2]) {
            (Some(a), Some(b)) if a != b => {
                Some(a.iter().zip(b).take_while(|(a, b)| a == b).count())
            }
            _ => None,
        },
    };
    places
        .iter()
        .map(|&p| window(p))
        .find(|w| clear(w))
        .unwrap_or_else(|| window(last.or(places.first().copied()).unwrap_or(0)))
}

/// `x` in `unit` with an SI prefix (p … G) and at most 4 significant digits: `200 kHz`,
/// `3 mΩ`, `48 V`. Units that take no prefix (°C, K/W, J/K, m², m³, Ω·m) are written plain.
pub fn format_quantity(x: f64, unit: &str) -> String {
    format_digits(x, unit, 4)
}

/// [`format_quantity`] with at most `significant` significant digits (4 … 17).
fn format_digits(x: f64, unit: &str, significant: usize) -> String {
    if !x.is_finite() {
        return format!("{x} {unit}");
    }
    let plain = matches!(unit, "°C" | "K/W" | "J/K" | "m²" | "m³" | "Ω·m");
    const PREFIXES: [(f64, &str); 8] = [
        (1e9, "G"),
        (1e6, "M"),
        (1e3, "k"),
        (1.0, ""),
        (1e-3, "m"),
        (1e-6, "µ"),
        (1e-9, "n"),
        (1e-12, "p"),
    ];
    let (scale, prefix) = if plain || x == 0.0 {
        (1.0, "")
    } else {
        let a = x.abs();
        PREFIXES
            .iter()
            .copied()
            .find(|(s, _)| a >= *s * 0.999_95)
            .unwrap_or((1e-12, "p"))
    };
    let y = x / scale;
    // `significant` digits, trailing zeros removed.
    let digits = if y.abs() >= 1000.0 {
        0
    } else if y.abs() >= 100.0 {
        1
    } else if y.abs() >= 10.0 {
        2
    } else if y.abs() >= 1.0 || y == 0.0 {
        3
    } else {
        // Only a unit without prefix (0.0004 K/W) or a value below 1 p gets here.
        (3 - y.abs().log10().floor() as i32).clamp(3, 12) as usize
    } + significant.saturating_sub(4);
    let mut s = format!("{y:.digits$}");
    if s.contains('.') {
        s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    if s == "-0" {
        s = "0".into();
    }
    format!("{s} {prefix}{unit}")
}

// ---------------------------------------------------------------------------------------------
// Merge

/// A value changed differently on both sides, ready to show ([`merge_file`]).
#[derive(Debug, Clone, PartialEq)]
pub struct FileConflict {
    /// Location in the file; also the key of its resolution in [`merge_file`].
    pub path: String,
    /// The common ancestor's value, formatted; `None` if both sides added it.
    pub base: Option<String>,
    /// The local value ("mine"), formatted; `None` if removed locally.
    pub ours: Option<String>,
    /// The incoming value ("theirs"), formatted; `None` if removed on the other side.
    pub theirs: Option<String>,
}

impl FileConflict {
    fn from_conflict(c: &Conflict) -> Self {
        let values = [c.base.as_ref(), c.ours.as_ref(), c.theirs.as_ref()];
        let [base, ours, theirs] = format_values(&c.path, values);
        FileConflict {
            path: c.path.to_string(),
            base,
            ours,
            theirs,
        }
    }
}

/// Result of [`merge_file`].
#[derive(Debug, Clone, PartialEq)]
pub enum FileMerge {
    /// Merged; the canonical file content.
    Clean(String),
    /// Some values were changed differently on both sides; resolve each (by its path) and
    /// merge again.
    Conflicts(Vec<FileConflict>),
    /// Every change merged, but the combination is not a valid file (e.g. one side removed a
    /// part that the other side started to use); the text says why. The file has to be taken
    /// from one side (or both kept as copies).
    Invalid(String),
}

/// Merges the changes from `base` to `ours` and from `base` to `theirs` of one workspace file
/// of kind `kind` by meaning ([`jouleon_library::merge::merge3`]), with `resolutions` (path
/// text → side) applied to conflicts, and writes the result canonically (project:
/// [`ProjectDocument::to_json`], library record: [`jouleon_library::write_record`],
/// manifest: [`WorkspaceManifest::to_json`]). `base` is `None` when both sides added the file.
///
/// # Errors
///
/// [`IoError::Json`] if an input is not JSON, [`IoError::Unsupported`] for
/// [`WorkspaceFileKind::Other`] (merged by Git as text).
pub fn merge_file(
    kind: WorkspaceFileKind,
    base: Option<&str>,
    ours: &str,
    theirs: &str,
    resolutions: &BTreeMap<String, Side>,
) -> Result<FileMerge, IoError> {
    if kind == WorkspaceFileKind::Other {
        return Err(IoError::Unsupported(
            "only project, library and manifest files merge by meaning".into(),
        ));
    }
    let b: Value = match base {
        Some(s) => serde_json::from_str(s)?,
        None => Value::Object(Default::default()),
    };
    let o: Value = serde_json::from_str(ours)?;
    let t: Value = serde_json::from_str(theirs)?;
    let m = merge::merge3_resolved(&b, &o, &t, &|c| {
        resolutions.get(&c.path.to_string()).copied()
    });
    if !m.conflicts.is_empty() {
        return Ok(FileMerge::Conflicts(
            m.conflicts
                .iter()
                .map(FileConflict::from_conflict)
                .collect(),
        ));
    }
    Ok(match canonical(kind, &m.value.to_string()) {
        Ok(s) => FileMerge::Clean(s),
        Err(e) => FileMerge::Invalid(e),
    })
}

/// Parses `json` as a file of kind `kind` and writes it canonically; the error text if it is
/// not a valid file of that kind.
pub fn canonical(kind: WorkspaceFileKind, json: &str) -> Result<String, String> {
    match kind {
        WorkspaceFileKind::Project => ProjectDocument::from_json(json)
            .and_then(|d| d.to_json())
            .map_err(|e| e.to_string()),
        WorkspaceFileKind::LibraryRecord => jouleon_library::read_record(json)
            .and_then(|r| jouleon_library::write_record(&r))
            .map_err(|e| e.to_string()),
        WorkspaceFileKind::Manifest => WorkspaceManifest::from_json(json)
            .and_then(|m| m.to_json())
            .map_err(|e| e.to_string()),
        WorkspaceFileKind::Other => Ok(json.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantities_get_si_prefixes() {
        let cases = [
            (200e3, "Hz", "200 kHz"),
            (250e3, "Hz", "250 kHz"),
            (0.003, "Ω", "3 mΩ"),
            (48.0, "V", "48 V"),
            (4.7e-6, "H", "4.7 µH"),
            (1.0e-9, "F", "1 nF"),
            (1234.5, "W", "1.234 kW"),
            (40.0, "°C", "40 °C"),
            (0.35, "K/W", "0.35 K/W"),
            (0.0004, "K/W", "0.0004 K/W"),
            (0.012345, "K/W", "0.01235 K/W"),
            (0.0, "A", "0 A"),
            (-12.0, "V", "-12 V"),
            (999.99, "V", "1 kV"),
            (1.5e-13, "F", "0.15 pF"),
            (6.142e-6, "m³", "0.000006142 m³"),
        ];
        for (x, u, want) in cases {
            assert_eq!(format_quantity(x, u), want, "{x} {u}");
        }
    }

    #[test]
    fn different_values_look_different() {
        use jouleon_library::merge::PathSegment;
        use serde_json::json;
        let at = |key: &str| JsonPath(vec![PathSegment::Key(key.into())]);
        let show = |key: &str, a: Value, b: Value| {
            format_values(&at(key), [Some(&a), Some(&b)]).map(Option::unwrap)
        };
        let f = |a: f64, b: f64| show("f_sw", json!(a), json!(b));
        assert_eq!(f(200e3, 250e3), ["200 kHz", "250 kHz"]);
        assert_eq!(f(200e3, 200_010.0), ["200 kHz", "200.01 kHz"]);
        assert_eq!(f(100e3, 99_999.0), ["100 kHz", "99.999 kHz"]);
        assert_eq!(f(2e5, 2e5), ["200 kHz", "200 kHz"]);
        // Neighbouring doubles, over the whole range of the prefixes.
        for x in [1.5e-13_f64, 4.7e-6, 0.1, 48.0, 999.99, 200e3, 3e12] {
            let [a, b] = f(x, f64::from_bits(x.to_bits() + 1));
            assert_ne!(a, b, "{x}");
        }
        // Without a unit all digits are there anyway.
        assert_eq!(show("n", json!(1.00001), json!(1.0)), ["1.00001", "1.0"]);
        // Long lists: the place of the difference, not twice the same beginning.
        let list = |last: f64| {
            let mut v = vec![1.25; 60];
            v.push(last);
            json!(v)
        };
        let [a, b] = show("samples", list(2.0), list(3.0));
        assert!(a.starts_with('…') && a.ends_with("1.25,2.0]"), "{a}");
        assert!(b.starts_with('…') && b.ends_with("1.25,3.0]"), "{b}");
        // A conflict in two places far apart: both sides are told apart, not one from the base.
        let list = |first: f64, last: f64| {
            let mut v = vec![1.25; 120];
            (v[0], v[119]) = (first, last);
            json!(v)
        };
        let (base, ours, theirs) = (list(1.0, 1.0), list(2.0, 2.0), list(2.0, 3.0));
        let [_, ours, theirs] =
            format_values(&at("samples"), [Some(&base), Some(&ours), Some(&theirs)]);
        assert!(ours.unwrap().ends_with("1.25,2.0]"));
        assert!(theirs.unwrap().ends_with("1.25,3.0]"));
        // One side without a value.
        let v = json!(1e3);
        assert_eq!(
            format_values(&at("f_sw"), [Some(&v), None]),
            [Some("1 kHz".to_string()), None]
        );
    }

    #[test]
    fn slugs_are_file_safe() {
        assert_eq!(project_slug("Buck 48→12 V"), "buck-48-12-v");
        assert_eq!(project_slug("Größe Ü"), "groesse-ue");
        assert_eq!(project_slug("  ...  "), "project");
        assert_eq!(project_path("DAB"), "projects/dab.jouleon");
        assert!(project_slug(&"x".repeat(200)).len() <= 60);
    }

    #[test]
    fn file_kinds_by_path() {
        use WorkspaceFileKind::*;
        assert_eq!(file_kind("jouleon-workspace.json"), Manifest);
        assert_eq!(file_kind("projects/a.jouleon"), Project);
        assert_eq!(file_kind("library\\parts\\x.json"), LibraryRecord);
        assert_eq!(file_kind("README.md"), Other);
        assert_eq!(file_kind("notes.json"), Other);
    }

    #[test]
    fn manifest_round_trip_and_checks() {
        let mut m = WorkspaceManifest::new("Team");
        m.libraries.push(PinnedLibrary {
            name: "team-parts".into(),
            url: "https://example.com/team-parts.git".into(),
            tag: "library/v1.0.0".into(),
        });
        let s = m.to_json().unwrap();
        assert!(s.starts_with("{\n  \"format_version\": 1,\n  \"name\": \"Team\""));
        assert_eq!(WorkspaceManifest::from_json(&s).unwrap(), m);
        let mut bad = m.clone();
        bad.libraries[0].name = "../x".into();
        assert!(bad.to_json().is_err());
        let mut dup = m.clone();
        dup.libraries.push(dup.libraries[0].clone());
        assert!(dup.validate().is_err());
        assert!(matches!(
            WorkspaceManifest::from_json(
                &s.replace("\"format_version\": 1", "\"format_version\": 2")
            ),
            Err(IoError::UnsupportedVersion(2))
        ));
        assert!(WorkspaceManifest::from_json("{}").is_err());
    }
}
