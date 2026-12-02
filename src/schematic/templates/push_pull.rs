//! Hand-placed schematic of the push-pull converter template study.
//!
//! **Not drawn yet** ([`IoError::Unsupported`]): the schematic shows the circuit of the
//! core's template, and `jouleon_core::circuit::templates::PushPullTemplate` has no circuit
//! yet (V23-CORE-05 implemented mode 1 only; the transformer circuit needs an engine
//! extension). Drawing it also needs a four-winding transformer symbol (centre-tapped primary
//! and secondary); the symbol has 2 or 3 windings.

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the push-pull converter `study` (a [`Study::PushPull`]).
///
/// # Errors
///
/// Always [`IoError::Unsupported`] (module docs).
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    debug_assert!(matches!(study, Study::PushPull { .. }));
    Err(IoError::Unsupported(
        "the schematic of the push-pull converter template is not drawn yet (no circuit template \
         in jouleon-core; needs a four-winding transformer symbol)"
            .into(),
    ))
}
