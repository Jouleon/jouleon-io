//! Hand-placed schematic of the phase-shifted full bridge template study.
//!
//! **Stub** (V23-INT-01): returns [`IoError::Unsupported`] until V23-CORE-04 lays out the
//! schematic (fixed, readable placement with the operating-point values and the study's
//! parts).

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the phase-shifted full bridge `study` (a [`Study::FullBridge`]).
///
/// # Errors
///
/// [`IoError::Unsupported`] until V23-CORE-04 implements it.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    debug_assert!(matches!(study, Study::FullBridge { .. }));
    Err(IoError::Unsupported(
        "the schematic of the phase-shifted full bridge template is not laid out yet (V23-CORE-04)"
            .into(),
    ))
}
