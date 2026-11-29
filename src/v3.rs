//! Format version 3 and its migration to version 4.
//!
//! Version 4 added only the top-level `simulation` section; the project inputs of a v3 file
//! (parts, thermal setup, study with buck, half bridge and B6) have exactly the shape of the
//! current [`Project`], so the frozen v3 type wraps it. If a later version changes one of the
//! building blocks of [`Project`], copy its v3 form here first.

use serde::Deserialize;

use crate::{Project, ProjectFile, Simulation};

/// A version 3 project (without the `format_version` key).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(transparent)]
pub(crate) struct ProjectV3(pub Project);

impl ProjectV3 {
    /// Migrates to version 4: the project inputs are kept unchanged and the simulation
    /// section is [`Simulation::default`] (mode `analytic`, no options), which is what a v3
    /// file meant. A `simulation` key in a v3 file is an unknown extra key and is ignored.
    pub(crate) fn migrate(self) -> ProjectFile {
        ProjectFile {
            project: self.0,
            simulation: Simulation::default(),
        }
    }
}
