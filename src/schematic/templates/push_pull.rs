//! Hand-placed schematic of the push-pull converter template study.
//!
//! The drawing is the circuit of `jouleon_core::circuit::templates::PushPullTemplate`,
//! element by element and in the same order (names `V_in`, `T` (windings `T`, `T.2`, `T.3`,
//! `T.4`), `S_a`, `S_b`, `D_cla`, `D_clb`, `V_cl`, `D_a`, `D_b`, `R_sn`, `C_sn`, `L_out`,
//! `C_out`, `I_load`; nets labelled `in`, `da`, `db`, `sb`, `m`, `sa`, `cl`, `p`, `x`, `out`):
//! the four-winding transformer symbol (centre-tapped primary on the left, the tap `in` on
//! `b1`/`a2`; centre-tapped secondary on the right, the tap `m` on `b3`/`a4`) with the
//! template's L_m and leakage, the two primary MOSFETs with the template's gates, the clamp
//! as two diodes into a constant clamp voltage, the centre-tapped rectifier with its RC
//! snubber, the output inductor, capacitor and the current-sink load. All circuit values are
//! read from the core template built for the operating point (no values are computed here).
//! The switches and the rectifiers name the study's parts; their own on-state values are
//! ideal (r_on = 0 Ω, V_F0 = 0 V) and replaced by the part model in a project run. The output
//! capacitor is drawn with [`C_OUT_DRAWN`] (the template takes `simulation.c_out`).

use jouleon_core::circuit::templates::{PushPullTemplate, TemplateDevice, TEMPLATE_R_OFF};
use jouleon_core::circuit::Waveform;
use jouleon_core::losses::{DiodeParams, MosfetParams};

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

/// Ideal placeholder devices for building the template (only its circuit values are read).
fn ideal_devices() -> Vec<TemplateDevice> {
    let ideal = MosfetParams {
        r_ds_on_25: 0.0,
        r_ds_on_tc: 0.0,
        e_on_ref: 0.0,
        e_off_ref: 0.0,
        i_ref: 1.0,
        v_ref: 1.0,
    };
    let diode = DiodeParams::synchronous_rectifier(&ideal);
    vec![
        TemplateDevice::Resistive { r_on: 0.0 },
        TemplateDevice::Resistive { r_on: 0.0 },
        TemplateDevice::Diode(diode.clone()),
        TemplateDevice::Diode(diode),
    ]
}

