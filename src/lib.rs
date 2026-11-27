//! # jouleon-io
//!
//! Project file format. A `.jouleon` file is JSON today; it becomes a ZIP container with
//! `project.json` plus binary results later. Every file carries an integer `format_version`;
//! older versions are migrated on load, newer ones are rejected with a clear error.
//!
//! The schema of the current version ([`FORMAT_VERSION`] = 2) and the migration history are
//! documented in `crates/jouleon-io/SCHEMA.md`. This crate only stores data: it holds no
//! physics and checks only structure (finite numbers, unique and resolvable ids), never
//! physical validity, which `jouleon-core` checks when it calculates.

mod v1;

use jouleon_core::thermal::{Cauer, Foster};
use jouleon_core::topology::BuckOperatingPoint;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Current project format version, written by [`Project::to_json`].
pub const FORMAT_VERSION: u32 = 2;

/// Oldest project format version that [`Project::from_json`] can still open (and migrate).
pub const OLDEST_SUPPORTED_VERSION: u32 = 1;

/// A Jouleon project (format version 2).
///
/// The format version is not a field: it is written by [`Project::to_json`] and checked by
/// [`Project::from_json`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// Display name of the project.
    pub name: String,
    /// Unit system of every number in the file. Only [`UnitSystem::Si`] exists.
    #[serde(default)]
    pub units: UnitSystem,
    /// Component placements used by the study and the thermal setup, referenced by
    /// [`PartRef::id`].
    pub parts: Vec<PartRef>,
    /// Thermal boundary conditions and mounting of the parts.
    pub thermal: ThermalSetup,
    /// What is calculated.
    pub study: Study,
}

/// Unit system marker of a project file.
///
/// Every number is SI (V, A, W, Ω, J, s, Hz, K/W, J/K); absolute temperatures are in °C and
/// temperature differences in K. The marker exists so that a later file can say otherwise
/// explicitly; an unknown value is rejected on load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitSystem {
    /// SI units, temperatures in °C.
    #[default]
    Si,
}

/// Device class of a placed part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    /// MOSFET / HEMT switch.
    Mosfet,
    /// IGBT switch.
    Igbt,
    /// Diode (free-wheeling or rectifier).
    Diode,
}

/// One placement of a library part in the project.
///
/// The project stores only the reference, not the part data, so that the library stays the
/// single source of datasheet values (and their provenance).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartRef {
    /// Placement id, unique in the project (e.g. `"high_side"`), not blank.
    pub id: String,
    /// Library id of the part (e.g. `"example-si-100v"`), not blank.
    pub library_id: String,
    /// Device class of the part.
    pub kind: PartKind,
}

/// Junction-to-case thermal model given in the project, overriding the library part's model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JunctionCase {
    /// Foster network (R in K/W, tau in s).
    Foster(Foster),
    /// Cauer ladder (R in K/W, C in J/K), first stage at the junction.
    Cauer(Cauer),
}

/// A device with its own path from case to ambient (e.g. its own heat sink).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceToAmbient {
    /// [`PartRef::id`] of the device.
    pub part: String,
    /// Case-to-ambient thermal resistance in K/W (interface plus heat sink).
    pub r_case_ambient: f64,
    /// Junction-to-case model; `None` uses the library part's model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub junction_case: Option<JunctionCase>,
}

/// A device mounted on the shared heat sink.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeatsinkMount {
    /// [`PartRef::id`] of the device.
    pub part: String,
    /// Case-to-sink thermal resistance (thermal interface material) in K/W.
    pub r_case_sink: f64,
    /// Junction-to-case model; `None` uses the library part's model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub junction_case: Option<JunctionCase>,
}

/// Thermal setup of the project. It maps to `jouleon_core::thermal::SharedHeatsink` (or one
/// thermal path per device); the mapping and all physics live in `jouleon-core`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThermalSetup {
    /// Every device has its own path to ambient (no thermal coupling between devices).
    PerDevice {
        /// Ambient temperature in °C.
        t_ambient: f64,
        /// One entry per device.
        devices: Vec<DeviceToAmbient>,
    },
    /// All listed devices sit on one heat sink.
    SharedHeatsink {
        /// Ambient temperature in °C.
        t_ambient: f64,
        /// Heat sink to ambient thermal resistance in K/W.
        r_sink_ambient: f64,
        /// Devices on the heat sink.
        devices: Vec<HeatsinkMount>,
    },
}

