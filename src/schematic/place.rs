//! Automatic placement of a circuit on the grid ([`super::Schematic::from_circuit`]).

use std::collections::BTreeMap;
use std::f64::consts::TAU;

use jouleon_core::circuit::{Circuit, Element, ElementKind, NodeId};

use super::{
    AntiparallelDiode, CapacitorBias, Firing, GridPoint, Rotation, Saturation, Schematic,
    SchematicError, Symbol, SymbolData, SymbolWinding, Wire,
};

/// Grid columns per element (a transformer takes one per winding).
const COLUMN: i32 = 4;
/// y of the element centre; its pins are at y = 2 and y = 6.
const ROW: i32 = 4;

/// y of the bus of node k ≥ 1.
fn bus_y(k: usize) -> i32 {
    -2 * i32::try_from(k).unwrap_or(i32::MAX / 4).min(i32::MAX / 4)
}

/// The next element as a symbol, and how many elements it takes (2 with a merged diode).
pub(super) fn next_symbol(els: &[Element]) -> Result<(SymbolData, usize), SchematicError> {
    let e = &els[0];
    // A diode right after `e` with the given name, anode = e.b, cathode = e.a, same r_off.
    let anti = |suffix: &str, r_off: f64| -> Option<AntiparallelDiode> {
        let d = els.get(1)?;
        match d.kind {
            ElementKind::Diode {
                r_on,
                r_off: d_off,
                v_f0,
            } if d.name == format!("{}.{suffix}", e.name)
                && d.a == e.b
                && d.b == e.a
                && d_off == r_off =>
            {
                Some(AntiparallelDiode { r_on, v_f0 })
            }
            _ => None,
        }
    };
    Ok(match &e.kind {
        ElementKind::Resistor { r } => (SymbolData::Resistor { r: *r }, 1),
        ElementKind::Capacitor { c, v0 } => (SymbolData::capacitor(*c, *v0), 1),
        ElementKind::Inductor { l, i0 } => (SymbolData::inductor(*l, *i0), 1),
        ElementKind::NonlinearCapacitor { charge, v0 } => (
            SymbolData::Capacitor {
                c: charge.incremental(0.0),
                v0: *v0,
                bias: Some(CapacitorBias::Charge {
                    v: charge.x.clone(),
                    q: charge.y.clone(),
                }),
            },
            1,
        ),
        ElementKind::SaturableInductor { flux, i0 } => (
            SymbolData::Inductor {
                l: flux.incremental(0.0),
                i0: *i0,
                saturation: Some(Saturation::Flux {
                    i: flux.x.clone(),
                    psi: flux.y.clone(),
                }),
            },
            1,
        ),
        ElementKind::VoltageSource(w) => (
            SymbolData::VoltageSource {
                waveform: w.clone(),
            },
            1,
        ),
        ElementKind::CurrentSource(w) => (
            SymbolData::CurrentSource {
                waveform: w.clone(),
            },
            1,
        ),
        ElementKind::Switch { r_on, r_off, gate } => match anti("body", *r_off) {
            Some(d) => (
                SymbolData::Mosfet {
                    r_on: *r_on,
                    r_off: *r_off,
                    gate: gate.clone(),
                    body_diode: Some(d),
                    synchronous_rectifier: false,
                },
                2,
            ),
            None => (
                SymbolData::Switch {
                    r_on: *r_on,
                    r_off: *r_off,
                    gate: gate.clone(),
                },
                1,
            ),
        },
        ElementKind::Diode { r_on, r_off, v_f0 } => (
            SymbolData::Diode {
                r_on: *r_on,
                r_off: *r_off,
                v_f0: *v_f0,
            },
            1,
        ),
        ElementKind::Thyristor {
            r_on,
            r_off,
            v_t0,
            t_q,
            gate,
        } => {
            if gate.sine.is_some() || gate.complementary || gate.t_dead != 0.0 {
                return Err(SchematicError::Unsupported(format!(
                    "{}: a thyristor symbol has one firing pulse per period, no other gate signal",
                    e.name
                )));
            }
            (
                SymbolData::Thyristor {
                    r_on: *r_on,
                    r_off: *r_off,
                    v_t0: *v_t0,
                    t_q: *t_q,
                    firing: Firing {
                        f_line: gate.f_sw,
                        natural: gate.phase * TAU,
                        alpha: 0.0,
                        width: gate.duty * TAU,
                        follows: None,
                    },
                },
                1,
            )
        }
        ElementKind::Igbt {
            r_on,
            r_off,
            v_ce0,
            gate,
        } => {
            let diode = anti("diode", *r_off);
            let n = if diode.is_some() { 2 } else { 1 };
            (
                SymbolData::Igbt {
                    r_on: *r_on,
                    r_off: *r_off,
                    v_ce0: *v_ce0,
                    gate: gate.clone(),
                    diode,
                },
                n,
            )
        }
        ElementKind::Transformer {
            turns,
            l_m,
            r,
            l_leak,
            i0,
            core,
        } => {
            // The windings `{name}.2` … `{name}.4` right after it (as `Circuit::transformer`).
            let mut windings = vec![SymbolWinding {
                turns: *turns,
                r: *r,
                l_leak: *l_leak,
                i0: *i0,
            }];
            for (k, w) in els.iter().enumerate().skip(1) {
                match &w.kind {
                    ElementKind::Winding {
                        transformer,
                        turns,
                        r,
                        l_leak,
                        i0,
                    } if transformer == &e.name && w.name == format!("{}.{}", e.name, k + 1) => {
                        windings.push(SymbolWinding {
                            turns: *turns,
                            r: *r,
                            l_leak: *l_leak,
                            i0: *i0,
                        })
                    }
                    _ => break,
                }
            }
            let n = windings.len();
            let others = els[n..].iter().any(|w| {
                matches!(&w.kind, ElementKind::Winding { transformer, .. } if transformer == &e.name)
            });
            if !(2..=4).contains(&n) || others {
                return Err(SchematicError::Unsupported(format!(
                    "{}: a transformer symbol needs 2 to 4 windings named \"{0}.2\" … \"{0}.4\" \
                     right after the transformer element",
                    e.name
                )));
            }
            (
                SymbolData::Transformer {
                    l_m: *l_m,
                    windings,
                    core: core.clone(),
                },
                n,
            )
        }
        k => {
            return Err(SchematicError::Unsupported(format!(
                "{}: element kind {k:?} has no schematic symbol",
                e.name
            )))
        }
    })
}

