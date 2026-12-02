//! Hand-placed schematic of the B6 inverter template study.
//!
//! **Stub** (V23-INT-01): returns [`IoError::Unsupported`] until V23-IO-01 lays out the
//! schematic (fixed, readable placement with the operating-point values and the study's
//! parts).

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the B6 inverter `study` (a [`Study::B6`]).
///
/// # Errors
///
/// [`IoError::Unsupported`] until V23-IO-01 implements it.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    debug_assert!(matches!(study, Study::B6 { .. }));
    Err(IoError::Unsupported(
        "the schematic of the B6 inverter template is not laid out yet (V23-IO-01)".into(),
    ))
}
