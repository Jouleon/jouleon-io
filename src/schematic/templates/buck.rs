//! Hand-placed schematic of the buck converter template study.
//!
//! **Stub** (V23-INT-01): returns [`IoError::Unsupported`] until V23-IO-01 lays out the
//! schematic (fixed, readable placement with the operating-point values and the study's
//! parts).

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the buck converter `study` (a [`Study::Buck`]).
///
/// # Errors
///
/// [`IoError::Unsupported`] until V23-IO-01 implements it.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    debug_assert!(matches!(study, Study::Buck { .. }));
    Err(IoError::Unsupported(
        "the schematic of the buck converter template is not laid out yet (V23-IO-01)".into(),
    ))
}
