//! Draws a filter between the artificial network and the converter of a schematic.

use jouleon_core::circuit::{Circuit, NodeId};

use super::network;
use crate::circuit::CircuitRunError;
use crate::schematic::{
    GridPoint, Parasitics, Rotation, Schematic, Symbol, SymbolData, SymbolKind, Wire,
};

/// Net of the reference (protective earth), if it has no name yet.
const REFERENCE: &str = "PE";

/// Grid units between two parts of the filter along the lines.
const STEP: i32 = 6;

/// One step of the filter along the lines, from the artificial network to the converter.
pub(super) enum Link {
    /// A part between the lines.
    Across(NewPart),
    /// A choke with one winding in each line.
    Choke(NewPart),
    /// One part in each line.
    InLines([NewPart; 2]),
    /// One part from each line to the reference.
    ToReference([NewPart; 2]),
    /// Two parts in series between the lines.
    AcrossInSeries([NewPart; 2]),
}

/// A part to draw. Its name is `prefix` with the next free number.
pub(super) struct NewPart {
    pub prefix: &'static str,
    pub data: SymbolData,
    pub parasitics: Parasitics,
}

/// The drawn filter.
pub(super) struct Drawn {
    pub schematic: Schematic,
    /// Names of the new parts in the order of the links.
    pub parts: Vec<String>,
    /// Names of the nets on the converter side, line 1 and line 2.
    pub converter: [String; 2],
}

fn plain(name: String, data: SymbolData, at: GridPoint, rotation: Rotation) -> Symbol {
    Symbol {
        name,
        data,
        position: at,
        rotation,
        mirror: false,
        part: None,
        parasitics: Parasitics::default(),
    }
}

/// The first name `base`, `base_2`, … that no net and no symbol has.
fn free_net(s: &Schematic, c: &Circuit, base: &str) -> String {
    let is_free = |x: &String| {
        c.nodes.iter().all(|t| !t.eq_ignore_ascii_case(x))
            && s.symbols.iter().all(|y| match &y.data {
                SymbolData::NetLabel { net } => !net.eq_ignore_ascii_case(x),
                _ => y.name != *x,
            })
    };
    (1..)
        .map(|i| match i {
            1 => base.to_string(),
            i => format!("{base}_{i}"),
        })
        .find(is_free)
        .unwrap_or_default()
}

/// `s` with labels that join nothing: its nets are those of the drawn wires alone.
fn without_labels(s: &Schematic) -> Schematic {
    let mut s = s.clone();
    for (k, y) in s.symbols.iter_mut().enumerate() {
        if matches!(y.data, SymbolData::Ground | SymbolData::NetLabel { .. }) {
            y.data = SymbolData::NetLabel {
                net: format!("label {k}"),
            };
        }
    }
    s
}

/// The symbols and wires that hang on the supply side of the network `lisn` by wires, with the
/// network itself: they can move together. The network alone if something of it reaches the
/// converter or lies to the right of the network.
fn supply_side(s: &Schematic, lisn: usize) -> (Vec<usize>, Vec<usize>) {
    let nets = without_labels(s).nets();
    let mut inside = vec![nets.pins[lisn][0], nets.pins[lisn][1], nets.pins[lisn][4]];
    let mut symbols = vec![lisn];
    let mut at = 0;
    while at < inside.len() {
        for (k, pins) in nets.pins.iter().enumerate() {
            if !symbols.contains(&k) && pins.contains(&inside[at]) {
                symbols.push(k);
                let new: Vec<usize> = pins
                    .iter()
                    .copied()
                    .filter(|n| !inside.contains(n))
                    .collect();
                inside.extend(new);
            }
        }
        at += 1;
    }
    let converter = &nets.pins[lisn][2..4];
    let wires: Vec<usize> = (0..s.wires.len())
        .filter(|&w| inside.contains(&nets.wires[w]))
        .collect();
    let right = s.symbols[lisn].pins()[2].x;
    let points = symbols
        .iter()
        .flat_map(|&k| s.symbols[k].pins())
        .chain(wires.iter().flat_map(|&w| s.wires[w].points.clone()));
    let upright = s.symbols[lisn].rotation == Rotation::R0 && !s.symbols[lisn].mirror;
    if upright
        && !converter.iter().any(|n| inside.contains(n))
        && points.map(|p| p.x).max() <= Some(right)
    {
        (symbols, wires)
    } else {
        (vec![lisn], Vec::new())
    }
}

