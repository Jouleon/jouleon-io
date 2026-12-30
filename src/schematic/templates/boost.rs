//! Hand-placed schematic of the boost converter template study.
//!
//! Fixed layout on a 4-grid (x to the right, y downwards, units are grid units), the input
//! source on the left, the power rail along y = 0 and the shunt branches below it:
//!
//! ```text
//!        in       L          sw      HS (rectifier)     out
//!   0 ─────────┬──[===]───────┬────────[>|]───────┬───────┬───────
//!              │              │                    │       │
//!            ( V_in )         LS (Q)               C     I_load
//!              │              │                    │       │
//!   6 ────────gnd────────────gnd──────────────────gnd─────gnd
//! ```
//!
//! Element order, names, nodes and values are those of the core's `BoostTemplate` circuit
//! (`V_in`, `LS`, `HS`, `L`, `C`, `I_load`; nodes `in`, `sw`, `out`), so
//! [`Schematic::to_circuit`] gives the template circuit with ideal devices (channel and diode
//! on-state resistance and threshold 0, off-state resistance
//! [`jouleon_core::circuit::templates::TEMPLATE_R_OFF`]): the part symbols `HS` and `LS` carry
//! the study's placement ids in [`Symbol::part`], and a project run
//! ([`crate::simulate_circuit_project`]) replaces the ideal values by the datasheet model of
//! those parts. The initial state, the duty, L and the load are the core template's
//! ([`BoostTemplate::from_operating_point`]); the output capacitance is the project's
//! `simulation.c_out`, and while that is not set the core's [`BoostTemplate::nominal_c_out`]
//! rounded up to two significant digits (a drawing value).
//!
//! The rectifier `HS` is a MOSFET symbol (synchronous boost) or, for a placement of kind
//! `diode`, a diode symbol (asynchronous boost). The study alone does not know the kind of
//! its placement, so [`schematic`] draws the synchronous boost and [`schematic_for_project`]
//! reads the kind from the project's parts.

use jouleon_core::circuit::templates::{BoostTemplate, BuckLoad, PeriodicTemplate, TEMPLATE_R_OFF};
use jouleon_core::circuit::{Pwm, Waveform};
use jouleon_core::losses::{DiodeParams, EnergyScaling, MosfetParams};
use jouleon_core::topology::BoostRectifier;

use crate::schematic::{GridPoint, Rotation, Schematic, Symbol, SymbolData, Wire};
use crate::{IoError, PartKind, Project, Study};

/// Part symbol of the rectifier `HS`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rect {
    Mosfet,
    Diode,
}

/// The schematic of the boost converter `study` (a [`Study::Boost`]) with a synchronous
/// (MOSFET) rectifier; see [`schematic_for_project`] for a diode rectifier.
///
/// # Errors
///
/// [`IoError::Invalid`] for a study that is not a boost; [`IoError::Calculation`] when the
/// core's mode-3 template cannot be built for the operating point (ripple 0, invalid values).
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    layout(study, Rect::Mosfet, None)
}

/// The schematic of the boost study of `project`: the rectifier `HS` is drawn as a diode when
/// the placement `study.high_side` has kind `diode`, else as a MOSFET; the output capacitor has
/// the value `simulation.c_out` where set.
///
/// # Errors
///
/// As [`schematic`]; [`IoError::Invalid`] when the study's high-side placement is missing.
pub fn schematic_for_project(project: &Project) -> Result<Schematic, IoError> {
    let Study::Boost { high_side, .. } = &project.study else {
        return Err(IoError::Invalid("the study is not a boost study".into()));
    };
    let kind = project
        .part(high_side)
        .map(|p| p.kind)
        .ok_or_else(|| IoError::Invalid(format!("unknown part \"{high_side}\"")))?;
    layout(
        &project.study,
        if kind == PartKind::Diode {
            Rect::Diode
        } else {
            Rect::Mosfet
        },
        project.simulation.c_out,
    )
}

fn p(x: i32, y: i32) -> GridPoint {
    GridPoint::new(x, y)
}

fn wire(points: &[(i32, i32)]) -> Wire {
    Wire {
        points: points.iter().map(|&(x, y)| p(x, y)).collect(),
    }
}

fn symbol(
    name: &str,
    data: SymbolData,
    at: (i32, i32),
    rotation: Rotation,
    part: Option<&str>,
) -> Symbol {
    Symbol {
        name: name.into(),
        data,
        position: p(at.0, at.1),
        rotation,
        mirror: false,
        part: part.map(str::to_string),
        parasitics: Default::default(),
    }
}

fn ground(at: (i32, i32)) -> Symbol {
    symbol("", SymbolData::Ground, at, Rotation::R0, None)
}

fn label(net: &str, at: (i32, i32)) -> Symbol {
    symbol(
        "",
        SymbolData::NetLabel { net: net.into() },
        at,
        Rotation::R0,
        None,
    )
}

/// `x` rounded up to two significant digits (a readable drawing value).
fn round_up_2(x: f64) -> f64 {
    let e = 10f64.powi(x.log10().floor() as i32 - 1);
    (x / e).ceil() * e
}

