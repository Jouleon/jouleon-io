//! Hand-placed schematic of the flyback converter template study.
//!
//! The drawing is the circuit of `jouleon_core::circuit::templates::FlybackTemplate`, element
//! by element and in the same order (names `V_in`, `T`, `S`, `D_cl`, `V_cl`, `D`, `C`,
//! `I_load`; nets labelled `in`, `d`, `cl`, `s`, `out`): the two-winding transformer symbol
//! with L_m and the leakage split of the template (`FLYBACK_SECONDARY_LEAKAGE_SHARE`), the
//! primary MOSFET with the template's gate (duty of the mode-1 model) and the clamp as diode
//! plus constant clamp voltage. The switch and the rectifier name the study's parts; their
//! own on-state values are ideal (r_on = 0 Ω, V_F0 = 0 V) and replaced by the part model in a
//! project run. The output capacitor is drawn with [`C_OUT_DRAWN`] (the template takes
//! `simulation.c_out`).

use jouleon_core::circuit::templates::{FLYBACK_SECONDARY_LEAKAGE_SHARE, TEMPLATE_R_OFF};
use jouleon_core::circuit::{Pwm, Waveform};

use super::super::{GridPoint, Rotation, Schematic, Symbol, SymbolData, SymbolWinding};
use crate::{IoError, Study};

/// Output capacitance drawn in the schematic, in F (the template uses `simulation.c_out`).
pub(crate) const C_OUT_DRAWN: f64 = 100e-6;

fn sym(name: &str, data: SymbolData, x: i32, y: i32, rotation: Rotation) -> Symbol {
    Symbol {
        name: name.into(),
        data,
        position: GridPoint::new(x, y),
        rotation,
        mirror: false,
        part: None,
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

/// The schematic of the flyback converter `study` (a [`Study::Flyback`]).
///
/// # Errors
///
/// [`IoError::Invalid`] for another study, [`IoError::Calculation`] for an operating point
/// the core rejects (`FlybackOperatingPoint::waveforms`).
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    let Study::Flyback {
        operating_point: op,
        switch,
        rectifier,
        ..
    } = study
    else {
        return Err(IoError::Invalid("not a flyback study".into()));
    };
    let w = op.waveforms().map_err(IoError::Calculation)?;
    let eps = FLYBACK_SECONDARY_LEAKAGE_SHARE;
    let n = op.n;
    let gate = Pwm::new(op.f_sw, w.duty);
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
        },
        6,
        10,
        Rotation::R0,
    );
    s_sym.part = Some(switch.clone());
    let mut d_sym = sym("D", ideal_diode(), 14, 4, Rotation::R0);
    d_sym.part = Some(rectifier.clone());
    let symbols = vec![
        // Input source: plus = in (0, 2), minus = ground (0, 6).
        sym(
            "V_in",
            SymbolData::VoltageSource {
                waveform: dc(op.v_in),
            },
            0,
            4,
            Rotation::R0,
        ),
        // Transformer: a1 = in (6, 2), b1 = d (6, 6), a2 = ground (10, 2), b2 = s (10, 6).
        sym(
            "T",
            SymbolData::Transformer {
                l_m: op.l_m,
                windings: vec![
                    SymbolWinding {
                        turns: n,
                        r: 0.0,
                        l_leak: (1.0 - eps) * op.l_lk,
                        i0: 0.0,
                    },
                    SymbolWinding {
                        turns: 1.0,
                        r: 0.0,
                        l_leak: eps * op.l_lk / (n * n),
                        i0: n * w.i_valley,
                    },
                ],
                core: None,
            },
            8,
            4,
            Rotation::R0,
        ),
        // Primary switch: drain = d (6, 8), source = ground (6, 12).
        s_sym,
        // Clamp diode (180°): anode = d (6, −2), cathode = cl (6, −6).
        sym("D_cl", ideal_diode(), 6, -4, Rotation::R180),
        // Clamp voltage: plus = cl (2, −6), minus = in (2, −2).
        sym(
            "V_cl",
            SymbolData::VoltageSource {
                waveform: dc(op.v_clamp),
            },
            2,
            -4,
            Rotation::R0,
        ),
        // Rectifier: anode = s (14, 2), cathode = out (14, 6).
        d_sym,
        // Output capacitor: out (18, 2) to ground (18, 6).
        sym(
            "C",
            SymbolData::Capacitor {
                c: C_OUT_DRAWN,
                v0: op.v_out,
            },
            18,
            4,
            Rotation::R0,
        ),
        // Load: current sink from out (22, 2) to ground (22, 6).
        sym(
            "I_load",
            SymbolData::CurrentSource {
                waveform: dc(op.i_out),
            },
            22,
            4,
            Rotation::R0,
        ),
        label("in", 0, 2),
        ground(0, 6),
        label("in", 6, 2),
        label("d", 6, 6),
        ground(10, 2),
        label("s", 10, 6),
        label("d", 6, 8),
        ground(6, 12),
        label("d", 6, -2),
        label("cl", 6, -6),
        label("cl", 2, -6),
        label("in", 2, -2),
        label("s", 14, 2),
        label("out", 14, 6),
        label("out", 18, 2),
        ground(18, 6),
        label("out", 22, 2),
        ground(22, 6),
    ];
    Ok(Schematic {
        title: "Flyback converter".into(),
        symbols,
        wires: Vec::new(),
        junctions: Vec::new(),
    })
}
