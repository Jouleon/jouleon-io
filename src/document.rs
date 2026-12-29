//! A project together with the component definitions it embeds (format version 7).
//!
//! [`ProjectDocument`] is the whole content of a `.jouleon` file: the [`Project`] inputs and
//! the optional `components` section, a `jouleon_library::Library` (the same record types and
//! the same JSON shape as the user library file `user_library.json` written by the datasheet
//! import, without its `format_version`). A placement's `library_id` is looked up first in the
//! project's components and then in the built-in library ([`resolve_component`]); an embedded
//! component must not reuse the id of a built-in example part ([`validate_components`]). A real
//! part number may be in both; then the project's own record counts.

use jouleon_library::datasheet::LibraryRecord;
use jouleon_library::{Library, Switch};
use serde::Serialize;

use crate::{read_document, write_json, IoError, PartKind, PartRef, Project};

/// Library file format version whose record shape the `components` section of a project file
/// of format version 7 uses (`jouleon_library::FORMAT_VERSION` 2: `parts` and `igbts`).
///
/// The section is read with `jouleon_library::read_library` at this version, so a later
/// library format does not silently reinterpret a stored project. Project format 22 adds the optional
/// temperature coefficients of the switching energies (library format 5) to the records.
pub const COMPONENTS_LIBRARY_VERSION: u32 = 2;

/// Where a component id was found by [`resolve_component`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentOrigin {
    /// Embedded in the project file (`components` section, format version 7).
    Project,
    /// Compiled into Jouleon (`jouleon_library::builtin`, `builtin_igbts`).
    Builtin,
}

/// A component record found by [`resolve_component`], with where it came from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedComponent {
    /// Project component or built-in part.
    pub origin: ComponentOrigin,
    /// The record (MOSFET-like switch or IGBT switch position), with its `source`.
    pub record: LibraryRecord,
}

impl ResolvedComponent {
    /// The record's id.
    pub fn id(&self) -> &str {
        self.record.id()
    }

    /// `true` if a placement of `kind` may use this record: a MOSFET record for `mosfet`, an
    /// IGBT record for `igbt` and for `diode` (the antiparallel diode of the IGBT position).
    pub fn fits(&self, kind: PartKind) -> bool {
        matches!(
            (&self.record, kind),
            (LibraryRecord::Mosfet(_), PartKind::Mosfet)
                | (LibraryRecord::Igbt(_), PartKind::Igbt | PartKind::Diode)
        )
    }
}

/// Looks up a component id: first in `components` (the project's embedded records), then in
/// the built-in library (`jouleon_library::find`, then `find_igbt`). `None` if neither has it.
///
/// This is the lookup [`crate::evaluate_document`] uses for every placement; pass
/// `&Library::default()` for a project without embedded components.
pub fn resolve_component(components: &Library, id: &str) -> Option<ResolvedComponent> {
    if let Some(record) = components.record(id) {
        return Some(ResolvedComponent {
            origin: ComponentOrigin::Project,
            record,
        });
    }
    builtin_record(id).map(|record| ResolvedComponent {
        origin: ComponentOrigin::Builtin,
        record,
    })
}

/// The built-in record with this id (MOSFET first, then IGBT).
fn builtin_record(id: &str) -> Option<LibraryRecord> {
    jouleon_library::find(id)
        .map(LibraryRecord::Mosfet)
        .or_else(|| jouleon_library::find_igbt(id).map(LibraryRecord::Igbt))
}

/// Checks the embedded components of a project:
///
/// - every record passes `jouleon_library::validate_library` (provenance rules: a source on
///   every record, `example-*` ids only for example records; IGBT value ranges; ids unique
///   across `parts` and `igbts`);
/// - every number of a MOSFET record is finite (so that the file round trip is lossless);
/// - no component id is also the id of a built-in example part. The part number of a real built-in
///   part is allowed: a project may have been stored with its own record before the library got
///   that part, and then the project's record counts ([`resolve_component`]).
///
/// # Errors
///
/// [`IoError::Invalid`] naming the component and the rule.
pub fn validate_components(components: &Library) -> Result<(), IoError> {
    jouleon_library::validate_library(components)
        .map_err(|e| IoError::Invalid(format!("components: {e}")))?;
    for s in &components.parts {
        check_switch_finite(s)?;
    }
    let ids = components
        .parts
        .iter()
        .map(|s| s.id.as_str())
        .chain(components.igbts.iter().map(|r| r.id.as_str()));
    for id in ids {
        if builtin_record(id).is_some() && jouleon_library::is_example_id(id) {
            return Err(IoError::Invalid(format!(
                "components: id \"{id}\" is already used by a part of the built-in library; \
                 give the embedded component a different id"
            )));
        }
    }
    Ok(())
}

