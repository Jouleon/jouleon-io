//! Format version 2 (phase 1) and its migration to version 3 (then on to 4 via `v3`).
//!
//! These types are frozen: they describe files that already exist on disk. Never change them;
//! add a new version instead. Version 3 only added study variants, so the v2 study enum is
//! frozen here while the unchanged building blocks (`PartRef`, `ThermalSetup`, ...) are shared
//! with the current version. If a later version changes one of those, copy its v2 form here
//! first.

use jouleon_core::topology::BuckOperatingPoint;
use serde::Deserialize;

use crate::v3::ProjectV3;
use crate::v4::StudyV4;
use crate::{PartRef, ThermalSetup, UnitSystem};

/// A version 2 project (without the `format_version` key).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct ProjectV2 {
    pub name: String,
    #[serde(default)]
    pub units: UnitSystem,
    pub parts: Vec<PartRef>,
    pub thermal: ThermalSetup,
    pub study: StudyV2,
}

/// Version 2 study kinds (buck only).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum StudyV2 {
    /// Synchronous buck; `high_side` / `low_side` are part ids.
    Buck {
        operating_point: BuckOperatingPoint,
        high_side: String,
        low_side: String,
    },
}

impl ProjectV2 {
    /// Migrates to version 3. Version 3 is a superset of version 2 (new study variants only),
    /// so every field is kept unchanged.
    pub(crate) fn migrate(self) -> ProjectV3 {
        ProjectV3 {
            name: self.name,
            units: self.units,
            parts: self.parts,
            thermal: self.thermal,
            study: match self.study {
                StudyV2::Buck {
                    operating_point,
                    high_side,
                    low_side,
                } => StudyV4::Buck {
                    operating_point,
                    high_side,
                    low_side,
                },
            },
        }
    }
}
