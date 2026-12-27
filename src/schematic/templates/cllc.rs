//! Hand-placed schematic of the CLLC resonant converter template study, and the layout it
//! shares with the bidirectional CLL ([`super::bidirectional_cll`]).
//!
//! The element values come from the core's mode-3 template
//! (`jouleon_core::circuit::templates::CllcTemplate` / `BidirectionalCllTemplate`
//! `::from_operating_point` of the study's operating point), so the schematic is the template
//! circuit: same elements in the same order, same node order and names (net labels). The
//! Both bridges are drawn as MOSFETs that name their study placements in
//! [`crate::schematic::Symbol::part`] (positions as in [`Study::Cllc`]), since the converter
//! is bidirectional with MOSFETs on both sides. The driving bridge (primary forward,
//! secondary reverse) is gate-driven; its own on-state values are ideal (R_on = 0 Ω, no body
//! diode), the project run takes the datasheet model of the part. The receiving bridge is
//! marked as synchronous rectifier (`SymbolData::Mosfet::synchronous_rectifier`): it becomes
//! the template's ideal diode (anode = source, R_DS(on) of the part, V_F0 = 0), so the
//! schematic stays the template circuit.
//!
//! Layout (grid units, x right, y down): V_1 at x = 0, the primary legs a (x = 6) and
//! b (x = 10) between the rails y = 0 and y = 14, the series capacitor C_1 from a to x at
//! y = 5, the transformer at (20, 7) with the dotted pins on top, the CLLC's C_r2 from y to d
//! at y = 9, the secondary legs c (x = 30) and d (x = 34), V_2 at x = 38. The snubber C_sn,
//! R_sn sits below the receiving bridge (y = 16…20), connected by net labels. Wires that only
//! cross (a over leg b, d over leg c) are not connected (no vertex at the crossing).

use jouleon_core::circuit::templates::{
    BidirectionalCllTemplate, CllcTemplate, PeriodicTemplate, TemplateDevice, RESONANT_SWITCH_NAMES,
};
use jouleon_core::circuit::{Circuit, ElementKind};
use jouleon_core::topology::{PowerDirection, RESONANT_SWITCHES};

use super::Schematic;
use crate::schematic::{GridPoint, Rotation, Symbol, SymbolData, SymbolWinding, Wire};
use crate::{IoError, Study};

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
    part: Option<&String>,
) -> Symbol {
    Symbol {
        name: name.into(),
        data,
        position: p(at.0, at.1),
        rotation,
        mirror: false,
        part: part.cloned(),
        parasitics: Default::default(),
    }
}

fn label(net: &str, at: (i32, i32)) -> Symbol {
    let data = SymbolData::NetLabel { net: net.into() };
    symbol("", data, at, Rotation::R0, None)
}

fn missing(name: &str) -> IoError {
    IoError::Invalid(format!(
        "the resonant template circuit has no element \"{name}\" of the expected kind"
    ))
}

/// The kind of the element `name` of `c`.
fn kind<'a>(c: &'a Circuit, name: &str) -> Result<&'a ElementKind, IoError> {
    c.elements
        .iter()
        .find(|e| e.name == name)
        .map(|e| &e.kind)
        .ok_or_else(|| missing(name))
}

/// A resonant study's template circuit with ideal devices, its power direction and the eight
/// placement ids in position order.
type IdealTemplate<'a> = (Circuit, PowerDirection, Vec<&'a String>);

/// The study's mode-3 template circuit with ideal devices (R_on = 0 Ω), its power direction
/// and the eight placement ids in position order; `None` for another study.
pub(super) fn ideal_template(study: &Study) -> Option<Result<IdealTemplate<'_>, IoError>> {
    let ideal = vec![TemplateDevice::Resistive { r_on: 0.0 }; RESONANT_SWITCHES];
    let (t, dir, primary, secondary) = match study {
        Study::Cllc {
            operating_point: o,
            primary,
            secondary,
            ..
        } => (
            CllcTemplate::from_operating_point(o, ideal).map(PeriodicTemplate::Cllc),
            o.direction,
            primary,
            secondary,
        ),
        Study::BidirectionalCll {
            operating_point: o,
            primary,
            secondary,
            ..
        } => (
            BidirectionalCllTemplate::from_operating_point(o, ideal)
                .map(PeriodicTemplate::BidirectionalCll),
            o.direction,
            primary,
            secondary,
        ),
        _ => return None,
    };
    let parts = primary.iter().chain(secondary).collect();
    Some(
        t.and_then(|t| t.build(&[25.0; RESONANT_SWITCHES]))
            .map(|tc| (tc.circuit, dir, parts))
            .map_err(IoError::Calculation),
    )
}