/// The kind of study in a project. New topologies (half-bridge, B6) are added as new
/// variants in a later format version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Study {
    /// Synchronous buck converter, simulation mode 1.
    Buck {
        /// Operating point (SI units, see [`BuckOperatingPoint`]).
        operating_point: BuckOperatingPoint,
        /// [`PartRef::id`] of the high-side switch.
        high_side: String,
        /// [`PartRef::id`] of the low-side switch.
        low_side: String,
    },
}

/// Errors when reading or writing a project file.
#[derive(Debug)]
pub enum IoError {
    /// The text is not valid JSON or does not match the schema of its version.
    Json(serde_json::Error),
    /// The file has no integer `format_version` key at the top level.
    MissingVersion,
    /// The file's format version is not supported: newer than [`FORMAT_VERSION`] (written by a
    /// newer Jouleon) or older than [`OLDEST_SUPPORTED_VERSION`].
    UnsupportedVersion(u64),
    /// The project is well-formed JSON but inconsistent (e.g. a dangling part id or a
    /// non-finite number); the text says where.
    Invalid(String),
}

impl std::fmt::Display for IoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IoError::Json(e) => write!(f, "invalid project file: {e}"),
            IoError::MissingVersion => {
                write!(f, "invalid project file: no integer \"format_version\"")
            }
            IoError::UnsupportedVersion(v) if *v > u64::from(FORMAT_VERSION) => write!(
                f,
                "project format version {v} is newer than this Jouleon supports \
                 (up to {FORMAT_VERSION}); update Jouleon to open it"
            ),
            IoError::UnsupportedVersion(v) => write!(
                f,
                "unsupported project format version {v} (supported: \
                 {OLDEST_SUPPORTED_VERSION} to {FORMAT_VERSION})"
            ),
            IoError::Invalid(msg) => write!(f, "invalid project: {msg}"),
        }
    }
}

impl std::error::Error for IoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            IoError::Json(e) => Some(e),
            _ => None,
        }
    }
}

impl From<serde_json::Error> for IoError {
    fn from(e: serde_json::Error) -> Self {
        IoError::Json(e)
    }
}

