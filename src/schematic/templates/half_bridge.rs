//! Hand-placed schematic of the half bridge template study.
//!
//! The mode-3 circuit of a half-bridge study is the synchronous leg of the buck template
//! (`BuckTemplate::from_half_bridge_operating_point`: rail 0 … V_dc, inductor into an output
//! capacitor, signed constant-current load), so the layout is the buck's.

use jouleon_core::circuit::templates::BuckTemplate;

use super::buck::leg_schematic;
use super::layout::{Context, Laid};
use crate::{IoError, Study};

/// The schematic of the half-bridge `study` (a [`Study::HalfBridge`]).
///
/// # Errors
///
/// [`IoError::Calculation`] for an operating point the core rejects, [`IoError::Invalid`]
/// for a study that is not a half bridge.
pub(super) fn schematic(study: &Study, ctx: &Context<'_>) -> Result<Laid, IoError> {
    let Study::HalfBridge {
        operating_point,
        high_side,
        low_side,
        ..
    } = study
    else {
        return Err(IoError::Invalid("not a half-bridge study".into()));
    };
    let t = BuckTemplate::from_half_bridge_operating_point(
        operating_point,
        ctx.c_out,
        &ctx.mosfet(high_side),
        &ctx.mosfet(low_side),
    )
    .map_err(IoError::Calculation)?;
    leg_schematic("Half bridge", t, high_side, low_side, ctx)
}
