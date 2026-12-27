//! Puts an artificial network between the supply and the rest of a drawn circuit.

use jouleon_core::circuit::{NodeId, Waveform};
use jouleon_core::emc::ArtificialNetwork;

use super::has_network;
use crate::schematic::{GridPoint, Rotation, Schematic, Symbol, SymbolData, Wire};

/// Net of the reference (protective earth) of an inserted network.
const REFERENCE: &str = "PE";

/// Moves the DC voltage source `source` (default: the only one of the circuit) to the left of the
/// circuit and connects it to the nets where it was through a new artificial network with the
/// values `network`. Returns the name of the new symbol.
///
/// The nets are joined by net labels, so the drawing of the converter stays as it is. The
/// reference of the network is the net `PE`. It is a net of its own: neither supply line is the
/// reference, also if one of them is the ground of the drawing (node 0). Connect capacitors to the
/// reference with this label.
///
/// Errors (text for the user; `schematic` is unchanged): the schematic is not valid, already has a
/// network, or has no DC voltage source of this name (or not exactly one without a name).
pub fn insert_network(
    schematic: &mut Schematic,
    source: Option<&str>,
    network: ArtificialNetwork,
) -> Result<String, String> {
    network.validate().map_err(|e| e.to_string())?;
    if has_network(schematic) {
        return Err("the schematic already has an artificial network".into());
    }
    let n = schematic.to_circuit().map_err(|e| e.to_string())?;
    let is_dc = |s: &Symbol| {
        matches!(
            s.data,
            SymbolData::VoltageSource {
                waveform: Waveform::Dc { .. }
            }
        ) && source.is_none_or(|name| s.name == name)
    };
    let found: Vec<usize> = (0..schematic.symbols.len())
        .filter(|&k| is_dc(&schematic.symbols[k]))
        .collect();
    let &[k] = found.as_slice() else {
        return Err(match (source, found.len()) {
            (Some(name), _) => format!("the circuit has no DC voltage source \"{name}\""),
            (None, 0) => "the circuit has no DC voltage source as supply".into(),
            (None, _) => format!(
                "the circuit has several DC voltage sources ({}): name the supply",
                found
                    .iter()
                    .map(|&k| schematic.symbols[k].name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        });
    };
    let nets: Vec<NodeId> = n.symbol_nodes[k].iter().copied().flatten().collect();
    let &[plus, minus] = nets.as_slice() else {
        return Err(format!(
            "{}: both pins must be connected",
            schematic.symbols[k].name
        ));
    };

    let mut s = schematic.clone();
    let taken = &n.circuit.nodes;
    let free = |base: &str| {
        let is_free = |x: &String| {
            taken.iter().all(|t| !t.eq_ignore_ascii_case(x))
                && schematic.symbols.iter().all(|y| y.name != *x)
        };
        (1..)
            .map(|i| {
                if i == 1 {
                    base.to_string()
                } else {
                    format!("{base}_{i}")
                }
            })
            .find(is_free)
            .unwrap_or_default()
    };
    let plain = |name: &str, data: SymbolData, x: i32, y: i32| Symbol {
        name: name.into(),
        data,
        position: GridPoint::new(x, y),
        rotation: Rotation::R0,
        mirror: false,
        part: None,
        parasitics: Default::default(),
    };
    // The symbol that stands for the net of an old pin, at a new place. A net without a name gets
    // a label where the source was.
    let mut end_symbol = |node: NodeId, old: GridPoint, base: &str| -> SymbolData {
        if node == NodeId::GROUND {
            // The ground symbol may have been held by the pin of the source alone.
            return SymbolData::Ground;
        }
        let label = schematic
            .symbols
            .iter()
            .enumerate()
            .find_map(|(j, y)| match &y.data {
                SymbolData::NetLabel { net } if n.symbol_nodes[j].first() == Some(&Some(node)) => {
                    Some(net.clone())
                }
                _ => None,
            });
        let net = label.unwrap_or_else(|| {
            let net = free(base);
            let data = SymbolData::NetLabel { net: net.clone() };
            s.symbols.push(plain("", data, old.x, old.y));
            net
        });
        SymbolData::NetLabel { net }
    };
    let pins = schematic.symbols[k].pins();
    let ends = [
        end_symbol(plus, pins[0], "line_1"),
        end_symbol(minus, pins[1], "line_2"),
    ];

    // Left of everything: source, network, labels.
    let points = || {
        s.symbols
            .iter()
            .flat_map(|y| y.pins())
            .chain(s.wires.iter().flat_map(|w| w.points.iter().copied()))
    };
    let left = points().map(|p| p.x).min().unwrap_or(0);
    let y = points().map(|p| p.y).min().unwrap_or(0) + 2;
    let x = left - 9;
    let moved = &mut s.symbols[k];
    moved.position = GridPoint::new(x - 6, y);
    moved.rotation = Rotation::R0;
    moved.mirror = false;
    let name = (1..)
        .map(|i| format!("LISN{i}"))
        .find(|x| schematic.symbols.iter().all(|y| y.name != *x))
        .unwrap_or_default();
    s.symbols
        .push(plain(&name, SymbolData::Lisn(network), x, y));
    let mut wire = |points: &[(i32, i32)]| {
        s.wires.push(Wire {
            points: points.iter().map(|&(x, y)| GridPoint::new(x, y)).collect(),
        })
    };
    wire(&[(x - 6, y - 2), (x - 3, y - 2)]);
    wire(&[(x - 6, y + 2), (x - 3, y + 2)]);
    for (data, dy) in ends.into_iter().zip([-2, 2]) {
        wire(&[(x + 3, y + dy), (x + 5, y + dy)]);
        s.symbols.push(plain("", data, x + 5, y + dy));
    }
    let net = free(REFERENCE);
    s.symbols
        .push(plain("", SymbolData::NetLabel { net }, x, y + 4));
    s.to_circuit().map_err(|e| e.to_string())?;
    *schematic = s;
    Ok(name)
}