impl Project {
    /// Serialises the project as pretty JSON with `format_version` = [`FORMAT_VERSION`].
    ///
    /// Fails with [`IoError::Invalid`] if [`Project::validate`] fails, so that every written
    /// file opens again and the round trip is lossless.
    pub fn to_json(&self) -> Result<String, IoError> {
        self.validate()?;
        // The version goes first so that it is visible at the top of the file; the other keys
        // keep the declaration order of the structs (stable, diff-friendly output).
        #[derive(Serialize)]
        struct Envelope<'a> {
            format_version: u32,
            #[serde(flatten)]
            project: &'a Project,
        }
        Ok(serde_json::to_string_pretty(&Envelope {
            format_version: FORMAT_VERSION,
            project: self,
        })?)
    }

    /// Reads a project file of any supported version and migrates it to the current one.
    ///
    /// Unknown extra keys are ignored (forward compatibility within a version); wrong types,
    /// unknown enum tags and unknown unit systems are errors. Never panics on bad input.
    pub fn from_json(s: &str) -> Result<Self, IoError> {
        let mut value: Value = serde_json::from_str(s)?;
        let map = value.as_object_mut().ok_or(IoError::MissingVersion)?;
        let version = map
            .remove("format_version")
            .and_then(|v| v.as_u64())
            .ok_or(IoError::MissingVersion)?;
        let project = match version {
            1 => serde_json::from_value::<v1::ProjectV1>(value)?.migrate(),
            2 => serde_json::from_value::<Project>(value)?,
            v => return Err(IoError::UnsupportedVersion(v)),
        };
        project.validate()?;
        Ok(project)
    }

    /// Looks up a part placement by its [`PartRef::id`].
    pub fn part(&self, id: &str) -> Option<&PartRef> {
        self.parts.iter().find(|p| p.id == id)
    }

    /// Structural checks (no physics): part ids and library ids not blank, part ids unique,
    /// every id used by the study and the thermal setup refers to a part, each part appears
    /// at most once in the thermal setup, and every number is finite.
    pub fn validate(&self) -> Result<(), IoError> {
        let invalid = |m: String| Err(IoError::Invalid(m));
        for (k, p) in self.parts.iter().enumerate() {
            if p.id.trim().is_empty() {
                return invalid(format!("parts[{k}].id is blank"));
            }
            if p.library_id.trim().is_empty() {
                return invalid(format!("parts[{k}] ({}): library_id is blank", p.id));
            }
            if self.parts[..k].iter().any(|q| q.id == p.id) {
                return invalid(format!("parts[{k}]: duplicate part id \"{}\"", p.id));
            }
        }
        let resolve = |field: &str, id: &str| match self.part(id) {
            Some(_) => Ok(()),
            None => invalid(format!("{field} refers to unknown part \"{id}\"")),
        };
        let finite = |field: &str, x: f64| match x.is_finite() {
            true => Ok(()),
            false => invalid(format!("{field} = {x} is not a finite number")),
        };

        let (t_ambient, thermal_parts) = match &self.thermal {
            ThermalSetup::PerDevice { t_ambient, devices } => {
                for (k, d) in devices.iter().enumerate() {
                    finite(
                        &format!("thermal.devices[{k}].r_case_ambient"),
                        d.r_case_ambient,
                    )?;
                    check_junction_case(k, &d.junction_case)?;
                }
                (
                    *t_ambient,
                    devices.iter().map(|d| &d.part).collect::<Vec<_>>(),
                )
            }
            ThermalSetup::SharedHeatsink {
                t_ambient,
                r_sink_ambient,
                devices,
            } => {
                finite("thermal.r_sink_ambient", *r_sink_ambient)?;
                for (k, d) in devices.iter().enumerate() {
                    finite(&format!("thermal.devices[{k}].r_case_sink"), d.r_case_sink)?;
                    check_junction_case(k, &d.junction_case)?;
                }
                (*t_ambient, devices.iter().map(|d| &d.part).collect())
            }
        };
        finite("thermal.t_ambient", t_ambient)?;
        for (k, part) in thermal_parts.iter().enumerate() {
            resolve(&format!("thermal.devices[{k}].part"), part)?;
            if thermal_parts[..k].contains(part) {
                return invalid(format!(
                    "thermal.devices[{k}]: part \"{part}\" is listed twice"
                ));
            }
        }

        match &self.study {
            Study::Buck {
                operating_point: op,
                high_side,
                low_side,
            } => {
                for (name, x) in [
                    ("v_in", op.v_in),
                    ("v_out", op.v_out),
                    ("i_out", op.i_out),
                    ("i_ripple", op.i_ripple),
                    ("f_sw", op.f_sw),
                ] {
                    finite(&format!("study.operating_point.{name}"), x)?;
                }
                resolve("study.high_side", high_side)?;
                resolve("study.low_side", low_side)?;
            }
        }
        Ok(())
    }
}

