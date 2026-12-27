//! Hand-placed schematic of the flyback converter template study.
//!
//! The drawing is the circuit of `jouleon_core::circuit::templates::FlybackTemplate`, element
//! by element and in the same order (names `V_in`, `T`, `S`, `D_cl`, `V_cl`, `D`, `C`,
//! `I_load`; nets labelled `in`, `d`, `cl`, `s`, `out`): the two-winding transformer symbol
//! with L_m and the windings of the template (`FlybackTemplate::windings`: leakage split and
//! start currents), the primary MOSFET with the template's gate (`FlybackTemplate::gate`,
//! duty of the mode-1 model) and the clamp as diode
//! plus constant clamp voltage. The switch and the rectifier name the study's parts; their
//! own on-state values are ideal (r_on = 0 Ω, V_F0 = 0 V) and replaced by the part model in a
//! project run. The output capacitor has the value `simulation.c_out`, or [`C_OUT_DRAWN`] while
//! that is not set.
//!
//! Layout (grid units, x right, y down): the input rail `in` along y = 0 from V_in (x = 0) to
//! the dotted primary end; the clamp (V_cl above D_cl) in the column x = 6 between the rail
//! and the drain node `d`; the transformer at (12, 6) with the switch below the primary; the
//! secondary return (dotted end) to ground, the rectifier along y = 8 and the output
//! capacitor and load to the right:
//!
//! ```text
//!   ┌── in ─┬─────────┐
//!   │       │         │ a1     a2
//!  V_in    V_cl       T ──────── gnd
//!   │       │ cl      │ b1     b2
//!  gnd     D_cl       │         └── s ──[>|]── out ──┬────────┐
//!           │         │                 D            C      I_load
//!           └── d ────┤                             gnd      gnd
//!                     S
//!                    gnd
//! ```

use jouleon_core::circuit::templates::{FlybackTemplate, TemplateWinding, TEMPLATE_R_OFF};
use jouleon_core::circuit::Waveform;

use super::super::{GridPoint, Rotation, Schematic, Symbol, SymbolData, SymbolWinding, Wire};
use crate::{IoError, Study};

/// Output capacitance in F drawn while the project sets no `simulation.c_out`.
pub(crate) const C_OUT_DRAWN: f64 = 100e-6;

fn sym(name: &str, data: SymbolData, x: i32, y: i32, rotation: Rotation) -> Symbol {
    Symbol {
        name: name.into(),
        data,
        position: GridPoint::new(x, y),
        rotation,
        mirror: false,
        part: None,
        parasitics: Default::default(),
    }
}

fn label(net: &str, x: i32, y: i32) -> Symbol {
    sym(
        "",
        SymbolData::NetLabel { net: net.into() },
        x,
        y,
        Rotation::R0,
    )
}

fn ground(x: i32, y: i32) -> Symbol {
    sym("", SymbolData::Ground, x, y, Rotation::R0)
}

fn wire(points: &[(i32, i32)]) -> Wire {
    Wire {
        points: points.iter().map(|&(x, y)| GridPoint::new(x, y)).collect(),
    }
}