/// The layout of a resonant study (module docs) with `title`.
pub(super) fn resonant_schematic(study: &Study, title: &str) -> Result<Schematic, IoError> {
    let (c, dir, parts) = ideal_template(study)
        .ok_or_else(|| IoError::Invalid("not a resonant converter study".into()))??;
    let reverse = dir == PowerDirection::Reverse;

    let source = |name: &str| match kind(&c, name)? {
        ElementKind::VoltageSource(w) => Ok(SymbolData::VoltageSource {
            waveform: w.clone(),
        }),
        _ => Err(missing(name)),
    };
    let passive = |name: &str| match kind(&c, name)? {
        ElementKind::Capacitor { c, v0 } => Ok(SymbolData::Capacitor { c: *c, v0: *v0 }),
        ElementKind::Resistor { r } => Ok(SymbolData::Resistor { r: *r }),
        _ => Err(missing(name)),
    };
    // Switch position k: a MOSFET (drain on top) on both bridges, gate-driven on the driving
    // bridge and an ideal synchronous rectifier on the receiving bridge (the template's ideal
    // diode, anode = source), each naming its study placement.
    let device = |k: usize| -> Result<(SymbolData, Rotation, Option<&String>), IoError> {
        let name = RESONANT_SWITCH_NAMES[k];
        let data = match kind(&c, name)? {
            ElementKind::Switch { r_on, r_off, gate } => SymbolData::Mosfet {
                r_on: *r_on,
                r_off: *r_off,
                gate: gate.clone(),
                body_diode: None,
                synchronous_rectifier: false,
            },
            ElementKind::Diode { r_on, r_off, .. } => SymbolData::Mosfet {
                r_on: *r_on,
                r_off: *r_off,
                // Not used by a synchronous rectifier; the matching position of the driving
                // bridge, so that switching the flag off gives a plain synchronous gating.
                gate: match kind(&c, RESONANT_SWITCH_NAMES[(k + 4) % RESONANT_SWITCHES])? {
                    ElementKind::Switch { gate, .. } => gate.clone(),
                    _ => return Err(missing(name)),
                },
                body_diode: None,
                synchronous_rectifier: true,
            },
            _ => return Err(missing(name)),
        };
        Ok((data, Rotation::R0, Some(parts[k])))
    };
    let transformer = match (kind(&c, "T")?, kind(&c, "T.2")?) {
        (
            ElementKind::Transformer {
                turns,
                l_m,
                r,
                l_leak,
                i0,
                core,
            },
            ElementKind::Winding {
                turns: turns_2,
                r: r_2,
                l_leak: l_leak_2,
                i0: i0_2,
                ..
            },
        ) => SymbolData::Transformer {
            l_m: *l_m,
            windings: vec![
                SymbolWinding {
                    turns: *turns,
                    r: *r,
                    l_leak: *l_leak,
                    i0: *i0,
                },
                SymbolWinding {
                    turns: *turns_2,
                    r: *r_2,
                    l_leak: *l_leak_2,
                    i0: *i0_2,
                },
            ],
            core: core.clone(),
        },
        _ => return Err(missing("T")),
    };
    // Primary series capacitor (C_r1 or C_s) and the optional secondary one (C_r2): the
    // capacitors other than the snubber, in element order.
    let caps: Vec<&str> = c
        .elements
        .iter()
        .filter(|e| matches!(e.kind, ElementKind::Capacitor { .. }) && e.name != "C_sn")
        .map(|e| e.name.as_str())
        .collect();
    let (c_1, c_2) = match caps.as_slice() {
        [c_1] => (*c_1, None),
        [c_1, c_2] => (*c_1, Some(*c_2)),
        _ => return Err(missing("C_1")),
    };

    // Switch positions: (x of the leg, y) per core position.
    let place = [
        (6, 2),
        (6, 12),
        (10, 2),
        (10, 12),
        (30, 2),
        (30, 12),
        (34, 2),
        (34, 12),
    ];
    let mut symbols = vec![symbol("V_1", source("V_1")?, (0, 7), Rotation::R0, None)];
    for (k, &at) in place.iter().enumerate().take(4) {
        let (data, rot, part) = device(k)?;
        symbols.push(symbol(RESONANT_SWITCH_NAMES[k], data, at, rot, part));
    }
    // C_1 from a (left pin) to x (right pin): rotated by 270°.
    symbols.push(symbol(c_1, passive(c_1)?, (14, 5), Rotation::R270, None));
    symbols.push(symbol("T", transformer, (20, 7), Rotation::R0, None));
    if let Some(c_2) = c_2 {
        // C_r2 from y (left) to d (right).
        symbols.push(symbol(c_2, passive(c_2)?, (26, 9), Rotation::R270, None));
    }
    for (k, &at) in place.iter().enumerate().skip(4) {
        let (data, rot, part) = device(k)?;
        symbols.push(symbol(RESONANT_SWITCH_NAMES[k], data, at, rot, part));
    }
    // Snubber below the receiving bridge: C_sn (top pin on its first net) and R_sn rotated by
    // 180° (pin a = s at the bottom), joined at the bottom by net s.
    let (x_sn, net_a, net_b) = if reverse {
        (12, "a", "b")
    } else {
        (30, "c", "d")
    };
    symbols.push(symbol(
        "C_sn",
        passive("C_sn")?,
        (x_sn, 18),
        Rotation::R0,
        None,
    ));
    symbols.push(symbol(
        "R_sn",
        passive("R_sn")?,
        (x_sn + 4, 18),
        Rotation::R180,
        None,
    ));
    symbols.push(symbol("V_2", source("V_2")?, (38, 7), Rotation::R0, None));
    symbols.push(symbol("", SymbolData::Ground, (2, 14), Rotation::R0, None));
    let y_net = if c_2.is_some() { "y" } else { "d" };
    for (net, at) in [
        ("in", (3, 0)),
        ("a", (8, 5)),
        ("x", (17, 5)),
        ("b", (14, 9)),
        ("c", (26, 5)),
        (y_net, (23, 9)),
        ("d", (32, 9)),
        ("out", (36, 0)),
        ("out_n", (36, 14)),
        (net_a, (x_sn, 16)),
        (net_b, (x_sn + 4, 16)),
        ("s", (x_sn + 2, 20)),
    ] {
        symbols.push(label(net, at));
    }
    let mut wires = vec![
        // Primary rails and V_1.
        wire(&[(0, 5), (0, 0), (10, 0)]),
        wire(&[(0, 9), (0, 14), (10, 14)]),
        // Primary legs; a to C_1 (crossing leg b), C_1 to winding 1, b to winding 1.
        wire(&[(6, 4), (6, 10)]),
        wire(&[(10, 4), (10, 10)]),
        wire(&[(6, 5), (12, 5)]),
        wire(&[(16, 5), (18, 5)]),
        wire(&[(10, 9), (18, 9)]),
        // Winding 2 (dotted end c) to leg c.
        wire(&[(22, 5), (30, 5)]),
        // Secondary legs and rails, V_2.
        wire(&[(30, 4), (30, 10)]),
        wire(&[(34, 4), (34, 10)]),
        wire(&[(30, 0), (38, 0), (38, 5)]),
        wire(&[(30, 14), (38, 14), (38, 9)]),
        // Snubber: C_sn bottom to R_sn bottom (net s).
        wire(&[(x_sn, 20), (x_sn + 4, 20)]),
    ];
    if c_2.is_some() {
        // Winding 2 end y to C_r2, C_r2 to leg d (crossing leg c).
        wires.push(wire(&[(22, 9), (24, 9)]));
        wires.push(wire(&[(28, 9), (34, 9)]));
    } else {
        // Winding 2 end d to leg d (crossing leg c).
        wires.push(wire(&[(22, 9), (34, 9)]));
    }
    let junctions = [
        (6, 0),
        (6, 14),
        (6, 5),
        (10, 9),
        (30, 5),
        (34, 9),
        (34, 0),
        (34, 14),
    ]
    .iter()
    .map(|&(x, y)| p(x, y))
    .collect();
    Ok(Schematic {
        title: title.into(),
        symbols,
        wires,
        junctions,
    })
}