/// Checks that every number of a stored junction-to-case model is finite.
fn check_junction_case(device: usize, jc: &Option<JunctionCase>) -> Result<(), IoError> {
    let pairs: Vec<(f64, f64)> = match jc {
        None => return Ok(()),
        Some(JunctionCase::Foster(f)) => f.elements.iter().map(|e| (e.r, e.tau)).collect(),
        Some(JunctionCase::Cauer(c)) => c.elements.iter().map(|e| (e.r, e.c)).collect(),
    };
    match pairs
        .iter()
        .position(|(a, b)| !(a.is_finite() && b.is_finite()))
    {
        None => Ok(()),
        Some(k) => Err(IoError::Invalid(format!(
            "thermal.devices[{device}].junction_case.elements[{k}] has a non-finite value"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jouleon_core::thermal::{CauerElement, FosterElement};

    fn op() -> BuckOperatingPoint {
        BuckOperatingPoint {
            v_in: 48.0,
            v_out: 12.0,
            i_out: 20.0,
            i_ripple: 4.0,
            f_sw: 200e3,
        }
    }

    fn part(id: &str, lib: &str, kind: PartKind) -> PartRef {
        PartRef {
            id: id.into(),
            library_id: lib.into(),
            kind,
        }
    }

    /// A project that uses every v2 element: shared heat sink, Foster and Cauer overrides,
    /// a library-model device, an IGBT and a diode placement.
    fn full_project() -> Project {
        Project {
            name: "Buck 48→12 V, shared sink".into(),
            units: UnitSystem::Si,
            parts: vec![
                part("hs", "example-si-100v", PartKind::Mosfet),
                part("ls", "example-gan-650v", PartKind::Mosfet),
                part("aux", "example-igbt", PartKind::Igbt),
                part("d", "example-diode", PartKind::Diode),
            ],
            thermal: ThermalSetup::SharedHeatsink {
                t_ambient: 40.0,
                r_sink_ambient: 0.35,
                devices: vec![
                    HeatsinkMount {
                        part: "hs".into(),
                        r_case_sink: 0.2,
                        junction_case: Some(JunctionCase::Foster(Foster {
                            elements: vec![
                                FosterElement { r: 0.1, tau: 1e-3 },
                                FosterElement {
                                    r: 0.3,
                                    tau: 0.1 + 0.2, // not exactly representable: tests ryu
                                },
                            ],
                        })),
                    },
                    HeatsinkMount {
                        part: "ls".into(),
                        r_case_sink: 0.25,
                        junction_case: Some(JunctionCase::Cauer(Cauer {
                            elements: vec![
                                CauerElement { r: 0.05, c: 0.01 },
                                CauerElement { r: 0.4, c: 1.5 },
                            ],
                        })),
                    },
                    HeatsinkMount {
                        part: "aux".into(),
                        r_case_sink: 1.0 / 3.0,
                        junction_case: None,
                    },
                ],
            },
            study: Study::Buck {
                operating_point: op(),
                high_side: "hs".into(),
                low_side: "ls".into(),
            },
        }
    }

    #[test]
    fn round_trip_is_lossless() {
        let p = full_project();
        let s = p.to_json().unwrap();
        assert!(s.trim_start().starts_with("{\n  \"format_version\": 2,"));
        let q = Project::from_json(&s).unwrap();
        assert_eq!(q, p);
        // Writing again gives the identical text.
        assert_eq!(q.to_json().unwrap(), s);
    }

    #[test]
    fn round_trip_per_device() {
        let p = Project {
            thermal: ThermalSetup::PerDevice {
                t_ambient: -20.5,
                devices: vec![DeviceToAmbient {
                    part: "hs".into(),
                    r_case_ambient: 1.5,
                    junction_case: None,
                }],
            },
            ..full_project()
        };
        assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
    }

    fn v2_text() -> String {
        full_project().to_json().unwrap()
    }

    fn edit(f: impl FnOnce(&mut Value)) -> String {
        let mut v: Value = serde_json::from_str(&v2_text()).unwrap();
        f(&mut v);
        v.to_string()
    }

    #[test]
    fn newer_version_is_rejected_with_clear_message() {
        let s = edit(|v| v["format_version"] = 3.into());
        let e = Project::from_json(&s).unwrap_err();
        assert!(matches!(e, IoError::UnsupportedVersion(3)));
        assert!(e.to_string().contains("newer"), "{e}");
        assert!(e.to_string().contains("update Jouleon"), "{e}");
    }

    #[test]
    fn version_zero_and_missing_version_are_rejected() {
        let s = edit(|v| v["format_version"] = 0.into());
        assert!(matches!(
            Project::from_json(&s),
            Err(IoError::UnsupportedVersion(0))
        ));
        for bad in [
            edit(|v| {
                v.as_object_mut().unwrap().remove("format_version");
            }),
            edit(|v| v["format_version"] = "2".into()),
            edit(|v| v["format_version"] = (-1).into()),
            edit(|v| v["format_version"] = 2.5.into()),
            "[]".into(),
            "42".into(),
        ] {
            assert!(
                matches!(Project::from_json(&bad), Err(IoError::MissingVersion)),
                "{bad}"
            );
        }
    }

    #[test]
    fn unknown_extra_keys_are_ignored() {
        let s = edit(|v| {
            v["future_key"] = "x".into();
            v["study"]["note"] = 1.into();
            v["parts"][0]["vendor"] = "y".into();
        });
        assert_eq!(Project::from_json(&s).unwrap(), full_project());
    }

    #[test]
    fn missing_units_defaults_to_si_and_unknown_units_fail() {
        let s = edit(|v| {
            v.as_object_mut().unwrap().remove("units");
        });
        assert_eq!(Project::from_json(&s).unwrap().units, UnitSystem::Si);
        let s = edit(|v| v["units"] = "imperial".into());
        assert!(matches!(Project::from_json(&s), Err(IoError::Json(_))));
    }

    #[test]
    fn wrong_types_and_unknown_tags_fail() {
        for bad in [
            edit(|v| v["study"]["operating_point"]["v_in"] = "48 V".into()),
            edit(|v| v["study"]["type"] = "flux_capacitor".into()),
            edit(|v| v["thermal"]["type"] = "liquid".into()),
            edit(|v| v["parts"][0]["kind"] = "triac".into()),
            edit(|v| v["thermal"]["devices"][0]["junction_case"]["type"] = "rc".into()),
            edit(|v| {
                v.as_object_mut().unwrap().remove("parts");
            }),
        ] {
            assert!(
                matches!(Project::from_json(&bad), Err(IoError::Json(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn dangling_and_duplicate_ids_fail() {
        for bad in [
            edit(|v| v["study"]["low_side"] = "nope".into()),
            edit(|v| v["thermal"]["devices"][1]["part"] = "nope".into()),
            edit(|v| v["thermal"]["devices"][1]["part"] = "hs".into()),
            edit(|v| v["parts"][1]["id"] = "hs".into()),
            edit(|v| v["parts"][2]["id"] = " ".into()),
            edit(|v| v["parts"][2]["library_id"] = "".into()),
        ] {
            assert!(
                matches!(Project::from_json(&bad), Err(IoError::Invalid(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn non_finite_numbers_cannot_be_written() {
        let mut p = full_project();
        if let ThermalSetup::SharedHeatsink { r_sink_ambient, .. } = &mut p.thermal {
            *r_sink_ambient = f64::NAN;
        }
        assert!(matches!(p.to_json(), Err(IoError::Invalid(_))));

        let mut p = full_project();
        let Study::Buck {
            operating_point, ..
        } = &mut p.study;
        operating_point.f_sw = f64::INFINITY;
        assert!(matches!(p.to_json(), Err(IoError::Invalid(_))));

        let mut p = full_project();
        if let ThermalSetup::SharedHeatsink { devices, .. } = &mut p.thermal {
            devices[1].junction_case = Some(JunctionCase::Cauer(Cauer {
                elements: vec![CauerElement {
                    r: f64::NEG_INFINITY,
                    c: 1.0,
                }],
            }));
        }
        assert!(matches!(p.to_json(), Err(IoError::Invalid(_))));
    }

    #[test]
    fn malformed_input_does_not_panic() {
        let text = v2_text();
        // Every prefix of a valid file (truncation) must give an error, never a panic.
        for (k, _) in text.char_indices() {
            assert!(Project::from_json(&text[..k]).is_err());
        }
        for bad in [
            "",
            " ",
            "null",
            "{",
            "{}",
            "\u{feff}",
            "{\"format_version\": 1}",
        ] {
            assert!(Project::from_json(bad).is_err(), "{bad:?}");
        }
        // Huge version number.
        let s = edit(|v| v["format_version"] = u64::MAX.into());
        assert!(matches!(
            Project::from_json(&s),
            Err(IoError::UnsupportedVersion(u64::MAX))
        ));
    }
}
