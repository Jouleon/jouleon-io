//! Hand-placed schematic of the boost converter template study.
//!
//! **Stub** (V23-INT-01): returns [`IoError::Unsupported`] until V23-CORE-02 lays out the
//! schematic (fixed, readable placement with the operating-point values and the study's
//! parts).

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the boost converter `study` (a [`Study::Boost`]).
///
/// # Errors
///
/// [`IoError::Unsupported`] until V23-CORE-02 implements it.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    debug_assert!(matches!(study, Study::Boost { .. }));
    Err(IoError::Unsupported(
        "the schematic of the boost converter template is not laid out yet (V23-CORE-02)".into(),
    ))
}