/// Routes of the pins of a transformer placed with winding 1 at column `x`: per pin the wire
/// from the pin to a vertical at the returned x (the vertical then runs up to the bus).
/// Verticals use only columns x, x+1 (mod 4 ≡ 0, 1), where no net label sits.
fn transformer_routes(x: i32, windings: usize) -> Vec<(Vec<GridPoint>, i32)> {
    let p = GridPoint::new;
    let below = |px: i32, py: i32| (vec![p(px, py), p(px, py + 1), p(px + 1, py + 1)], px + 1);
    if windings == 4 {
        // Left: a1 straight up, b1 one column right; a2 and b2 below the symbol to the
        // columns right of the secondary routes (a2's band above b2's, no crossings).
        // Right: as the three-winding secondary.
        return vec![
            (vec![p(x, ROW - 4)], x),
            (vec![p(x, ROW - 2), p(x + 1, ROW - 2)], x + 1),
            (
                vec![
                    p(x, ROW + 2),
                    p(x + 1, ROW + 2),
                    p(x + 1, ROW + 6),
                    p(x + 12, ROW + 6),
                ],
                x + 12,
            ),
            (
                vec![p(x, ROW + 4), p(x, ROW + 7), p(x + 13, ROW + 7)],
                x + 13,
            ),
            (vec![p(x + 4, ROW - 4)], x + 4),
            (vec![p(x + 4, ROW - 2), p(x + 5, ROW - 2)], x + 5),
            (vec![p(x + 4, ROW + 2), p(x + 8, ROW + 2)], x + 8),
            (vec![p(x + 4, ROW + 4), p(x + 9, ROW + 4)], x + 9),
        ];
    }
    let mut r = vec![(vec![p(x, ROW - 2)], x), below(x, ROW + 2)];
    if windings == 3 {
        r.push((vec![p(x + 4, ROW - 4)], x + 4));
        r.push((vec![p(x + 4, ROW - 2), p(x + 5, ROW - 2)], x + 5));
        r.push((vec![p(x + 4, ROW + 2), p(x + 8, ROW + 2)], x + 8));
        r.push((vec![p(x + 4, ROW + 4), p(x + 9, ROW + 4)], x + 9));
    } else {
        r.push((vec![p(x + 4, ROW - 2)], x + 4));
        r.push(below(x + 4, ROW + 2));
    }
    r
}