/// The schematic of the flyback converter `study` (a [`Study::Flyback`]).
///
/// # Errors
///
/// [`IoError::Invalid`] for another study or a `c_out` that is not positive,
/// [`IoError::Calculation`] for an operating point the core rejects
/// (`FlybackTemplate::windings`). `c_out`: `simulation.c_out` in F where set.
pub(super) fn schematic(study: &Study, c_out: Option<f64>) -> Result<Schematic, IoError> {
    let Study::Flyback {
        operating_point: op,
        switch,
        rectifier,
        ..
    } = study
    else {
        return Err(IoError::Invalid("not a flyback study".into()));
    };
    let c_out = c_out.unwrap_or(C_OUT_DRAWN);
    // The other layouts get this check from the core template that they are built from.
    if !(c_out.is_finite() && c_out > 0.0) {
        return Err(IoError::Invalid(format!(
            "simulation.c_out = {c_out} F is not a positive number"
        )));
    }
    let windings = FlybackTemplate::windings(op).map_err(IoError::Calculation)?;
    let gate = FlybackTemplate::gate(op).map_err(IoError::Calculation)?;
    let winding = |w: &TemplateWinding| SymbolWinding {
        turns: w.turns,
        r: 0.0,
        l_leak: w.l_leak,
        i0: w.i0,
    };
    let dc = |value: f64| Waveform::Dc { value };
    let ideal_diode = || SymbolData::Diode {
        r_on: 0.0,
        r_off: TEMPLATE_R_OFF,
        v_f0: 0.0,
    };
    let mut s_sym = sym(
        "S",
        SymbolData::Mosfet {
            r_on: 0.0,
            r_off: TEMPLATE_R_OFF,
            gate,
            body_diode: None,
            synchronous_rectifier: false,
        },
        10,
        16,
        Rotation::R0,
    );
    s_sym.part = Some(switch.clone());
    // Rectifier (270°): anode = s (18, 8) on the left, cathode = out (22, 8) on the right.
    let mut d_sym = sym("D", ideal_diode(), 20, 8, Rotation::R270);
    d_sym.part = Some(rectifier.clone());
    let symbols = vec![
        // Input source: plus = in (0, 4), minus = ground (0, 8).
        sym(
            "V_in",
            SymbolData::VoltageSource {
                waveform: dc(op.v_in),
            },
            0,
            6,
            Rotation::R0,
        ),
        // Transformer: a1 = in (10, 4), b1 = d (10, 8), a2 = ground (14, 4), b2 = s (14, 8).
        sym(
            "T",
            SymbolData::Transformer {
                l_m: op.l_m,
                windings: windings.iter().map(winding).collect(),
                core: None,
            },
            12,
            6,
            Rotation::R0,
        ),
        // Primary switch: drain = d (10, 14), source = ground (10, 18).
        s_sym,
        // Clamp diode (180°): anode = d (6, 12), cathode = cl (6, 8).
        sym("D_cl", ideal_diode(), 6, 10, Rotation::R180),
        // Clamp voltage (180°): plus = cl (6, 6), minus = in (6, 2).
        sym(
            "V_cl",
            SymbolData::VoltageSource {
                waveform: dc(op.v_clamp),
            },
            6,
            4,
            Rotation::R180,
        ),
        d_sym,
        // Output capacitor: out (26, 8) to ground (26, 12).
        sym(
            "C",
            SymbolData::Capacitor {
                c: c_out,
                v0: op.v_out,
            },
            26,
            10,
            Rotation::R0,
        ),
        // Load: current sink from out (30, 8) to ground (30, 12).
        sym(
            "I_load",
            SymbolData::CurrentSource {
                waveform: dc(op.i_out),
            },
            30,
            10,
            Rotation::R0,
        ),
        ground(0, 8),
        ground(16, 4),
        ground(10, 18),
        ground(26, 12),
        ground(30, 12),
        label("in", 2, 0),
        label("cl", 6, 7),
        label("d", 8, 14),
        label("s", 16, 8),
        label("out", 24, 8),
    ];
    let wires = vec![
        // in: V_in, the clamp voltage and the dotted primary end.
        wire(&[(0, 4), (0, 0), (10, 0), (10, 4)]),
        wire(&[(6, 0), (6, 2)]),
        // cl: clamp voltage to clamp diode.
        wire(&[(6, 6), (6, 8)]),
        // d: primary end, clamp diode and drain.
        wire(&[(10, 8), (10, 14)]),
        wire(&[(6, 12), (6, 14), (10, 14)]),
        // Secondary: dotted end to ground, the other end to the rectifier.
        wire(&[(14, 4), (16, 4)]),
        wire(&[(14, 8), (18, 8)]),
        // out: rectifier, output capacitor and load.
        wire(&[(22, 8), (30, 8)]),
    ];
    Ok(Schematic {
        title: "Flyback converter".into(),
        symbols,
        wires,
        junctions: vec![
            GridPoint::new(6, 0),
            GridPoint::new(10, 14),
            GridPoint::new(26, 8),
        ],
    })
}
