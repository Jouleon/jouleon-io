//! Hand-placed schematic of the phase-shifted full bridge template study.
//!
//! The symbols are the elements of the core's `FullBridgeTemplate` circuit at 25 °C, in its
//! element order, so [`Schematic::to_circuit`] gives that circuit back (same elements, same
//! node numbering). The device symbols carry ideal on-state values (R_on = 0, V_F0 = 0) and
//! name the study's parts ([`Symbol::part`]): a project run takes the datasheet models from
//! the parts. The primary switches are MOSFET symbols without body diode (the template's
//! switch elements), the rectifiers diode symbols. Layout (grid units, y downwards):
//!
//! ```text
//!   in ──┬─────┐                       p ──┬───┬───┬──── L_out ──── out ──┬─────┐
//!  V_in  Q_AU  Q_BU      T            D_AU  D_BU  R_sn                C_out  I_load
//!   │    ├─a   ├─b    a─┤ ├─s1──┤      ├─s1   ├─s2  x                   │      │
//!   │    Q_AL  Q_BL   b─┤ ├─s2         D_AL  D_BL  C_sn                 │      │
//!  gnd ──┴─────┘                       m ──┴───┴───┴────────────────────┴──────┘
//! ```
//!
//! The legs connect to the primary winding, and the second winding to the right rectifier
//! leg, through net labels (`a`, `b`, `s2`) instead of crossing wires.

use jouleon_core::circuit::templates::{FullBridgeTemplate, PeriodicTemplate, TemplateDevice};
use jouleon_core::losses::MosfetParams;
use jouleon_core::topology::{synchronous_rectifier, FULL_BRIDGE_DEVICES};

use super::super::place::next_symbol;
use super::super::{GridPoint, Rotation, Symbol, SymbolData, Wire};
use super::Schematic;
use crate::{IoError, Study};

/// Placement of an element symbol: element name, position (grid units), rotation.
const PLACES: [(&str, (i32, i32), Rotation); 16] = [
    ("V_in", (0, 10), Rotation::R0),
    ("Q_AU", (6, 6), Rotation::R0),
    ("Q_AL", (6, 14), Rotation::R0),
    ("Q_BU", (12, 6), Rotation::R0),
    ("Q_BL", (12, 14), Rotation::R0),
    ("T", (20, 10), Rotation::R0),
    // Rectifiers point up (cathode on top): anode at (0, +2), cathode at (0, −2).
    ("D_AU", (26, 6), Rotation::R180),
    ("D_AL", (26, 14), Rotation::R180),
    ("D_BU", (30, 6), Rotation::R180),
    ("D_BL", (30, 14), Rotation::R180),
    ("R_sn", (34, 6), Rotation::R0),
    ("C_sn", (34, 14), Rotation::R0),
    // Horizontal, pin a (p) on the left.
    ("L_out", (40, 2), Rotation::R270),
    ("C_out", (46, 10), Rotation::R0),
    ("I_load", (52, 10), Rotation::R0),
    // Placeholder: the transformer's second winding `T.2` is part of the `T` symbol.
    ("T.2", (0, 0), Rotation::R0),
];

/// Wires as polylines (grid units).
const WIRES: [&[(i32, i32)]; 25] = [
    // Primary rails: in (top), ground (bottom).
    &[(0, 8), (0, 2), (12, 2), (12, 4)],
    &[(6, 2), (6, 4)],
    &[(0, 12), (0, 18), (12, 18), (12, 16)],
    &[(6, 16), (6, 18)],
    // Leg midpoints a, b and their labels.
    &[(6, 8), (6, 12)],
    &[(6, 10), (8, 10)],
    &[(12, 8), (12, 12)],
    &[(12, 10), (14, 10)],
    // Primary winding from the labels a, b.
    &[(16, 8), (18, 8)],
    &[(16, 12), (18, 12)],
    // Second winding: s1 to the left rectifier leg, s2 to a label.
    &[(22, 8), (24, 8), (24, 10), (26, 10)],
    &[(26, 8), (26, 12)],
    &[(22, 12), (22, 14)],
    &[(30, 8), (30, 12)],
    &[(30, 10), (32, 10)],
    // Rectifier output p (top) with the snubber and the output inductor.
    &[(26, 4), (26, 2), (38, 2)],
    &[(30, 2), (30, 4)],
    &[(34, 2), (34, 4)],
    &[(34, 8), (34, 12)],
    // Rectifier output m (bottom).
    &[(26, 16), (26, 18), (52, 18), (52, 12)],
    &[(30, 16), (30, 18)],
    &[(34, 16), (34, 18)],
    &[(46, 12), (46, 18)],
    // Output node.
    &[(42, 2), (52, 2), (52, 8)],
    &[(46, 2), (46, 8)],
];

