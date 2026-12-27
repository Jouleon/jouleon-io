//! Drawing of a reviewed sketch as a schematic: the places of the photo snapped to rows and
//! columns, wires found on the grid, net labels where no way is left.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use super::{ReviewPart, SketchReview};
use crate::schematic::{GridPoint, Rotation, Schematic, Symbol, SymbolData, SymbolKind, Wire};

/// Free grid units around the drawing for wires.
const MARGIN: i32 = 8;

/// Largest drawing wires are searched on, grid points. A larger one gets labels.
const MAX_CELLS: i64 = 1_000_000;

/// Search steps for all wires of a drawing together; what is left then gets labels.
const MAX_STEPS: usize = 5_000_000;

/// Draws `review`; the nets of the result are checked against the review.
pub(super) fn draw(review: &SketchReview, title: &str) -> Schematic {
    // A review may come from outside: only pins the symbol has and nets that exist.
    let usable: Vec<ReviewPart> = review
        .parts
        .iter()
        .filter_map(|p| {
            let mut p = p.clone();
            let symbol = symbol(&p)?;
            p.pins.truncate(symbol.pins().len());
            for pin in &mut p.pins {
                pin.net = pin.net.filter(|n| *n < review.nets.len());
            }
            Some(p)
        })
        .collect();
    let parts: Vec<&ReviewPart> = usable.iter().collect();
    let symbols = arrange(&parts);
    let wired = route(review, &parts, symbols.clone());
    // Not expected (the rules of the router exclude it), but a wrong net must never pass.
    let mut s = wired
        .filter(|s| same_nets(s, review, &parts))
        .unwrap_or_else(|| labels_only(review, &parts, symbols));
    s.title = title.to_string();
    s
}

/// The symbol of a part, not placed yet.
fn symbol(p: &ReviewPart) -> Option<Symbol> {
    let data = p.data.clone()?;
    let named = !matches!(data.kind(), SymbolKind::Ground | SymbolKind::NetLabel);
    Some(Symbol {
        name: if named { p.name.clone() } else { String::new() },
        data,
        position: GridPoint::default(),
        rotation: p.rotation,
        mirror: false,
        part: None,
        parasitics: Default::default(),
    })
}

/// Half width and half height of a symbol with its pins, grid units.
fn half(s: &Symbol) -> (i32, i32) {
    let e = |v: fn(&GridPoint) -> i32| {
        let at = |p: &GridPoint| GridPoint::new(p.x - s.position.x, p.y - s.position.y);
        s.pins().iter().map(|p| v(&at(p)).abs()).max().unwrap_or(0)
    };
    (e(|p| p.x).max(1), e(|p| p.y).max(1))
}

/// Groups coordinates that belong to one row or column (closer than `tolerance` to the mean of the
/// group). Returns the group per value and the mean per group, in ascending order.
fn groups(values: &[f32], tolerance: f32) -> (Vec<usize>, Vec<f32>) {
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|a, b| values[*a].total_cmp(&values[*b]));
    let mut of = vec![0; values.len()];
    let mut mean: Vec<(f32, f32)> = Vec::new(); // sum, count
    for i in order {
        match mean.last_mut() {
            Some((sum, n)) if values[i] - *sum / *n <= tolerance => {
                *sum += values[i];
                *n += 1.0;
            }
            _ => mean.push((values[i], 1.0)),
        }
        of[i] = mean.len() - 1;
    }
    (of, mean.into_iter().map(|(s, n)| s / n).collect())
}