/// Removes the wires and labels at the points `at` that no part touches any more and that join no
/// two names.
fn remove_stubs(s: &mut Schematic, at: &[GridPoint]) {
    let nets = without_labels(s).nets();
    let mut gone = Vec::new();
    for (k, y) in s.symbols.iter().enumerate() {
        if y.pins().iter().any(|p| at.contains(p)) {
            gone.push(nets.pins[k][0]);
        }
    }
    for (k, w) in s.wires.iter().enumerate() {
        if w.points.iter().any(|p| at.contains(p)) {
            gone.push(nets.wires[k]);
        }
    }
    gone.retain(|n| {
        let on: Vec<&Symbol> = (0..s.symbols.len())
            .filter(|&k| nets.pins[k].contains(n))
            .map(|k| &s.symbols[k])
            .collect();
        let mut names: Vec<&str> = Vec::new();
        for y in &on {
            match &y.data {
                SymbolData::Ground => names.push("0"),
                SymbolData::NetLabel { net } => names.push(net),
                _ => return false,
            }
        }
        names.sort_unstable();
        names.dedup();
        names.len() <= 1
    });
    let mut k = 0;
    s.symbols.retain(|_| {
        k += 1;
        !nets.pins[k - 1].iter().any(|n| gone.contains(n))
    });
    let mut k = 0;
    s.wires.retain(|_| {
        k += 1;
        !gone.contains(&nets.wires[k - 1])
    });
    let mut k = 0;
    s.junctions.retain(|_| {
        k += 1;
        nets.junctions[k - 1].is_none_or(|n| !gone.contains(&n))
    });
}

/// Draws the filter `links` between the artificial network of `schematic` and its converter: the
/// network moves to the left with what is wired to its supply side, the filter comes to its right,
/// and net labels join the converter, whose drawing stays as it is.
pub(super) fn draw_filter(
    schematic: &Schematic,
    links: Vec<Link>,
) -> Result<Drawn, CircuitRunError> {
    let (lisn, _) = network(schematic)?;
    let n = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let mut s = schematic.clone();
    let node = |k: usize| n.symbol_nodes[lisn][k];
    let old = schematic.symbols[lisn].pins();

    // Every net at the network gets a name, with a label where the pin was.
    let bases = ["supply_1", "supply_2", "line_1", "line_2", REFERENCE];
    let mut names: Vec<SymbolData> = Vec::with_capacity(5);
    for (k, base) in bases.iter().enumerate() {
        let name = if node(k) == Some(NodeId::GROUND) {
            SymbolData::Ground
        } else {
            let label = s
                .symbols
                .iter()
                .enumerate()
                .find_map(|(j, y)| match &y.data {
                    SymbolData::NetLabel { net }
                        if n.symbol_nodes.get(j).and_then(|p| p.first()) == Some(&node(k)) =>
                    {
                        Some(net.clone())
                    }
                    _ => None,
                });
            // Two pins on one net without a name: the first one named it.
            let named = (0..k)
                .find(|&j| node(j) == node(k))
                .map(|j| names[j].clone());
            match (label, named) {
                (Some(net), _) => SymbolData::NetLabel { net },
                (None, Some(name)) => name,
                (None, None) => SymbolData::NetLabel {
                    net: free_net(&s, &n.circuit, base),
                },
            }
        };
        names.push(name);
    }
    let (group, wires) = supply_side(schematic, lisn);
    let alone = group.len() == 1;
    for k in 0..5 {
        // The supply pins stay wired if their parts move along.
        if alone || k == 2 || k == 3 {
            let label = plain(String::new(), names[k].clone(), old[k], Rotation::R0);
            s.symbols.push(label);
        }
    }

    // The free area is left of everything that stays.
    let stays = (0..s.symbols.len())
        .filter(|k| !group.contains(k))
        .flat_map(|k| s.symbols[k].pins())
        .chain(
            (0..s.wires.len())
                .filter(|w| !wires.contains(w))
                .flat_map(|w| s.wires[w].points.clone()),
        )
        .map(|p| p.x)
        .min()
        .unwrap_or(0);
    let width = links
        .iter()
        .map(|l| match l {
            Link::AcrossInSeries(_) => 2 * STEP,
            _ => STEP,
        })
        .sum::<i32>()
        + STEP;
    if alone {
        s.symbols[lisn].rotation = Rotation::R0;
        s.symbols[lisn].mirror = false;
    }
    let at = s.symbols[lisn].position;
    let right = s.symbols[lisn].pins()[2].x;
    let dx = (stays - 4 - width - right).min(0);
    for &k in &group {
        s.symbols[k].position.x += dx;
    }
    for &w in &wires {
        for p in &mut s.wires[w].points {
            p.x += dx;
        }
    }
    if !alone {
        // Dots on the moved wires.
        let moved = without_labels(schematic).nets();
        for (j, p) in s.junctions.iter_mut().enumerate() {
            if wires
                .iter()
                .any(|&w| moved.junctions[j] == Some(moved.wires[w]))
            {
                p.x += dx;
            }
        }
    }
    remove_stubs(&mut s, &old);

    let (y1, y2) = (at.y - 2, at.y + 2);
    let mut pen = Pen {
        s,
        parts: Vec::new(),
        reference: names[4].clone(),
        end: [right + dx; 2],
        y: [y1, y2],
    };
    if alone {
        let pins = pen.s.symbols.iter().find(|y| y.kind() == SymbolKind::Lisn);
        let pins = pins.map(Symbol::pins).unwrap_or_default();
        for (k, (name, p)) in names.iter().zip(pins).enumerate() {
            let end = match k {
                0 | 1 => GridPoint::new(p.x - 2, p.y),
                4 => p,
                _ => continue,
            };
            if end != p {
                pen.wire(&[p, end]);
            }
            pen.label(name.clone(), end);
        }
    }
    let mut x = right + dx;
    for l in links {
        x += STEP;
        pen.link(l, x);
    }
    for k in 0..2 {
        let end = pen.end[k].max(x + 4);
        pen.to(k, end);
        pen.label(names[2 + k].clone(), GridPoint::new(end, pen.y[k]));
    }
    pen.s.to_circuit().map_err(CircuitRunError::Schematic)?;
    let name = |d: &SymbolData| match d {
        SymbolData::NetLabel { net } => net.clone(),
        _ => "0".into(),
    };
    Ok(Drawn {
        schematic: pen.s,
        parts: pen.parts,
        converter: [name(&names[2]), name(&names[3])],
    })
}