/// The schematic of the push-pull converter `study` (a [`Study::PushPull`]).
///
/// # Errors
///
/// [`IoError::Invalid`] for another study, [`IoError::Calculation`] for an operating point
/// the core rejects (`PushPullTemplate::from_operating_point`).
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    let Study::PushPull {
        operating_point: op,
        switches,
        rectifier,
        ..
    } = study
    else {
        return Err(IoError::Invalid("not a push-pull study".into()));
    };
    let t = PushPullTemplate::from_operating_point(op, C_OUT_DRAWN, ideal_devices())
        .map_err(IoError::Calculation)?;
    let [gate_a, gate_b] = t.gates();
    let i_v = t.i_valley();
    let dc = |value: f64| Waveform::Dc { value };
    let ideal_diode = || SymbolData::Diode {
        r_on: 0.0,
        r_off: TEMPLATE_R_OFF,
        v_f0: 0.0,
    };
    let fet = |name: &str, gate, x, part: &String| {
        let mut s = sym(
            name,
            SymbolData::Mosfet {
                r_on: 0.0,
                r_off: TEMPLATE_R_OFF,
                gate,
                body_diode: None,
            },
            x,
            14,
            Rotation::R0,
        );
        s.part = Some(part.clone());
        s
    };
    let rect = |name: &str, x, part: &String| {
        let mut s = sym(name, ideal_diode(), x, 4, Rotation::R0);
        s.part = Some(part.clone());
        s
    };
    let (l_p, l_s) = (0.5 * t.l_lk, 0.5 * t.l_lk / (t.n * t.n));
    let winding = |turns, l_leak, i0| SymbolWinding {
        turns,
        r: 0.0,
        l_leak,
        i0,
    };
    let symbols = vec![
        // Input source: plus = in (0, 2), minus = ground (0, 6).
        sym(
            "V_in",
            SymbolData::VoltageSource {
                waveform: dc(t.v_in),
            },
            0,
            4,
            Rotation::R0,
        ),
        // Transformer: a1 = da (6, 0), b1 = in (6, 2), a2 = in (6, 6), b2 = db (6, 8);
        // a3 = sb (10, 0), b3 = m (10, 2), a4 = m (10, 6), b4 = sa (10, 8).
        sym(
            "T",
            SymbolData::Transformer {
                l_m: t.l_m,
                windings: vec![
                    winding(t.n, l_p, 0.0),
                    winding(t.n, l_p, 0.0),
                    winding(1.0, l_s, -0.5 * i_v),
                    winding(1.0, l_s, 0.5 * i_v),
                ],
                core: None,
            },
            8,
            4,
            Rotation::R0,
        ),
        // Primary switches: drain = da (4, 12) / db (8, 12), source = ground (4, 16) / (8, 16).
        fet("S_a", gate_a, 4, &switches[0]),
        fet("S_b", gate_b, 8, &switches[1]),
        // Clamp diodes (180°): anode = da (2, −4) / db (6, −4), cathode = cl (2, −8) / (6, −8).
        sym("D_cla", ideal_diode(), 2, -6, Rotation::R180),
        sym("D_clb", ideal_diode(), 6, -6, Rotation::R180),
        // Clamp voltage: plus = cl (−2, −8), minus = ground (−2, −4).
        sym(
            "V_cl",
            SymbolData::VoltageSource {
                waveform: dc(t.v_clamp),
            },
            -2,
            -6,
            Rotation::R0,
        ),
        // Rectifiers: anode = sa (14, 2) / sb (18, 2), cathode = p (14, 6) / (18, 6).
        rect("D_a", 14, &rectifier[0]),
        rect("D_b", 18, &rectifier[1]),
        // Rectifier snubber: R_sn from p (22, 2) to x (22, 6), C_sn from x (26, 2) to m (26, 6).
        sym(
            "R_sn",
            SymbolData::Resistor { r: t.r_snubber },
            22,
            4,
            Rotation::R0,
        ),
        sym(
            "C_sn",
            SymbolData::Capacitor {
                c: t.c_snubber,
                v0: 0.0,
            },
            26,
            4,
            Rotation::R0,
        ),
        // Output inductor: p (30, 2) to out (30, 6), starting at the valley current.
        sym(
            "L_out",
            SymbolData::Inductor {
                l: t.l_out,
                i0: i_v,
            },
            30,
            4,
            Rotation::R0,
        ),
        // Output capacitor: out (34, 2) to m (34, 6).
        sym(
            "C_out",
            SymbolData::Capacitor {
                c: C_OUT_DRAWN,
                v0: op.v_out,
            },
            34,
            4,
            Rotation::R0,
        ),
        // Load: current sink from out (38, 2) to m (38, 6).
        sym(
            "I_load",
            SymbolData::CurrentSource {
                waveform: dc(t.i_load),
            },
            38,
            4,
            Rotation::R0,
        ),
        label("in", 0, 2),
        ground(0, 6),
        label("da", 6, 0),
        label("in", 6, 2),
        label("in", 6, 6),
        label("db", 6, 8),
        label("sb", 10, 0),
        label("m", 10, 2),
        label("m", 10, 6),
        label("sa", 10, 8),
        label("da", 4, 12),
        ground(4, 16),
        label("db", 8, 12),
        ground(8, 16),
        label("da", 2, -4),
        label("cl", 2, -8),
        label("db", 6, -4),
        label("cl", 6, -8),
        label("cl", -2, -8),
        ground(-2, -4),
        label("sa", 14, 2),
        label("p", 14, 6),
        label("sb", 18, 2),
        label("p", 18, 6),
        label("p", 22, 2),
        label("x", 22, 6),
        label("x", 26, 2),
        label("m", 26, 6),
        label("p", 30, 2),
        label("out", 30, 6),
        label("out", 34, 2),
        label("m", 34, 6),
        label("out", 38, 2),
        label("m", 38, 6),
    ];
    Ok(Schematic {
        title: "Push-pull converter".into(),
        symbols,
        wires: Vec::new(),
        junctions: Vec::new(),
    })
}
