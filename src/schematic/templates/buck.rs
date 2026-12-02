//! Hand-placed schematic of the buck converter template study.
//!
//! The values are those of the mode-3 circuit `BuckTemplate::from_operating_point` builds
//! (L from the ripple, constant-current load, C_out); this module only places them.

use jouleon_core::circuit::templates::{BuckTemplate, PeriodicTemplate};

use super::layout::{default_h_max, Context, Laid, Layout, SCHEMATIC_T_J};
use crate::schematic::Rotation;
use crate::{IoError, Study};

/// The schematic of the buck converter `study` (a [`Study::Buck`]).
///
/// # Errors
///
/// [`IoError::Calculation`] for an operating point the core rejects, [`IoError::Invalid`]
/// for a study that is not a buck.
pub(super) fn schematic(study: &Study, ctx: &Context<'_>) -> Result<Laid, IoError> {
    let Study::Buck {
        operating_point,
        high_side,
        low_side,
        ..
    } = study
    else {
        return Err(IoError::Invalid("not a buck study".into()));
    };
    let op = operating_point.operating_point()?;
    let t = BuckTemplate::from_operating_point(
        &op,
        ctx.c_out,
        &ctx.mosfet(high_side),
        &ctx.mosfet(low_side),
    )
    .map_err(IoError::Calculation)?;
    leg_schematic("Buck converter", t, high_side, low_side, ctx)
}

/// Layout of a synchronous leg with an inductor into a capacitor and a current sink (the
/// mode-3 circuit of the buck and of the half bridge). Grid units, y downwards:
///
/// ```text
///  y= 2   in ────────────┬──── HS ─ drain
///                        │
///  y=10   sw label ──────┴── L ──── out ──┬─────┬
///  y=14                      LS     C     I_load
///  y=20   ground rail ──────────────────────────
/// ```
pub(super) fn leg_schematic(
    title: &str,
    template: BuckTemplate,
    high_side: &str,
    low_side: &str,
    ctx: &Context<'_>,
) -> Result<Laid, IoError> {
    let f_sw = template.f_sw;
    let t = PeriodicTemplate::Buck(template);
    let built = t.build(&[SCHEMATIC_T_J; 2]).map_err(IoError::Calculation)?;
    let mut l = Layout::new(title, &built.circuit);
    l.element("V_in", (0, 8), Rotation::R0, None)?;
    l.element("HS", (12, 6), Rotation::R0, Some(high_side))?;
    l.element("LS", (12, 14), Rotation::R0, Some(low_side))?;
    l.element("L", (16, 10), Rotation::R270, None)?;
    l.element("C", (24, 14), Rotation::R0, None)?;
    l.element("I_load", (30, 14), Rotation::R0, None)?;
    l.ground((0, 20));
    // Input rail to the high-side drain, switch node, inductor and output node.
    l.wire(&[(0, 6), (0, 2), (12, 2), (12, 4)]);
    l.wire(&[(12, 8), (12, 12)]);
    l.wire(&[(12, 10), (14, 10)]);
    l.wire(&[(18, 10), (30, 10), (30, 12)]);
    l.wire(&[(24, 10), (24, 12)]);
    // Ground rail with the source, the low-side source, the capacitor and the load.
    l.wire(&[(0, 10), (0, 20), (30, 20)]);
    l.wire(&[(12, 16), (12, 20)]);
    l.wire(&[(24, 16), (24, 20)]);
    l.wire(&[(30, 16), (30, 20)]);
    for at in [(12, 10), (24, 10), (12, 20), (24, 20)] {
        l.junction(at);
    }
    l.label("in", (6, 2));
    l.label("sw", (12, 10));
    l.label("out", (24, 10));
    Ok(Laid {
        schematic: l.finish(),
        period: built.period,
        h_max: default_h_max(ctx, f_sw),
    })
}
