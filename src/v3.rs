//! Format version 3 and its migration to version 4.
//!
//! These types are frozen. Version 4 added only the top-level `simulation` section; the
//! project inputs of a v3 file have the shape of the v4 types in `v4`.

use serde::Deserialize;

use crate::v4::{ProjectV4, StudyV4};
use crate::{PartRef, Simulation, ThermalSetup, UnitSystem};

/// A version 3 project (without the `format_version` key).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct ProjectV3 {
    pub name: String,
    #[serde(default)]
    pub units: UnitSystem,
    pub parts: Vec<PartRef>,
    pub thermal: ThermalSetup,
    pub study: StudyV4,
}

impl ProjectV3 {
    /// Migrates to version 4: the project inputs are kept unchanged and the simulation
    /// section is [`Simulation::default`] (mode `analytic`, no options), which is what a v3
    /// file meant. A `simulation` key in a v3 file is an unknown extra key and is ignored.
    pub(crate) fn migrate(self) -> ProjectV4 {
        ProjectV4 {
            name: self.name,
            units: self.units,
            parts: self.parts,
            thermal: self.thermal,
            study: self.study,
            simulation: Simulation::default(),
        }
    }
}
