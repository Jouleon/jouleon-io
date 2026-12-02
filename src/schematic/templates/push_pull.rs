//! Hand-placed schematic of the push-pull converter template study.
//!
//! **Stub** (V23-INT-01): returns [`IoError::Unsupported`] until V23-CORE-05 lays out the
//! schematic (fixed, readable placement with the operating-point values and the study's
//! parts).

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the push-pull converter `study` (a [`Study::PushPull`]).
///
/// # Errors
///
/// [`IoError::Unsupported`] until V23-CORE-05 implements it.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    debug_assert!(matches!(study, Study::PushPull { .. }));
    Err(IoError::Unsupported(
        "the schematic of the push-pull converter template is not laid out yet (V23-CORE-05)"
            .into(),
    ))
}
