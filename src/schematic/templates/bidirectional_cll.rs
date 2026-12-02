//! Hand-placed schematic of the bidirectional CLL resonant converter template study: the
//! layout of the CLLC ([`super::cllc`], module docs there) without C_r2, with the series
//! capacitor C_s and winding 2 connected straight to leg d.

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the bidirectional CLL resonant converter `study` (a
/// [`Study::BidirectionalCll`]).
///
/// # Errors
///
/// [`IoError::Invalid`] for another study, [`IoError::Calculation`] for an operating point
/// the core rejects.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    if !matches!(study, Study::BidirectionalCll { .. }) {
        return Err(IoError::Invalid("not a bidirectional CLL study".into()));
    }
    super::cllc::resonant_schematic(study, "Bidirectional CLL resonant converter")
}