/// Every number of a MOSFET record is finite.
fn check_switch_finite(s: &Switch) -> Result<(), IoError> {
    let e = &s.electrical;
    let numbers = [
        ("v_ds_max", s.v_ds_max),
        ("electrical.r_ds_on_25", e.r_ds_on_25),
        ("electrical.r_ds_on_tc", e.r_ds_on_tc),
        ("electrical.e_on_ref", e.e_on_ref),
        ("electrical.e_off_ref", e.e_off_ref),
        ("electrical.i_ref", e.i_ref),
        ("electrical.v_ref", e.v_ref),
        ("electrical.e_on_tc", e.e_on_tc),
        ("electrical.e_off_tc", e.e_off_tc),
    ];
    if let Some((name, x)) = numbers.iter().find(|(_, x)| !x.is_finite()) {
        return Err(IoError::Invalid(format!(
            "components: part \"{}\": {name} = {x} is not a finite number",
            s.id
        )));
    }
    if let Some(k) = s
        .z_th_jc
        .elements
        .iter()
        .position(|el| !(el.r.is_finite() && el.tau.is_finite()))
    {
        return Err(IoError::Invalid(format!(
            "components: part \"{}\": z_th_jc.elements[{k}] has a non-finite value",
            s.id
        )));
    }
    Ok(())
}

/// The whole content of a project file (format version 7): the project inputs and the
/// component definitions embedded in it.
///
/// Use this type instead of [`Project`] wherever a file may hold user components (datasheet
/// imports): [`ProjectDocument::from_json`] reads every format version (older files have no
/// components), [`ProjectDocument::to_json`] writes version 7 with the `components` section
/// (omitted when empty), and [`crate::evaluate_document`] evaluates with them. The round trip
/// `to_json` → `from_json` is lossless and `to_json` of the result is byte-identical.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectDocument {
    /// Parts, thermal setup, study and simulation settings.
    pub project: Project,
    /// Component records embedded in the project (file key `components`); empty for a
    /// project that uses only built-in parts and for every file older than version 7.
    pub components: Library,
}

impl From<Project> for ProjectDocument {
    /// A document without embedded components.
    fn from(project: Project) -> Self {
        ProjectDocument {
            project,
            components: Library::default(),
        }
    }
}

impl ProjectDocument {
    /// Reads a project file of any supported version (1 to [`crate::FORMAT_VERSION`]) and
    /// migrates it to the current one; files older than version 7 have no components.
    ///
    /// # Errors
    ///
    /// As [`Project::from_json`] (a file of a newer format version is
    /// [`IoError::UnsupportedVersion`], see [`IoError::is_newer_version`]), plus
    /// [`IoError::Invalid`] for a `components` section that is malformed, fails
    /// [`validate_components`], or appears in a file older than version 7. Never panics.
    pub fn from_json(s: &str) -> Result<Self, IoError> {
        let (project, components) = read_document(s)?;
        let doc = ProjectDocument {
            project,
            components,
        };
        doc.validate()?;
        Ok(doc)
    }

    /// Writes the document as a current-version file: [`Project::to_json`] plus the
    /// `components` section as the last key when there are components.
    ///
    /// # Errors
    ///
    /// [`IoError::Invalid`] if [`ProjectDocument::validate`] fails, so that every written file
    /// opens again.
    pub fn to_json(&self) -> Result<String, IoError> {
        validate_components(&self.components)?;
        write_json(&self.project, &self.project.simulation, &self.components)
    }

    /// [`Project::validate`] and [`validate_components`].
    pub fn validate(&self) -> Result<(), IoError> {
        self.project.validate()?;
        validate_components(&self.components)
    }

    /// [`resolve_component`] against this project's components and the built-in library.
    pub fn resolve_component(&self, id: &str) -> Option<ResolvedComponent> {
        resolve_component(&self.components, id)
    }

    /// Every placement of the project with the component its `library_id` resolves to
    /// (`None` for an unknown id), in the order of [`Project::parts`]. Does not check that the
    /// record fits the placement kind ([`ResolvedComponent::fits`]).
    pub fn resolve_parts(&self) -> Vec<(&PartRef, Option<ResolvedComponent>)> {
        self.project
            .parts
            .iter()
            .map(|p| (p, self.resolve_component(&p.library_id)))
            .collect()
    }
}