/// Junction dots at the T-joints (grid units).
const JUNCTIONS: [(i32, i32); 12] = [
    (6, 2),
    (6, 18),
    (6, 10),
    (12, 10),
    (26, 10),
    (30, 10),
    (30, 2),
    (34, 2),
    (30, 18),
    (34, 18),
    (46, 18),
    (46, 2),
];

/// Net labels: name, position (grid units).
const LABELS: [(&str, (i32, i32)); 6] = [
    ("a", (8, 10)),
    ("a", (16, 8)),
    ("b", (14, 10)),
    ("b", (16, 12)),
    ("s2", (32, 10)),
    ("s2", (22, 14)),
];

/// Ideal device of the drawn symbols (the parts give the datasheet values): a MOSFET with
/// R_DS(on) = 0 and no switching energy, and its synchronous-rectifier diode
/// (V_F0 = 0, r_F = 0).
fn ideal_devices() -> Vec<TemplateDevice> {
    let m = MosfetParams {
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
    let d = synchronous_rectifier(&m);
    (0..FULL_BRIDGE_DEVICES)
        .map(|k| {
            if k < 4 {
                TemplateDevice::Mosfet {
                    params: m.clone(),
                    body_diode: None,
                }
            } else {
                TemplateDevice::Diode(d.clone())
            }
        })
        .collect()
}

/// The core template circuit of the drawn schematic: `study`'s operating point with
/// the output capacitance `c_out` in F (`None`: [`FullBridgeTemplate::nominal_c_out`]) and
/// ideal devices, at 25 °C.
pub(crate) fn template(study: &Study, c_out: Option<f64>) -> Result<PeriodicTemplate, IoError> {
    let Study::FullBridge {
        operating_point: op,
        ..
    } = study
    else {
        return Err(IoError::Invalid("not a full-bridge study".into()));
    };
    let calc = IoError::Calculation;
    let c_out = match c_out {
        Some(c) => c,
        None => FullBridgeTemplate::nominal_c_out(op).map_err(calc)?,
    };
    let t = FullBridgeTemplate::from_operating_point(op, c_out, ideal_devices()).map_err(calc)?;
    Ok(PeriodicTemplate::FullBridge(t))
}

/// The schematic of the phase-shifted full bridge `study` (a [`Study::FullBridge`]): the
/// template circuit of [`template`] placed by hand (module documentation), the switches and
/// rectifiers naming the study's parts. `c_out`: `simulation.c_out` in F where set.
///
/// # Errors
///
/// [`IoError::Invalid`] for another study, [`IoError::Calculation`] when the operating point
/// has no template circuit (e.g. L_lk = 0 or ΔI = 0, or the core's range checks).
pub(super) fn schematic(study: &Study, c_out: Option<f64>) -> Result<Schematic, IoError> {
    let Study::FullBridge {
        primary, rectifier, ..
    } = study
    else {
        return Err(IoError::Invalid("not a full-bridge study".into()));
    };
    let tc = template(study, c_out)?
        .build(&[25.0; FULL_BRIDGE_DEVICES])
        .map_err(IoError::Calculation)?;
    let els = &tc.circuit.elements;
    let part = |name: &str| -> Option<String> {
        let k = ["AU", "AL", "BU", "BL"]
            .iter()
            .position(|s| name.ends_with(s))?;
        match name.as_bytes().first() {
            Some(b'Q') => Some(primary[k].clone()),
            Some(b'D') => Some(rectifier[k].clone()),
            _ => None,
        }
    };
    let mut symbols = Vec::with_capacity(els.len() + LABELS.len() + 1);
    let mut k = 0;
    while k < els.len() {
        let name = &els[k].name;
        let (data, n) =
            next_symbol(&els[k..]).map_err(|e| IoError::Invalid(format!("{name}: {e}")))?;
        // A primary switch is a MOSFET without body diode (the same switch element), so that
        // it can take its library part.
        let data = match data {
            SymbolData::Switch { r_on, r_off, gate } => SymbolData::Mosfet {
                r_on,
                r_off,
                gate,
                body_diode: None,
                synchronous_rectifier: false,
            },
            d => d,
        };
        let (_, (x, y), rotation) = PLACES
            .iter()
            .find(|(p, _, _)| p == name)
            .ok_or_else(|| IoError::Invalid(format!("full bridge: no place for {name}")))?;
        symbols.push(Symbol {
            name: name.clone(),
            data,
            position: GridPoint::new(*x, *y),
            rotation: *rotation,
            mirror: false,
            part: part(name),
            parasitics: Default::default(),
        });
        k += n;
    }
    symbols.push(Symbol {
        name: String::new(),
        data: SymbolData::Ground,
        position: GridPoint::new(0, 18),
        rotation: Rotation::R0,
        mirror: false,
        part: None,
        parasitics: Default::default(),
    });
    for (net, (x, y)) in LABELS {
        symbols.push(Symbol {
            name: String::new(),
            data: SymbolData::NetLabel { net: net.into() },
            position: GridPoint::new(x, y),
            rotation: Rotation::R0,
            mirror: false,
            part: None,
            parasitics: Default::default(),
        });
    }
    Ok(Schematic {
        title: "Phase-shifted full bridge".into(),
        symbols,
        wires: WIRES
            .iter()
            .map(|w| Wire {
                points: w.iter().map(|&(x, y)| GridPoint::new(x, y)).collect(),
            })
            .collect(),
        junctions: JUNCTIONS
            .iter()
            .map(|&(x, y)| GridPoint::new(x, y))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{template_default_study, TemplateTopology};

    /// The drawn schematic is the template circuit: same elements (names, kinds, values) on
    /// the same nodes, no diagnostics, every device naming its part.
    #[test]
    fn schematic_is_the_template_circuit() {
        let study = template_default_study(TemplateTopology::FullBridge);
        let s = schematic(&study, None).unwrap();
        assert!(s.validate().is_empty(), "{:?}", s.validate());
        let n = s.to_circuit().unwrap();
        let tc = template(&study, None)
            .unwrap()
            .build(&[25.0; FULL_BRIDGE_DEVICES])
            .unwrap();
        assert_eq!(n.circuit.elements, tc.circuit.elements);
        assert_eq!(n.circuit.nodes.len(), tc.circuit.nodes.len());
        let Study::FullBridge {
            primary, rectifier, ..
        } = &study
        else {
            unreachable!()
        };
        let parts: Vec<_> = s.symbols.iter().filter_map(|y| y.part.clone()).collect();
        let want: Vec<_> = primary.iter().chain(rectifier).cloned().collect();
        assert_eq!(parts, want);
    }

    #[test]
    fn invalid_operating_points_are_errors() {
        let mut study = template_default_study(TemplateTopology::FullBridge);
        if let Study::FullBridge {
            operating_point, ..
        } = &mut study
        {
            operating_point.l_lk = 0.0;
        }
        assert!(matches!(
            schematic(&study, None),
            Err(IoError::Calculation(_))
        ));
        let buck = template_default_study(TemplateTopology::Buck);
        assert!(matches!(schematic(&buck, None), Err(IoError::Invalid(_))));
    }
}
