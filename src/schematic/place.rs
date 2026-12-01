//! Automatic placement of a circuit on the grid ([`super::Schematic::from_circuit`]).

use std::collections::BTreeMap;

use jouleon_core::circuit::{Circuit, Element, ElementKind, NodeId};

use super::{
    AntiparallelDiode, GridPoint, Rotation, Schematic, SchematicError, Symbol, SymbolData, Wire,
};

/// Grid columns per element.
const COLUMN: i32 = 4;
/// y of the element centre; its pins are at y = 2 and y = 6.
const ROW: i32 = 4;

/// y of the bus of node k ≥ 1.
fn bus_y(k: usize) -> i32 {
    -2 * i32::try_from(k).unwrap_or(i32::MAX / 4).min(i32::MAX / 4)
}

/// The next element as a symbol, and how many elements it takes (2 with a merged diode).
fn next_symbol(els: &[Element]) -> Result<(SymbolData, usize), SchematicError> {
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
        ElementKind::Capacitor { c, v0 } => (SymbolData::Capacitor { c: *c, v0: *v0 }, 1),
        ElementKind::Inductor { l, i0 } => (SymbolData::Inductor { l: *l, i0: *i0 }, 1),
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
        k => {
            return Err(SchematicError::Unsupported(format!(
                "{}: element kind {k:?} has no schematic symbol",
                e.name
            )))
        }
    })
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
    // Parts: (data, name, a, b) in element order.
    let mut parts = Vec::new();
    let mut i = 0;
    while i < circuit.elements.len() {
        let (data, n) = next_symbol(&circuit.elements[i..])?;
        let e = &circuit.elements[i];
        parts.push((data, e.name.clone(), e.a, e.b));
        i += n;
    }
    // Columns left to right by the smallest non-ground node (stable).
    let key = |a: NodeId, b: NodeId| match (a.0, b.0) {
        (0, k) | (k, 0) => k,
        (x, y) => x.min(y),
    };
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&p| key(parts[p].2, parts[p].3));
    let mut column = vec![0i32; parts.len()];
    for (c, &p) in order.iter().enumerate() {
        column[p] = COLUMN * i32::try_from(c).unwrap_or(i32::MAX / COLUMN);
    }

    let mut symbols = Vec::new();
    let mut extra = Vec::new();
    let mut wires = Vec::new();
    // Per node: x of each wire end on its bus.
    let mut bus: BTreeMap<usize, Vec<i32>> = BTreeMap::new();
    for (p, (data, name, a, b)) in parts.into_iter().enumerate() {
        let x = column[p];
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
