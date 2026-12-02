//! Hand-placed schematic of the dual active bridge template study.
//!
//! **Stub** (V23-INT-01): returns [`IoError::Unsupported`] until V23-CORE-03 lays out the
//! schematic (fixed, readable placement with the operating-point values and the study's
//! parts).

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the dual active bridge `study` (a [`Study::Dab`]).
///
/// # Errors
///
/// [`IoError::Unsupported`] until V23-CORE-03 implements it.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    debug_assert!(matches!(study, Study::Dab { .. }));
    Err(IoError::Unsupported(
        "the schematic of the dual active bridge template is not laid out yet (V23-CORE-03)".into(),
    ))
}
