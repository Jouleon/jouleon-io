//! Format version 4 and its migration to version 5.
//!
//! These types are frozen: they describe files that already exist on disk. Never change them;
//! add a new version instead. Version 5 added the optional buck `inductor` and moved the
//! `simulation` section into [`Project`]; the building blocks that did not change (parts,
//! thermal setup, operating points, [`Simulation`]) are shared with the current types. If a
//! later version changes one of them, copy its v4 form here first.

use jouleon_core::topology::{B6OperatingPoint, BuckOperatingPoint, HalfBridgeOperatingPoint};
use serde::Deserialize;

use crate::{PartRef, Project, Simulation, Study, ThermalSetup, UnitSystem};

/// A version 4 project (without the `format_version` key).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct ProjectV4 {
    pub name: String,
    #[serde(default)]
    pub units: UnitSystem,
    pub parts: Vec<PartRef>,
    pub thermal: ThermalSetup,
    pub study: StudyV4,
    /// Optional; absent means analytic.
    #[serde(default)]
    pub simulation: Simulation,
}

/// Version 3 and 4 study kinds (no inductor).
// One study per project; see the note on `Study`.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum StudyV4 {
    Buck {
        operating_point: BuckOperatingPoint,
        high_side: String,
        low_side: String,
    },
    HalfBridge {
        operating_point: HalfBridgeOperatingPoint,
        high_side: String,
        low_side: String,
    },
    B6 {
        operating_point: B6OperatingPoint,
        igbts: [String; 6],
        diodes: [String; 6],
    },
}

impl ProjectV4 {
    /// Migrates to version 5: every field is kept, the simulation section moves into the
    /// project and a buck study has no inductor (an `inductor` key in a v4 study is an unknown
    /// extra key and is ignored).
    pub(crate) fn migrate(self) -> Project {
        Project {
            name: self.name,
            units: self.units,
            parts: self.parts,
            thermal: self.thermal,
            study: match self.study {
                StudyV4::Buck {
                    operating_point,
                    high_side,
                    low_side,
                } => Study::Buck {
                    operating_point: operating_point.into(),
                    high_side,
                    low_side,
                    inductor: None,
                    schematic: None,
                },
                StudyV4::HalfBridge {
                    operating_point,
                    high_side,
                    low_side,
                } => Study::HalfBridge {
                    operating_point,
                    high_side,
                    low_side,
                    inductor: None,
                    schematic: None,
                },
                StudyV4::B6 {
                    operating_point,
                    igbts,
                    diodes,
                } => Study::B6 {
                    operating_point,
                    igbts,
                    diodes,
                    schematic: None,
                },
            },
            simulation: self.simulation,
            load_profile: None,
            optimizer: None,
            transformer: None,
            sweep: None,
        }
    }
}
