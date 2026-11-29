//! Format version 1 (phase 0) and its migration to version 2 (then on to 3 and 4 via `v2`, `v3`).
//!
//! These types are frozen: they describe files that already exist on disk. Never change them;
//! add a new version instead.

use jouleon_core::topology::BuckOperatingPoint;
use serde::Deserialize;

use crate::v2::{ProjectV2, StudyV2};
use crate::{DeviceToAmbient, PartKind, PartRef, ThermalSetup, UnitSystem};

/// A version 1 project (without the `format_version` key).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct ProjectV1 {
    pub name: String,
    pub study: StudyV1,
}

/// Version 1 study kinds.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum StudyV1 {
    /// Buck converter. `high_side` / `low_side` are library ids, `t_ambient` in °C and
    /// `r_th_case_ambient` in K/W is the case-to-ambient resistance of *each* switch (each
    /// switch on its own heat sink; R_th,jc comes from the library part).
    Buck {
        operating_point: BuckOperatingPoint,
        high_side: String,
        low_side: String,
        t_ambient: f64,
        r_th_case_ambient: f64,
    },
}

/// Part id the migration gives the buck high-side switch.
pub(crate) const BUCK_HIGH_SIDE_ID: &str = "high_side";
/// Part id the migration gives the buck low-side switch.
pub(crate) const BUCK_LOW_SIDE_ID: &str = "low_side";

impl ProjectV1 {
    /// Migrates to version 2. The meaning is kept exactly:
    ///
    /// - each library id becomes a part placement (`high_side`, `low_side`, kind `mosfet`,
    ///   the only device class of version 1);
    /// - `r_th_case_ambient` becomes a per-device thermal setup with the same value for both
    ///   switches and the junction-to-case model taken from the library part;
    /// - `t_ambient` moves to the thermal setup.
    pub(crate) fn migrate(self) -> ProjectV2 {
        match self.study {
            StudyV1::Buck {
                operating_point,
                high_side,
                low_side,
                t_ambient,
                r_th_case_ambient,
            } => {
                let device = |part: &str| DeviceToAmbient {
                    part: part.into(),
                    r_case_ambient: r_th_case_ambient,
                    junction_case: None,
                };
                ProjectV2 {
                    name: self.name,
                    units: UnitSystem::Si,
                    parts: vec![
                        PartRef {
                            id: BUCK_HIGH_SIDE_ID.into(),
                            library_id: high_side,
                            kind: PartKind::Mosfet,
                        },
                        PartRef {
                            id: BUCK_LOW_SIDE_ID.into(),
                            library_id: low_side,
                            kind: PartKind::Mosfet,
                        },
                    ],
                    thermal: ThermalSetup::PerDevice {
                        t_ambient,
                        devices: vec![device(BUCK_HIGH_SIDE_ID), device(BUCK_LOW_SIDE_ID)],
                    },
                    study: StudyV2::Buck {
                        operating_point,
                        high_side: BUCK_HIGH_SIDE_ID.into(),
                        low_side: BUCK_LOW_SIDE_ID.into(),
                    },
                }
            }
        }
    }
}