/// Places the symbols in rows and columns like in the photo.
fn arrange(parts: &[&ReviewPart]) -> Vec<Symbol> {
    let mut symbols: Vec<Symbol> = parts.iter().filter_map(|p| symbol(p)).collect();
    // Typical length of a drawn part: 4 grid units.
    let mut sizes: Vec<f32> = parts
        .iter()
        .filter(|p| p.pins.len() > 1)
        .map(|p| p.area.width().max(p.area.height()))
        .filter(|s| s.is_finite() && *s > 0.0)
        .collect();
    sizes.sort_by(f32::total_cmp);
    let size = sizes.get(sizes.len() / 2).copied().unwrap_or(40.0).max(1.0);
    let halves: Vec<(i32, i32)> = symbols.iter().map(half).collect();
    let line = |values: Vec<f32>, half: Vec<i32>| {
        let (of, mean) = groups(&values, 0.45 * size);
        let widest = |g: usize| {
            let h = of.iter().zip(&half).filter(|(o, _)| **o == g);
            h.map(|(_, h)| *h).max().unwrap_or(1)
        };
        let mut at = vec![0i32; mean.len()];
        for g in 1..mean.len() {
            let least = widest(g - 1) + widest(g) + 2;
            let drawn = ((mean[g] - mean[g - 1]) / size * 4.0).round() as i32;
            at[g] = at[g - 1] + drawn.clamp(least, least + 8);
        }
        of.into_iter().map(|g| at[g]).collect::<Vec<i32>>()
    };
    let xs = line(
        parts.iter().map(|p| p.area.center().x).collect(),
        halves.iter().map(|h| h.0).collect(),
    );
    let ys = line(
        parts.iter().map(|p| p.area.center().y).collect(),
        halves.iter().map(|h| h.1).collect(),
    );
    for i in 0..symbols.len() {
        let mut p = GridPoint::new(xs[i], ys[i]);
        // Two parts in one place (boxes over each other): the later one moves down.
        while (0..i).any(|j| {
            let q = symbols[j].position;
            (p.x - q.x).abs() < halves[i].0 + halves[j].0 + 1
                && (p.y - q.y).abs() < halves[i].1 + halves[j].1 + 1
        }) {
            p.y += 1;
        }
        symbols[i].position = p;
    }
    symbols
}

/// What lies on a grid point.
#[derive(Clone, Copy, Default)]
struct Cell {
    /// Inside a symbol.
    body: bool,
    /// Net of a pin.
    pin: Option<usize>,
    /// Net of a wire that runs through horizontally or vertically.
    along: [Option<usize>; 2],
    /// Net of a wire that ends or bends here.
    vertex: Option<usize>,
}

struct Board {
    origin: GridPoint,
    w: i32,
    h: i32,
    cells: Vec<Cell>,
    /// Working memory of [`Board::way`] per cell and direction: number of the search it was
    /// written in, cost, state before.
    search: Vec<(u32, u32, u32)>,
    number: u32,
    /// Steps left for all searches.
    steps: usize,
}

const STEPS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];

impl Board {
    /// `None` for a drawing too large to search.
    fn new(symbols: &[Symbol]) -> Option<Board> {
        let pins: Vec<GridPoint> = symbols.iter().flat_map(Symbol::pins).collect();
        let e = |v: fn(&GridPoint) -> i32| {
            let lo = pins.iter().map(v).min().unwrap_or(0) - MARGIN;
            (lo, pins.iter().map(v).max().unwrap_or(0) + MARGIN - lo + 1)
        };
        let ((x, w), (y, h)) = (e(|p| p.x), e(|p| p.y));
        if i64::from(w) * i64::from(h) > MAX_CELLS {
            return None;
        }
        let mut b = Board {
            origin: GridPoint::new(x, y),
            w,
            h,
            cells: vec![Cell::default(); (w * h) as usize],
            search: vec![(0, 0, 0); (w * h) as usize * 4],
            number: 0,
            steps: MAX_STEPS,
        };
        for s in symbols {
            let (hx, hy) = half(s);
            let c = s.position;
            let (x, y) = match s.kind() {
                SymbolKind::Ground => ((-1, 1), (1, 1)),
                SymbolKind::NetLabel | SymbolKind::Probe => continue,
                // The windings reach as far as the pins.
                SymbolKind::Transformer => ((-1, 1), (-hy, hy)),
                _ => {
                    let (x, y) = ((hx - 1).max(1), (hy - 1).max(1));
                    ((-x, x), (-y, y))
                }
            };
            for dy in y.0..=y.1 {
                for dx in x.0..=x.1 {
                    if let Some(i) = b.index(GridPoint::new(c.x + dx, c.y + dy)) {
                        b.cells[i].body = true;
                    }
                }
            }
        }
        Some(b)
    }

    fn index(&self, p: GridPoint) -> Option<usize> {
        let (x, y) = (p.x - self.origin.x, p.y - self.origin.y);
        (x >= 0 && y >= 0 && x < self.w && y < self.h).then(|| (y * self.w + x) as usize)
    }

    fn point(&self, i: usize) -> GridPoint {
        let i = i as i32;
        GridPoint::new(self.origin.x + i % self.w, self.origin.y + i / self.w)
    }