/// Draws along the two lines.
struct Pen {
    s: Schematic,
    parts: Vec<String>,
    reference: SymbolData,
    /// Where each line ends so far (x).
    end: [i32; 2],
    /// Height of each line (y).
    y: [i32; 2],
}

impl Pen {
    /// A net label or ground symbol.
    fn label(&mut self, name: SymbolData, at: GridPoint) {
        let label = plain(String::new(), name, at, Rotation::R0);
        self.s.symbols.push(label);
    }

    fn wire(&mut self, points: &[GridPoint]) {
        self.s.wires.push(Wire {
            points: points.to_vec(),
        });
    }

    /// Draws line `k` on to `x`.
    fn to(&mut self, k: usize, x: i32) {
        if self.end[k] != x {
            let y = self.y[k];
            self.wire(&[GridPoint::new(self.end[k], y), GridPoint::new(x, y)]);
        }
        self.end[k] = x;
    }

    fn part(&mut self, p: NewPart, x: i32, y: i32, rotation: Rotation) {
        let name = (1..)
            .map(|i| format!("{}{i}", p.prefix))
            .find(|n| self.s.symbols.iter().all(|y| y.name != *n))
            .unwrap_or_default();
        self.parts.push(name.clone());
        let mut s = plain(name, p.data, GridPoint::new(x, y), rotation);
        s.parasitics = p.parasitics;
        self.s.symbols.push(s);
    }

    /// Draws `l` at `x`.
    fn link(&mut self, l: Link, x: i32) {
        let [y1, y2] = self.y;
        match l {
            Link::Across(p) => {
                self.to(0, x);
                self.to(1, x);
                self.part(p, x, y1 + 2, Rotation::R0);
            }
            Link::Choke(p) => {
                self.to(0, x - 2);
                self.to(1, x - 2);
                self.part(p, x, y1 + 2, Rotation::R0);
                self.end = [x + 2; 2];
            }
            Link::InLines(p) => {
                for (k, p) in p.into_iter().enumerate() {
                    self.to(k, x - 2);
                    // Its first pin is on the side of the network.
                    self.part(p, x, self.y[k], Rotation::R270);
                    self.end[k] = x + 2;
                }
            }
            Link::ToReference(p) => {
                for (k, p) in p.into_iter().enumerate() {
                    self.to(k, x);
                    let up = if k == 0 { -1 } else { 1 };
                    let y = self.y[k];
                    // The first pin is at the line.
                    let turn = if k == 0 { Rotation::R180 } else { Rotation::R0 };
                    self.part(p, x, y + 2 * up, turn);
                    self.label(self.reference.clone(), GridPoint::new(x, y + 4 * up));
                }
            }
            Link::AcrossInSeries([a, b]) => {
                // Up from line 1, over it and down to line 2 behind its end.
                self.to(0, x);
                self.part(a, x, y1 - 2, Rotation::R180);
                let far = x + STEP;
                self.to(1, far);
                self.wire(&[GridPoint::new(x, y1 - 4), GridPoint::new(far, y1 - 4)]);
                self.part(b, far, y1 - 2, Rotation::R0);
                self.wire(&[GridPoint::new(far, y1), GridPoint::new(far, y2)]);
            }
        }
    }
}