/// `c_out`: output capacitance in F, `None` for the drawing value.
fn layout(study: &Study, rect: Rect, c_out: Option<f64>) -> Result<Schematic, IoError> {
    let Study::Boost {
        operating_point: op,
        high_side,
        low_side,
        ..
    } = study
    else {
        return Err(IoError::Invalid("the study is not a boost study".into()));
    };
    let calc = IoError::Calculation;
    // The circuit values come from the core template with ideal devices.
    let ideal_fet = MosfetParams {
        r_ds_on_25: 0.0,
        r_ds_on_tc: 0.0,
        e_on_ref: 0.0,
        e_off_ref: 0.0,
        i_ref: 1.0,
        v_ref: 1.0,
        e_on_tc: 0.0,
        e_off_tc: 0.0,
        freewheel: Default::default(),
    };
    let rectifier = match rect {
        Rect::Mosfet => BoostRectifier::Synchronous(ideal_fet.clone()),
        Rect::Diode => BoostRectifier::Diode(DiodeParams {
            t_j_ref: 25.0,
            v_f0_ref: 0.0,
            v_f0_tc: 0.0,
            r_f_ref: 0.0,
            r_f_tc: 0.0,
            e_rec_ref: 0.0,
            recovery: None,
            e_scaling: EnergyScaling::linear(1.0, 1.0, 25.0),
        }),
    };
    let c_out = match c_out {
        Some(c) => c,
        // The core's nominal output capacitor, rounded up to a readable drawing value.
        None => round_up_2(BoostTemplate::nominal_c_out(op, rect == Rect::Mosfet).map_err(calc)?),
    };
    let t = BoostTemplate::from_operating_point(op, c_out, &rectifier, &ideal_fet).map_err(calc)?;
    let tc = PeriodicTemplate::Boost(t.clone())
        .build(&[25.0, 25.0])
        .map_err(calc)?;
    let (i0, v0) = (tc.x0[0], tc.x0[1]);
    let BuckLoad::CurrentSink { i: i_load } = t.load else {
        return Err(IoError::Invalid(
            "the boost template load is a current sink".into(),
        ));
    };

    let ls_gate = Pwm::new(t.f_sw, t.duty);
    let hs_gate = ls_gate.complement();
    let r_off = TEMPLATE_R_OFF;
    let fet = |gate: Pwm| SymbolData::Mosfet {
        r_on: 0.0,
        r_off,
        gate,
        body_diode: None,
        synchronous_rectifier: false,
    };
    let dc = |value: f64| Waveform::Dc { value };

    // Element symbols in the order of the template circuit.
    let (hs_data, hs_rotation) = match rect {
        // Element a = drain at `out` (right), b = source at `sw` (left).
        Rect::Mosfet => (fet(hs_gate), Rotation::R90),
        // Element a = anode at `sw` (left), b = cathode at `out` (right).
        Rect::Diode => (
            SymbolData::Diode {
                r_on: 0.0,
                r_off,
                v_f0: 0.0,
            },
            Rotation::R270,
        ),
    };
    let mut symbols = vec![
        symbol(
            "V_in",
            SymbolData::VoltageSource {
                waveform: dc(t.v_in),
            },
            (0, 4),
            Rotation::R0,
            None,
        ),
        symbol("LS", fet(ls_gate), (8, 4), Rotation::R0, Some(low_side)),
        symbol("HS", hs_data, (12, 0), hs_rotation, Some(high_side)),
        symbol(
            "L",
            SymbolData::inductor(t.l, i0),
            (4, 0),
            Rotation::R270,
            None,
        ),
        symbol(
            "C",
            SymbolData::capacitor(t.c_out, v0),
            (16, 4),
            Rotation::R0,
            None,
        ),
        symbol(
            "I_load",
            SymbolData::CurrentSource {
                waveform: dc(i_load),
            },
            (20, 4),
            Rotation::R0,
            None,
        ),
    ];
    symbols.extend([
        ground((0, 6)),
        ground((8, 6)),
        ground((16, 6)),
        ground((20, 6)),
        label("in", (0, 0)),
        label("sw", (8, 0)),
        label("out", (18, 0)),
        symbol("v_out", SymbolData::Probe, (16, 0), Rotation::R0, None),
    ]);
    let title = format!(
        "Boost {} V -> {} V, {} A, {} kHz ({} rectifier, template)",
        op.v_in,
        op.v_out,
        op.i_out,
        op.f_sw / 1e3,
        if rect == Rect::Mosfet {
            "synchronous"
        } else {
            "diode"
        }
    );
    Ok(Schematic {
        title,
        symbols,
        wires: vec![
            wire(&[(0, 2), (0, 0), (2, 0)]),
            wire(&[(6, 0), (10, 0)]),
            wire(&[(8, 0), (8, 2)]),
            wire(&[(14, 0), (20, 0), (20, 2)]),
            wire(&[(16, 0), (16, 2)]),
        ],
        junctions: vec![p(8, 0), p(16, 0)],
    })
}