    /// True if a wire of another net runs over the cell.
    fn crossed(&self, i: usize, net: usize) -> bool {
        self.cells[i].along.iter().flatten().any(|n| *n != net)
    }

    /// The cheapest way for `net` from one of the cells `from` to one of `to`, as cells.
    fn way(
        &mut self,
        net: usize,
        from: &BTreeSet<usize>,
        to: &BTreeSet<usize>,
    ) -> Option<Vec<usize>> {
        const START: u32 = u32::MAX;
        self.number += 1;
        let number = self.number;
        let mut heap = BinaryHeap::new();
        for &i in from {
            // A branch puts a vertex here: not where another net crosses.
            if !self.crossed(i, net) {
                for d in 0..4 {
                    self.search[i * 4 + d] = (number, 0, START);
                    heap.push(Reverse((0, i * 4 + d)));
                }
            }
        }
        while let Some(Reverse((c, s))) = heap.pop() {
            if c > self.search[s].1 {
                continue;
            }
            self.steps = self.steps.checked_sub(1)?;
            let (i, d) = (s / 4, s % 4);
            if to.contains(&i) {
                let mut path = vec![i];
                let mut s = s;
                while self.search[s].2 != START {
                    s = self.search[s].2 as usize;
                    if path.last() != Some(&(s / 4)) {
                        path.push(s / 4);
                    }
                }
                path.reverse();
                return Some(path);
            }
            let straight_only = self.crossed(i, net);
            for (e, step) in STEPS.iter().enumerate() {
                if (straight_only && e != d) || e == (d + 2) % 4 && c > 0 {
                    continue;
                }
                let p = self.point(i);
                let Some(j) = self.index(GridPoint::new(p.x + step.0, p.y + step.1)) else {
                    continue;
                };
                let cell = &self.cells[j];
                let foreign = |n: Option<usize>| n.is_some_and(|n| n != net);
                // A wire crosses another one only at a right angle and in its plain run.
                if cell.body
                    || foreign(cell.pin)
                    || foreign(cell.vertex)
                    || foreign(cell.along[e % 2])
                {
                    continue;
                }
                let mut k = c + 2;
                if e != d {
                    k += 5;
                }
                if foreign(cell.along[(e + 1) % 2]) {
                    k += 8;
                }
                let t = j * 4 + e;
                if self.search[t].0 != number || k < self.search[t].1 {
                    self.search[t] = (number, k, s as u32);
                    heap.push(Reverse((k, t)));
                }
            }
        }
        None
    }

    /// Enters a wire; returns its corners.
    fn lay(&mut self, net: usize, path: &[usize]) -> Vec<GridPoint> {
        let mut corners: Vec<GridPoint> = Vec::new();
        for (k, &i) in path.iter().enumerate() {
            let dir = |a: usize, b: usize| usize::from(self.point(a).x == self.point(b).x);
            let before = (k > 0).then(|| dir(path[k - 1], i));
            let after = path.get(k + 1).map(|n| dir(i, *n));
            for d in [before, after].into_iter().flatten() {
                self.cells[i].along[d] = Some(net);
            }
            if before != after {
                self.cells[i].vertex = Some(net);
                corners.push(self.point(i));
            }
        }
        corners
    }
}

/// The pins of every net as (symbol, pin).
fn members(review: &SketchReview, parts: &[&ReviewPart]) -> Vec<Vec<(usize, usize)>> {
    let mut nets = vec![Vec::new(); review.nets.len()];
    for (i, p) in parts.iter().enumerate() {
        for (j, pin) in p.pins.iter().enumerate() {
            if let Some(n) = pin.net {
                nets[n].push((i, j));
            }
        }
    }
    nets
}

/// A symbol that puts the point `at` on the net `name`.
fn tag(name: &str, at: GridPoint) -> Symbol {
    Symbol {
        name: String::new(),
        data: if name == "0" {
            SymbolData::Ground
        } else {
            SymbolData::NetLabel { net: name.into() }
        },
        position: at,
        rotation: Rotation::R0,
        mirror: false,
        part: None,
        parasitics: Default::default(),
    }
}

