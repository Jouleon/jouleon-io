//! Hand-placed schematic of the CLLC resonant converter template study.
//!
//! **Stub** (V23-INT-01): returns [`IoError::Unsupported`] until V23-CORE-06 lays out the
//! schematic (fixed, readable placement with the operating-point values and the study's
//! parts).

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the CLLC resonant converter `study` (a [`Study::Cllc`]).
///
/// # Errors
///
/// [`IoError::Unsupported`] until V23-CORE-06 implements it.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    debug_assert!(matches!(study, Study::Cllc { .. }));
    Err(IoError::Unsupported(
        "the schematic of the CLLC resonant converter template is not laid out yet (V23-CORE-06)"
            .into(),
    ))
}