/// The schematic of the CLLC resonant converter `study` (a [`Study::Cllc`]).
///
/// # Errors
///
/// [`IoError::Invalid`] for another study, [`IoError::Calculation`] for an operating point
/// the core rejects.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    if !matches!(study, Study::Cllc { .. }) {
        return Err(IoError::Invalid("not a CLLC study".into()));
    }
    resonant_schematic(study, "CLLC resonant converter")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::Severity;
    use crate::{template_default_study, TemplateTopology};

    /// The layout gives the template circuit back exactly (elements, values, node order and
    /// names), forward and reverse, for both resonant studies; so its mode-3 result is the
    /// template's.
    #[test]
    fn layouts_are_the_template_circuits() {
        for t in [TemplateTopology::Cllc, TemplateTopology::BidirectionalCll] {
            for dir in [PowerDirection::Forward, PowerDirection::Reverse] {
                let mut study = template_default_study(t);
                match &mut study {
                    Study::Cllc {
                        operating_point, ..
                    } => operating_point.direction = dir,
                    Study::BidirectionalCll {
                        operating_point, ..
                    } => {
                        operating_point.direction = dir;
                        // Reverse needs V_1/(n·V_2) < 1 for the FHA start state (the
                        // circuit itself does not, the start is then zero).
                        operating_point.v_out = 48.0;
                    }
                    _ => unreachable!(),
                }
                let s = crate::schematic::templates::template_schematic(&study).unwrap();
                let diags = s.validate();
                assert!(
                    diags.iter().all(|d| d.severity != Severity::Error),
                    "{t} {dir:?}: {diags:?}"
                );
                let (want, _, parts) = ideal_template(&study).unwrap().unwrap();
                assert_eq!(s.to_circuit().unwrap().circuit, want, "{t} {dir:?}");
                // Both bridges are MOSFETs naming the study's placements; exactly the
                // receiving bridge is the synchronous rectifier.
                let fets: Vec<(&String, bool)> = s
                    .symbols
                    .iter()
                    .filter_map(|x| match (&x.data, &x.part) {
                        (
                            SymbolData::Mosfet {
                                synchronous_rectifier,
                                ..
                            },
                            Some(p),
                        ) => Some((p, *synchronous_rectifier)),
                        _ => None,
                    })
                    .collect();
                let receiving = |k: usize| (k < 4) == (dir == PowerDirection::Reverse);
                let want_fets: Vec<(&String, bool)> = parts
                    .iter()
                    .enumerate()
                    .map(|(k, p)| (*p, receiving(k)))
                    .collect();
                assert_eq!(fets, want_fets, "{t} {dir:?}");
                assert!(
                    !s.symbols
                        .iter()
                        .any(|x| matches!(x.data, SymbolData::Diode { .. })),
                    "{t} {dir:?}: no diode symbols"
                );
            }
        }
    }

    #[test]
    fn other_studies_and_bad_operating_points_are_errors() {
        let buck = template_default_study(TemplateTopology::Buck);
        assert!(matches!(schematic(&buck), Err(IoError::Invalid(_))));
        let mut study = template_default_study(TemplateTopology::Cllc);
        if let Study::Cllc {
            operating_point, ..
        } = &mut study
        {
            operating_point.l_m = -1.0;
        }
        assert!(matches!(schematic(&study), Err(IoError::Calculation(_))));
    }
}