/// Connects the symbols with wires. `None` if the drawing is too large.
fn route(
    review: &SketchReview,
    parts: &[&ReviewPart],
    mut symbols: Vec<Symbol>,
) -> Option<Schematic> {
    let mut board = Board::new(&symbols)?;
    let nets = members(review, parts);
    let pins: Vec<Vec<GridPoint>> = symbols.iter().map(Symbol::pins).collect();
    let cell = |board: &Board, (i, j): (usize, usize)| board.index(pins[i][j]);
    for (n, m) in nets.iter().enumerate() {
        for pin in m {
            if let Some(i) = cell(&board, *pin) {
                board.cells[i].pin = Some(n);
                board.cells[i].body = false;
            }
        }
    }
    // Open pins belong to a net of their own: no wire may pass over them.
    for (i, p) in parts.iter().enumerate() {
        for (j, pin) in p.pins.iter().enumerate() {
            if let (None, Some(k)) = (pin.net, cell(&board, (i, j))) {
                board.cells[k].pin = Some(usize::MAX);
            }
        }
    }
    // Short nets first: they have the least choice.
    let mut order: Vec<usize> = (0..nets.len()).collect();
    order.sort_by_key(|n| {
        let e = |v: fn(&GridPoint) -> i32| {
            let c = || nets[*n].iter().map(|(i, j)| v(&pins[*i][*j]));
            c().max().unwrap_or(0) - c().min().unwrap_or(0)
        };
        (e(|p| p.x) + e(|p| p.y), *n)
    });
    let mut wires = Vec::new();
    let mut arms: BTreeMap<GridPoint, BTreeSet<GridPoint>> = BTreeMap::new();
    let mut tags = Vec::new();
    for n in order {
        let (named, plain): (Vec<_>, Vec<_>) = nets[n].iter().partition(|(i, _)| {
            matches!(&symbols[*i].data, SymbolData::Ground if review.nets[n].name == "0")
                || matches!(&symbols[*i].data, SymbolData::NetLabel { net } if *net == review.nets[n].name)
        });
        let cells = |v: &[(usize, usize)]| -> BTreeSet<usize> {
            v.iter().filter_map(|p| cell(&board, *p)).collect()
        };
        // Symbols of the same name are connected already.
        let (mut tree, mut open) = (cells(&named), cells(&plain));
        let tagged = !tree.is_empty();
        if !tagged {
            let Some(first) = open.pop_first() else {
                continue;
            };
            tree.insert(first);
        }
        let start = tree.first().copied();
        let mut cut_off = false;
        while !open.is_empty() {
            let Some(path) = board.way(n, &tree, &open) else {
                cut_off = true;
                break;
            };
            let corners = board.lay(n, &path);
            for w in path.windows(2) {
                let (a, b) = (board.point(w[0]), board.point(w[1]));
                arms.entry(a).or_default().insert(b);
                arms.entry(b).or_default().insert(a);
            }
            for i in path {
                open.remove(&i);
                tree.insert(i);
            }
            if corners.len() > 1 {
                wires.push(Wire { points: corners });
            }
        }
        // Ground chosen by the user: the symbol goes to the lowest pin.
        if review.nets[n].name == "0" && !tagged {
            let lowest = nets[n].iter().map(|(i, j)| pins[*i][*j]);
            tags.extend(
                lowest
                    .max_by_key(|p| (p.y, Reverse(p.x)))
                    .map(|p| tag("0", p)),
            );
        }
        if cut_off {
            let name = &review.nets[n].name;
            let here = start.filter(|_| !tagged);
            tags.extend(open.iter().chain(&here).map(|i| tag(name, board.point(*i))));
        }
    }
    let all_pins: BTreeSet<GridPoint> = pins.iter().flatten().copied().collect();
    let crossing = |p: &GridPoint| {
        board.index(*p).is_some_and(|i| {
            let [a, b] = board.cells[i].along;
            a.is_some() && b.is_some() && a != b
        })
    };
    let junctions = arms
        .iter()
        .filter(|(p, a)| a.len() + usize::from(all_pins.contains(p)) >= 3 && !crossing(p))
        .map(|(p, _)| *p)
        .collect();
    symbols.extend(tags);
    Some(Schematic {
        title: String::new(),
        symbols,
        wires,
        junctions,
    })
}

/// Every pin with a label of its net, no wires.
fn labels_only(
    review: &SketchReview,
    parts: &[&ReviewPart],
    mut symbols: Vec<Symbol>,
) -> Schematic {
    let mut tags = Vec::new();
    for (n, m) in members(review, parts).into_iter().enumerate() {
        for (i, j) in m {
            if symbols[i].kind() != SymbolKind::Ground {
                tags.push(tag(&review.nets[n].name, symbols[i].pins()[j]));
            }
        }
    }
    symbols.extend(tags);
    Schematic {
        symbols,
        ..Schematic::default()
    }
}

