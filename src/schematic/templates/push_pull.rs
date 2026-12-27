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
//! capacitor has the value `simulation.c_out`, or the core's [`PushPullTemplate::nominal_c_out`]
//! while that is not set, the value modes 2 and 3 calculate with.
//!
//! Layout (grid units, x right, y down): the transformer at (18, 10). Primary side, from the
//! left: V_cl (x = 0), the clamp diodes on the `cl` column (x = 4), V_in (x = 8) fed from the
//! primary centre tap, the switches (x = 12) on the `da` rail (y = 2) and the `db` rail
//! (y = 18). Secondary side: the rectifiers on the `sb` rail (y = 2) and the `sa` rail
//! (y = 18), joined by the vertical `p` wire at x = 26; the centre tap `m` is the output
//! return along y = 12 and crosses the `p` wire without a connection (no vertex at the
//! crossing). The snubber, the output inductor along y = 2, the output capacitor and the
//! load follow to the right:
//!
//! ```text
//!       ┌─[|<]─── da ─┬───┐    ┌── sb ─[>|]─┬────┬──[~~]── out ─┬───────┐
//!       │  D_cla      S_a │ T  │      D_b   │   R_sn L_out      │       │
//!  V_cl─┤ cl       in ────┤   ├── m ───────┼────C_sn ─────── C_out  I_load
//!       │  D_clb  V_in    │    │      D_a   │                   │       │
//!       └─[|<]─── db ─┬───┘    └── sa ─[>|]─┘                   └───────┘
//!                     S_b
//! ```

use jouleon_core::circuit::templates::{
    PushPullTemplate, TemplateDevice, TemplateWinding, TEMPLATE_R_OFF,
};
use jouleon_core::circuit::Waveform;
use jouleon_core::losses::{DiodeParams, MosfetParams};

