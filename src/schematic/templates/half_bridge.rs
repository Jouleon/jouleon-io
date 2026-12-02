//! Hand-placed schematic of the half bridge template study.
//!
//! **Stub** (V23-INT-01): returns [`IoError::Unsupported`] until V23-IO-01 lays out the
//! schematic (fixed, readable placement with the operating-point values and the study's
//! parts).

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the half bridge `study` (a [`Study::HalfBridge`]).
///
/// # Errors
///
/// [`IoError::Unsupported`] until V23-IO-01 implements it.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    debug_assert!(matches!(study, Study::HalfBridge { .. }));
    Err(IoError::Unsupported(
        "the schematic of the half bridge template is not laid out yet (V23-IO-01)".into(),
    ))
}