pub(super) fn from_circuit(circuit: &Circuit, title: &str) -> Result<Schematic, SchematicError> {
    circuit
        .validate()
        .map_err(|e| SchematicError::Unsupported(e.to_string()))?;
    if let Some(n) = circuit
        .nodes
        .iter()
        .find(|n| n.trim().is_empty() || super::netlist::is_ground_name(n))
    {
        return Err(SchematicError::Unsupported(format!(
            "node \"{n}\": a net label of this name would be ground or empty"
        )));
    }
    // Parts: (data, name, nodes of the pins) in element order.
    let mut parts = Vec::new();
    let mut i = 0;
    while i < circuit.elements.len() {
        let (data, n) = next_symbol(&circuit.elements[i..])?;
        let e = &circuit.elements[i];
        let nodes: Vec<NodeId> = if matches!(data, SymbolData::Transformer { .. }) {
            circuit.elements[i..i + n]
                .iter()
                .flat_map(|w| [w.a, w.b])
                .collect()
        } else {
            vec![e.a, e.b]
        };
        parts.push((data, e.name.clone(), nodes));
        i += n;
    }
    // Columns left to right by the smallest non-ground node (stable); a transformer takes
    // one column per winding.
    let key = |nodes: &[NodeId]| {
        nodes
            .iter()
            .map(|n| n.0)
            .filter(|&k| k != 0)
            .min()
            .unwrap_or(0)
    };
    let width = |d: &SymbolData| match d {
        SymbolData::Transformer { windings, .. } => windings.len() as i32,
        _ => 1,
    };
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&p| key(&parts[p].2));
    let mut column = vec![0i32; parts.len()];
    let mut next = 0i32;
    for &p in &order {
        column[p] = next;
        next = next.saturating_add(COLUMN.saturating_mul(width(&parts[p].0)));
    }

    let mut symbols = Vec::new();
    let mut extra = Vec::new();
    let mut wires = Vec::new();
    // Per node: x of each wire end on its bus.
    let mut bus: BTreeMap<usize, Vec<i32>> = BTreeMap::new();
    for (p, (data, name, nodes)) in parts.into_iter().enumerate() {
        let x = column[p];
        if let SymbolData::Transformer { windings, .. } = &data {
            let routes = transformer_routes(x, windings.len());
            symbols.push(Symbol {
                name,
                data,
                position: GridPoint::new(x + 2, ROW),
                rotation: Rotation::R0,
                mirror: false,
                part: None,
                parasitics: Default::default(),
            });
            for ((mut points, vx), n) in routes.into_iter().zip(nodes) {
                if n == NodeId::GROUND {
                    extra.push(Symbol {
                        name: String::new(),
                        data: SymbolData::Ground,
                        position: points[0],
                        rotation: Rotation::R0,
                        mirror: false,
                        part: None,
                        parasitics: Default::default(),
                    });
                    continue;
                }
                points.push(GridPoint::new(vx, bus_y(n.0)));
                wires.push(Wire { points });
                bus.entry(n.0).or_default().push(vx);
            }
            continue;
        }
        let (a, b) = (nodes[0], nodes[1]);
        // Pin a on top (rotation 0) unless a is ground (then rotation 180: b on top).
        let (rotation, top, bottom) = if a == NodeId::GROUND {
            (Rotation::R180, b, a)
        } else {
            (Rotation::R0, a, b)
        };
        symbols.push(Symbol {
            name,
            data,
            position: GridPoint::new(x, ROW),
            rotation,
            mirror: false,
            part: None,
            parasitics: Default::default(),
        });
        // Top pin (never ground: a ≠ b) straight up to its bus.
        wires.push(Wire {
            points: vec![GridPoint::new(x, ROW - 2), GridPoint::new(x, bus_y(top.0))],
        });
        bus.entry(top.0).or_default().push(x);
        if bottom == NodeId::GROUND {
            extra.push(Symbol {
                name: String::new(),
                data: SymbolData::Ground,
                position: GridPoint::new(x, ROW + 2),
                rotation: Rotation::R0,
                mirror: false,
                part: None,
                parasitics: Default::default(),
            });
        } else {
            // Down, one column right, then up to the bus: never through the top pin.
            wires.push(Wire {
                points: vec![
                    GridPoint::new(x, ROW + 2),
                    GridPoint::new(x, ROW + 3),
                    GridPoint::new(x + 1, ROW + 3),
                    GridPoint::new(x + 1, bus_y(bottom.0)),
                ],
            });
            bus.entry(bottom.0).or_default().push(x + 1);
        }
    }
    let mut junctions = Vec::new();
    for (k, xs) in bus {
        let y = bus_y(k);
        let (lo, hi) = (
            xs.iter().copied().min().unwrap_or(0),
            xs.iter().copied().max().unwrap_or(0),
        );
        // The label sits 2 columns left of the first wire end: x ≡ 2 or 3 (mod 4), where no
        // element wire runs.
        let start = lo - 2;
        wires.push(Wire {
            points: vec![GridPoint::new(start, y), GridPoint::new(hi, y)],
        });
        junctions.extend(
            xs.iter()
                .filter(|&&x| x != hi)
                .map(|&x| GridPoint::new(x, y)),
        );
        extra.push(Symbol {
            name: String::new(),
            data: SymbolData::NetLabel {
                net: circuit.nodes[k - 1].clone(),
            },
            position: GridPoint::new(start, y),
            rotation: Rotation::R0,
            mirror: false,
            part: None,
            parasitics: Default::default(),
        });
    }
    symbols.extend(extra);
    Ok(Schematic {
        title: title.to_string(),
        symbols,
        wires,
        junctions,
    })
}