/// True if two pins are on one net of `s` exactly when they are in the review, and ground is the
/// net `0` of the review.
fn same_nets(s: &Schematic, review: &SketchReview, parts: &[&ReviewPart]) -> bool {
    let nets = s.nets();
    let mut there: BTreeMap<usize, Option<usize>> = BTreeMap::new();
    let mut back: BTreeMap<usize, usize> = BTreeMap::new();
    for (p, drawn) in parts.iter().zip(&nets.pins) {
        for (pin, d) in p.pins.iter().zip(drawn) {
            match pin.net {
                // An open pin is alone on its net.
                None => {
                    if there.insert(*d, None).is_some() {
                        return false;
                    }
                }
                Some(n) => {
                    if *there.entry(*d).or_insert(Some(n)) != Some(n)
                        || *back.entry(n).or_insert(*d) != *d
                    {
                        return false;
                    }
                }
            }
        }
    }
    let grounds = s.symbols.iter().zip(&nets.pins);
    let grounds: BTreeSet<usize> = grounds
        .filter(|(y, _)| y.kind() == SymbolKind::Ground)
        .filter_map(|(_, pins)| pins.first().copied())
        .collect();
    let wanted: BTreeSet<usize> = back
        .iter()
        .filter(|(n, _)| review.nets[**n].name == "0")
        .map(|(_, d)| *d)
        .collect();
    grounds == wanted
}

#[cfg(test)]
mod tests {
    use super::super::{review, DraftPart, PinRef, Rect, SketchDraft};
    use super::*;
    use crate::schematic::pin_offsets;

    /// xorshift64.
    struct Noise(u64);

    impl Noise {
        fn up_to(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    fn part(name: String, kind: SymbolKind, x: f32, y: f32) -> DraftPart {
        serde_json::from_value(serde_json::json!({
            "name": name, "kind": kind,
            "box": Rect::new(x - 20.0, y - 40.0, x + 20.0, y + 40.0),
        }))
        .unwrap()
    }

    /// Any parts at any place with any nets: the wires never join or split a net, and the check
    /// before the way out with labels only is never needed.
    #[test]
    fn random_circuits_keep_their_nets() {
        let kinds = [
            SymbolKind::Resistor,
            SymbolKind::Diode,
            SymbolKind::VoltageSource,
            SymbolKind::Transformer,
            SymbolKind::OpAmp,
            SymbolKind::Ground,
            SymbolKind::NetLabel,
        ];
        let mut r = Noise(0x9e37_79b9_7f4a_7c15);
        for _ in 0..60 {
            let n = 2 + r.up_to(16);
            let (w, h) = (100 + r.up_to(1500), 100 + r.up_to(900));
            let mut d = SketchDraft {
                width: w as u32,
                height: h as u32,
                ..SketchDraft::default()
            };
            let mut pins = Vec::new();
            for i in 0..n {
                let kind = kinds[r.up_to(kinds.len())];
                let p = part(format!("P{i}"), kind, r.up_to(w) as f32, r.up_to(h) as f32);
                pins.extend(pin_offsets(kind).iter().map(|d| PinRef {
                    part: p.name.clone(),
                    pin: d.name.into(),
                }));
                d.parts.push(p);
            }
            // Sometimes a ground chosen by the user, and labels that sort before `0`.
            if r.up_to(2) == 0 {
                d.ground = pins.get(r.up_to(pins.len())).cloned();
            }
            for p in &mut d.parts {
                p.text = ["+5V", "-", "GND", "out"]
                    .get(r.up_to(6))
                    .map(|t| t.to_string());
            }
            let nets = 1 + r.up_to(8);
            d.read_nets = vec![Vec::new(); nets];
            for p in pins {
                // Some pins stay open.
                if let Some(net) = d.read_nets.get_mut(r.up_to(nets + 1)) {
                    net.push(p);
                }
            }
            let v = review(&d, None);
            let parts: Vec<&ReviewPart> = v.parts.iter().collect();
            let s = route(&v, &parts, arrange(&parts)).unwrap();
            assert!(
                same_nets(&s, &v, &parts),
                "{}",
                serde_json::to_string(&d).unwrap()
            );
            let l = labels_only(&v, &parts, arrange(&parts));
            assert!(same_nets(&l, &v, &parts));
        }
    }
}