use super::super::{GridPoint, Rotation, Schematic, Symbol, SymbolData, SymbolWinding, Wire};
use crate::{IoError, Study};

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
/// the core rejects (`PushPullTemplate::from_operating_point`). `c_out`: `simulation.c_out` in F
/// where set.
pub(super) fn schematic(study: &Study, c_out: Option<f64>) -> Result<Schematic, IoError> {
    let Study::PushPull {
        operating_point: op,
        switches,
        rectifier,
        ..
    } = study
    else {
        return Err(IoError::Invalid("not a push-pull study".into()));
    };
    let c_out = match c_out {
        Some(c) => c,
        None => PushPullTemplate::nominal_c_out(op).map_err(IoError::Calculation)?,
    };
    let t = PushPullTemplate::from_operating_point(op, c_out, ideal_devices())
        .map_err(IoError::Calculation)?;
    let [gate_a, gate_b] = t.gates();
    let i_v = t.i_valley();
    let dc = |value: f64| Waveform::Dc { value };
    let ideal_diode = || SymbolData::Diode {
        r_on: 0.0,
        r_off: TEMPLATE_R_OFF,
        v_f0: 0.0,
    };
    let fet = |name: &str, gate, y, part: &String| {
        let mut s = sym(
            name,
            SymbolData::Mosfet {
                r_on: 0.0,
                r_off: TEMPLATE_R_OFF,
                gate,
                body_diode: None,
                synchronous_rectifier: false,
            },
            12,
            y,
            Rotation::R0,
        );
        s.part = Some(part.clone());
        s
    };
    // Rectifiers (270°): anode on the left, cathode on the right.
    let rect = |name: &str, y, part: &String| {
        let mut s = sym(name, ideal_diode(), 24, y, Rotation::R270);
        s.part = Some(part.clone());
        s
    };
    let winding = |w: TemplateWinding| SymbolWinding {
        turns: w.turns,
        r: 0.0,
        l_leak: w.l_leak,
        i0: w.i0,
    };
    let symbols = vec![
        // Input source: plus = in (8, 10), minus = ground (8, 14).
        sym(
            "V_in",
            SymbolData::VoltageSource {
                waveform: dc(t.v_in),
            },
            8,
            12,
            Rotation::R0,
        ),
        // Transformer: a1 = da (16, 6), b1 = in (16, 8), a2 = in (16, 12), b2 = db (16, 14);
        // a3 = sb (20, 6), b3 = m (20, 8), a4 = m (20, 12), b4 = sa (20, 14).
        sym(
            "T",
            SymbolData::Transformer {
                l_m: t.l_m,
                windings: t.windings().into_iter().map(winding).collect(),
                core: None,
            },
            18,
            10,
            Rotation::R0,
        ),
        // Primary switches: drain = da (12, 2) / db (12, 18), source = ground (12, 6) /
        // (12, 22).
        fet("S_a", gate_a, 4, &switches[0]),
        fet("S_b", gate_b, 20, &switches[1]),
        // Clamp diodes: D_cla anode = da (4, 2), cathode = cl (4, 6); D_clb (180°) anode = db
        // (4, 18), cathode = cl (4, 14).
        sym("D_cla", ideal_diode(), 4, 4, Rotation::R0),
        sym("D_clb", ideal_diode(), 4, 16, Rotation::R180),
        // Clamp voltage: plus = cl (0, 8), minus = ground (0, 12).
        sym(
            "V_cl",
            SymbolData::VoltageSource {
                waveform: dc(t.v_clamp),
            },
            0,
            10,
            Rotation::R0,
        ),
        // Rectifiers: anode = sa (22, 18) / sb (22, 2), cathode = p (26, 18) / (26, 2).
        rect("D_a", 18, &rectifier[0]),
        rect("D_b", 2, &rectifier[1]),
        // Rectifier snubber: R_sn from p (30, 2) to x (30, 6), C_sn from x (30, 8) to m
        // (30, 12).
        sym(
            "R_sn",
            SymbolData::Resistor { r: t.r_snubber },
            30,
            4,
            Rotation::R0,
        ),
        sym(
            "C_sn",
            SymbolData::Capacitor {
                c: t.c_snubber,
                v0: 0.0,
            },
            30,
            10,
            Rotation::R0,
        ),
        // Output inductor (270°): p (34, 2) to out (38, 2), starting at the valley current.
        sym(
            "L_out",
            SymbolData::Inductor {
                l: t.l_out,
                i0: i_v,
            },
            36,
            2,
            Rotation::R270,
        ),
        // Output capacitor: out (42, 5) to m (42, 9).
        sym(
            "C_out",
            SymbolData::Capacitor {
                c: c_out,
                v0: op.v_out,
            },
            42,
            7,
            Rotation::R0,
        ),
        // Load: current sink from out (46, 5) to m (46, 9).
        sym(
            "I_load",
            SymbolData::CurrentSource {
                waveform: dc(t.i_load),
            },
            46,
            7,
            Rotation::R0,
        ),
        ground(8, 14),
        ground(12, 6),
        ground(12, 22),
        ground(0, 12),
        label("in", 12, 10),
        label("da", 8, 2),
        label("db", 8, 18),
        label("cl", 4, 10),
        label("sb", 20, 4),
        label("sa", 20, 16),
        label("m", 23, 12),
        label("p", 26, 8),
        label("x", 30, 7),
        label("out", 40, 2),
    ];
    let wires = vec![
        // Primary centre tap and the input source.
        wire(&[(16, 8), (16, 12)]),
        wire(&[(16, 10), (8, 10)]),
        // da: dotted end of winding 1, S_a and D_cla.
        wire(&[(16, 6), (16, 2), (12, 2)]),
        wire(&[(12, 2), (4, 2)]),
        // db: end of winding 2, S_b and D_clb.
        wire(&[(16, 14), (16, 18), (12, 18)]),
        wire(&[(12, 18), (4, 18)]),
        // cl: clamp diodes and clamp voltage.
        wire(&[(4, 6), (4, 14)]),
        wire(&[(4, 8), (0, 8)]),
        // Secondary centre tap m and the output return (crosses p at (26, 12) unconnected).
        wire(&[(20, 8), (20, 12)]),
        wire(&[(20, 12), (46, 12), (46, 9)]),
        wire(&[(42, 9), (42, 12)]),
        // sb and sa: winding ends to the rectifiers.
        wire(&[(20, 6), (20, 2), (22, 2)]),
        wire(&[(20, 14), (20, 18), (22, 18)]),
        // p: rectifier cathodes, snubber and output inductor.
        wire(&[(26, 2), (26, 18)]),
        wire(&[(26, 2), (34, 2)]),
        // x: snubber midpoint.
        wire(&[(30, 6), (30, 8)]),
        // out: output inductor, output capacitor and load.
        wire(&[(38, 2), (46, 2), (46, 5)]),
        wire(&[(42, 2), (42, 5)]),
    ];
    Ok(Schematic {
        title: "Push-pull converter".into(),
        symbols,
        wires,
        junctions: [
            (16, 10),
            (12, 2),
            (12, 18),
            (4, 8),
            (26, 2),
            (30, 2),
            (30, 12),
            (42, 2),
            (42, 12),
        ]
        .into_iter()
        .map(|(x, y)| GridPoint::new(x, y))
        .collect(),
    })
}
