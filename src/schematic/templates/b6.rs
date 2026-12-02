//! Hand-placed schematic of the B6 inverter template study.
//!
//! The values are those of the mode-3 circuit `B6Template::from_operating_point` builds
//! (split DC link, sine-PWM gates, R-L load per phase to the midpoint); this module only
//! places them: sources at the left, one column per phase leg.

use jouleon_core::circuit::templates::{B6Template, PeriodicTemplate};

use super::layout::{default_h_max, Context, Laid, Layout, SCHEMATIC_T_J};
use crate::schematic::Rotation;
use crate::{IoError, Study};

/// The schematic of the B6 inverter `study` (a [`Study::B6`]).
///
/// The IGBT symbols reference `igbts` in the position order of the study (a upper, a lower,
/// b upper, …); each carries its antiparallel diode. The `diodes` placements are not
/// referenced: a library IGBT record already holds its freewheeling diode.
///
/// # Errors
///
/// [`IoError::Calculation`] for an operating point or output frequency the core rejects,
/// [`IoError::Invalid`] for a study that is not a B6.
pub(super) fn schematic(study: &Study, ctx: &Context<'_>) -> Result<Laid, IoError> {
    let Study::B6 {
        operating_point,
        igbts,
        diodes,
        ..
    } = study
    else {
        return Err(IoError::Invalid("not a B6 study".into()));
    };
    let t = B6Template::from_operating_point(
        operating_point,
        ctx.f_out,
        &ctx.igbt(&igbts[0]),
        &ctx.diode(&diodes[0]),
    )
    .map_err(IoError::Calculation)?;
    let f_sw = t.f_sw;
    let built = PeriodicTemplate::B6(t)
        .build(&[SCHEMATIC_T_J; 12])
        .map_err(IoError::Calculation)?;
    let mut l = Layout::new("B6 inverter", &built.circuit);
    // DC link: V_p above V_n, midpoint = ground.
    l.element("V_p", (-10, 4), Rotation::R0, None)?;
    l.element("V_n", (-10, 12), Rotation::R0, None)?;
    l.ground((-10, 8));
    l.wire(&[(-10, 6), (-10, 10)]);
    l.junction((-10, 8));
    l.wire(&[(-10, 2), (-10, 0), (24, 0)]);
    l.wire(&[(-10, 14), (-10, 16), (24, 16)]);
    l.label("p", (-6, 0));
    l.label("n", (-6, 16));
    for (k, leg) in ["a", "b", "c"].into_iter().enumerate() {
        let x = 12 * k as i32;
        l.element(
            &format!("T_{leg}+"),
            (x, 4),
            Rotation::R0,
            Some(&igbts[2 * k]),
        )?;
        l.element(
            &format!("T_{leg}-"),
            (x, 12),
            Rotation::R0,
            Some(&igbts[2 * k + 1]),
        )?;
        l.element(&format!("L_{leg}"), (x + 4, 8), Rotation::R270, None)?;
        l.element(&format!("R_{leg}"), (x + 6, 10), Rotation::R0, None)?;
        l.ground((x + 6, 12));
        l.wire(&[(x, 2), (x, 0)]);
        l.wire(&[(x, 14), (x, 16)]);
        l.wire(&[(x, 6), (x, 10)]);
        l.wire(&[(x, 8), (x + 2, 8)]);
        l.junction((x, 8));
        l.label(&format!("sw_{leg}"), (x, 8));
        l.label(&format!("x_{leg}"), (x + 6, 8));
        if k < 2 {
            l.junction((x, 0));
            l.junction((x, 16));
        }
    }
    Ok(Laid {
        schematic: l.finish(),
        period: built.period,
        h_max: default_h_max(ctx, f_sw),
    })
}
