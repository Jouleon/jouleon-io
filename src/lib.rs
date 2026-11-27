//! # jouleon-io
//!
//! Project file format. A `.jouleon` file is JSON in phase 0; it becomes a ZIP container with
//! JSON plus binary results later. Every file carries a format version so that old projects
//! can be migrated.

use jouleon_core::topology::BuckOperatingPoint;
use serde::{Deserialize, Serialize};

/// Current project format version.
pub const FORMAT_VERSION: u32 = 1;

/// A Jouleon project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub format_version: u32,
    pub name: String,
    pub study: Study,
}

/// The kind of study in a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Study {
    Buck {
        operating_point: BuckOperatingPoint,
        high_side: String,
        low_side: String,
        t_ambient: f64,
        r_th_case_ambient: f64,
    },
}

#[derive(Debug)]
pub enum IoError {
    Json(serde_json::Error),
    UnsupportedVersion(u32),
}

impl std::fmt::Display for IoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IoError::Json(e) => write!(f, "invalid project file: {e}"),
            IoError::UnsupportedVersion(v) => write!(f, "unsupported project format version {v}"),
        }
    }
}

impl std::error::Error for IoError {}

impl Project {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("project is always serializable")
    }

    pub fn from_json(s: &str) -> Result<Self, IoError> {
        let p: Project = serde_json::from_str(s).map_err(IoError::Json)?;
        if p.format_version > FORMAT_VERSION {
            return Err(IoError::UnsupportedVersion(p.format_version));
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let p = Project {
            format_version: FORMAT_VERSION,
            name: "Buck 48→12 V".into(),
            study: Study::Buck {
                operating_point: BuckOperatingPoint {
                    v_in: 48.0,
                    v_out: 12.0,
                    i_out: 20.0,
                    i_ripple: 4.0,
                    f_sw: 200e3,
                },
                high_side: "example-si-100v".into(),
                low_side: "example-si-100v".into(),
                t_ambient: 40.0,
                r_th_case_ambient: 1.5,
            },
        };
        assert_eq!(Project::from_json(&p.to_json()).unwrap(), p);
    }

    #[test]
    fn newer_version_is_rejected() {
        let s = r#"{"format_version": 99, "name": "x", "study": {"type": "buck", "operating_point": {"v_in": 2, "v_out": 1, "i_out": 1, "i_ripple": 0, "f_sw": 1}, "high_side": "a", "low_side": "a", "t_ambient": 25, "r_th_case_ambient": 1}}"#;
        assert!(matches!(
            Project::from_json(s),
            Err(IoError::UnsupportedVersion(99))
        ));
    }
}
