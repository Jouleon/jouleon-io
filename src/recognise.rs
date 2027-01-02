//! Recognition of the standard converters in a schematic (jouleon/jouleon#410).
//!
//! [`recognise_templates`] compares the netlist of any [`Schematic`] (imported from a photo, drawn
//! in the editor, from SPICE) with the ten converter templates of the [`crate::registry`];
//! [`template_project`] makes the template project with the values the schematic holds. Rules only,
//! no learning and no physics: switches, diodes, inductors and windings must form the circuit of
//! the converter, sources and load must lie at its ports.
//!
//! What does not change the converter is set aside and listed in [`TemplateMatch::left_out`]:
//! snubbers, clamps, input filters, sense resistors, blocking capacitors in a bridge, capacitors
//! across a device or between the rails. A resistor, capacitor or current source at any other
//! place is a difference ([`TemplateHintCode::ExtraParts`]).
//!
//! Buck, boost and buck-boost are the same cell with other ports. The source decides; without one
//! the ground symbol, the load and the named wires must show the ports. If that leaves two
//! converters (two switches with a source or no load on either side), both are returned. If
//! nothing fits exactly, a circuit that differs in one or two places is returned with
//! [`TemplateMatch::differences`].

use std::collections::{BTreeMap, BTreeSet};

use jouleon_core::circuit::Waveform;
use serde::{Deserialize, Serialize};

use crate::schematic::{Schematic, SymbolData};
use crate::{
    set_template_value, template_default_project, IoError, PartKind, Project, TemplateTopology,
};

/// Most elements a schematic may have to be compared (a template has fewer than 30).
const MAX_ELEMENTS: usize = 80;

/// Library part whose diode stands for a drawn diode.
const DIODE_PART: &str = "example-igbt-1200v";

/// How a drawn circuit differs from a converter, or what its template does otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TemplateHintCode {
    /// Switch and diode have changed places.
    Swapped,
    /// A diode stands in the place of a switch.
    DiodeForSwitch,
    /// A diode or transistor points the other way.
    Reversed,
    /// A source has its plus at the other end.
    SourceReversed,
    /// A winding has its dot at the other end.
    Dots,
    /// Resistors, capacitors or current sources at a place where they change the converter.
    ExtraParts,
    /// The template calculates a MOSFET in the place of this diode (synchronous rectifier).
    CalculatedAsMosfet,
    /// The template calculates an IGBT with diode in the place of this switch.
    CalculatedAsIgbt,
}

/// A difference or note with the symbols concerned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TemplateHint {
    /// What it is.
    pub code: TemplateHintCode,
    /// Names of the symbols.
    pub parts: Vec<String>,
}

/// A converter found in a schematic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TemplateMatch {
    /// The converter.
    pub topology: TemplateTopology,
    /// Differences from the converter; empty for an exact match.
    pub differences: Vec<TemplateHint>,
    /// What the template calculates otherwise than drawn.
    pub notes: Vec<TemplateHint>,
    /// Place in the converter → symbol name (`switch`, `rectifier`, `inductor`, `a_upper`, …).
    pub parts: Vec<(String, String)>,
    /// Symbols that are not part of the converter.
    pub left_out: Vec<String>,
    /// Operating-point values taken from the schematic, by registry key (SI).
    pub values: Vec<(String, f64)>,
    /// Required registry keys without a value in the schematic: the project gets the default.
    pub missing: Vec<String>,
    /// The rectifier is drawn with diodes, not with switches.
    pub diode_rectifier: bool,
    /// Output capacitance of the schematic in F, for the simulation modes 2 and 3.
    pub c_out: Option<f64>,
}

/// A parameter of a symbol that may be a mere starting value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SymbolParameter {
    /// Resistance, capacitance, inductance, DC value of a source.
    Value,
    /// Switching frequency of a switch.
    Gate,
    /// Turns of a transformer.
    Turns,
    /// Winding directions of a transformer.
    Dots,
    /// Magnetizing inductance of a transformer.
    MagnetizingInductance,
    /// Leakage inductances of a transformer.
    LeakageInductance,
}

/// Which parameters of a schematic are only starting values and say nothing about the converter:
/// called with the symbol name and the parameter.
pub type Assumed<'a> = dyn Fn(&str, SymbolParameter) -> bool + 'a;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// MOSFET, IGBT (a = drain) or plain switch.
    Switch,
    /// a = cathode, b = anode: conducts like the diode of a switch.
    Diode,
    L,
    C,
    R,
    /// a = plus.
    V,
    I,
    /// a = dotted end.
    Winding,
    /// Controlled source, amplifier: no converter template has one.
    Other,
}

#[derive(Debug, Clone)]
struct El {
    class: Class,
    a: usize,
    b: usize,
    /// Index in the schematic.
    symbol: usize,
    /// Winding number, 0-based.
    winding: usize,
    /// The two ends are not the same (false for a plain switch).
    directed: bool,
}

impl El {
    fn on(&self, a: usize, b: usize) -> bool {
        (self.a, self.b) == (a, b) || (self.a, self.b) == (b, a)
    }

    fn touches(&self, n: usize) -> bool {
        self.a == n || self.b == n
    }

    fn other(&self, n: usize) -> usize {
        if self.a == n {
            self.b
        } else {
            self.a
        }
    }

    /// Belongs to the skeleton of a converter; R, C and sources are judged separately.
    fn core(&self) -> bool {
        matches!(
            self.class,
            Class::Switch | Class::Diode | Class::L | Class::Winding | Class::Other
        )
    }
}

/// The class of element a place of a pattern takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// Controlled switch, drain first.
    S,
    /// Diode or synchronous rectifier, cathode first.
    Q,
    L,
    /// Winding, dotted end first; all windings of a pattern belong to one transformer.
    W,
}

struct Pattern {
    topology: TemplateTopology,
    slots: &'static [(Slot, u8, u8, &'static str)],
    /// Input port, plus first.
    input: (u8, u8),
    /// Output port, plus first; `None` for an inverter (the load is on the legs).
    output: Option<(u8, u8)>,
    /// First net of the secondary side. The return nets of both sides may be one net.
    secondary: u8,
}

const NONE: u8 = u8::MAX;

macro_rules! pattern {
    ($t:ident, $input:expr, $output:expr, $secondary:expr, [$(($s:ident, $a:expr, $b:expr, $r:literal)),* $(,)?]) => {
        Pattern {
            topology: TemplateTopology::$t,
            slots: &[$((Slot::$s, $a, $b, $r)),*],
            input: $input,
            output: $output,
            secondary: $secondary,
        }
    };
}

// Nets: 0 = return, 1 = input plus, then as needed. Neighbouring places share a net, so that a
// wrong start is given up early.
#[rustfmt::skip]
static PATTERNS: &[Pattern] = &[
    // 2 = switch node, 3 = output.
    pattern!(Buck, (1, 0), Some((3, 0)), NONE, [
        (S, 1, 2, "switch"), (Q, 2, 0, "rectifier"), (L, 2, 3, "inductor")]),
    // Switch in the return: the output hangs on the input plus.
    pattern!(Buck, (1, 0), Some((1, 3)), NONE, [
        (S, 2, 0, "switch"), (Q, 1, 2, "rectifier"), (L, 2, 3, "inductor")]),
    pattern!(HalfBridge, (1, 0), Some((3, 0)), NONE, [
        (S, 1, 2, "high_side"), (S, 2, 0, "low_side"), (L, 2, 3, "inductor")]),
    pattern!(Boost, (1, 0), Some((3, 0)), NONE, [
        (L, 1, 2, "inductor"), (S, 2, 0, "switch"), (Q, 3, 2, "rectifier")]),
    pattern!(Flyback, (1, 0), Some((3, 4)), 3, [
        (W, 1, 2, "primary"), (S, 2, 0, "switch"), (W, 4, 5, "secondary"), (Q, 3, 5, "rectifier")]),
    // Rectifier in the return of the secondary.
    pattern!(Flyback, (1, 0), Some((3, 4)), 3, [
        (W, 1, 2, "primary"), (S, 2, 0, "switch"), (W, 5, 3, "secondary"), (Q, 5, 4, "rectifier")]),
    // Switch above the primary winding.
    pattern!(Flyback, (1, 0), Some((3, 4)), 3, [
        (S, 1, 2, "switch"), (W, 2, 0, "primary"), (W, 4, 5, "secondary"), (Q, 3, 5, "rectifier")]),
    // 2, 3 = legs, 4 = output, 5 = its return, 6, 7 = secondary legs, 8 = before the inductor.
    pattern!(FullBridge, (1, 0), Some((4, 5)), 4, [
        (S, 1, 2, "a_upper"), (S, 2, 0, "a_lower"), (S, 1, 3, "b_upper"), (S, 3, 0, "b_lower"),
        (W, 2, 3, "primary"), (W, 6, 7, "secondary"),
        (Q, 8, 6, "rectifier_a_upper"), (Q, 6, 5, "rectifier_a_lower"),
        (Q, 8, 7, "rectifier_b_upper"), (Q, 7, 5, "rectifier_b_lower"), (L, 8, 4, "inductor")]),
    // Also CLLC and CLL: the capacitors in series with the windings tell them apart.
    pattern!(Dab, (1, 0), Some((4, 5)), 4, [
        (S, 1, 2, "a_upper"), (S, 2, 0, "a_lower"), (S, 1, 3, "b_upper"), (S, 3, 0, "b_lower"),
        (W, 2, 3, "primary"), (W, 6, 7, "secondary"),
        (S, 4, 6, "c_upper"), (S, 6, 5, "c_lower"), (S, 4, 7, "d_upper"), (S, 7, 5, "d_lower")]),
    // 1 = centre tap, 2, 3 = drains, 4 = output, 5 = secondary centre tap, 6, 7 = its ends,
    // 8 = before the inductor.
    pattern!(PushPull, (1, 0), Some((4, 5)), 4, [
        (W, 2, 1, "primary_a"), (W, 1, 3, "primary_b"), (S, 2, 0, "switch_a"), (S, 3, 0, "switch_b"),
        (W, 6, 5, "secondary_a"), (W, 5, 7, "secondary_b"),
        (Q, 8, 6, "rectifier_a"), (Q, 8, 7, "rectifier_b"), (L, 8, 4, "inductor")]),
    // 2, 3, 4 = phases, 5 = star point of the load.
    pattern!(B6, (1, 0), None, NONE, [
        (S, 1, 2, "a_upper"), (S, 2, 0, "a_lower"), (S, 1, 3, "b_upper"), (S, 3, 0, "b_lower"),
        (S, 1, 4, "c_upper"), (S, 4, 0, "c_lower"),
        (L, 2, 5, "load_a"), (L, 3, 5, "load_b"), (L, 4, 5, "load_c")]),
    pattern!(B6, (1, 0), None, NONE, [
        (S, 1, 2, "a_upper"), (S, 2, 0, "a_lower"), (S, 1, 3, "b_upper"), (S, 3, 0, "b_lower"),
        (S, 1, 4, "c_upper"), (S, 4, 0, "c_lower")]),
];

/// Star point of the load in the pattern of the inverter.
const STAR: u8 = 5;

/// Number of net variables of a pattern.
const NETS: usize = 9;

/// What an element that bridges a net of two leads belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Branch {
    /// In series with a winding: symbol and winding number.
    Winding(usize, usize),
    /// In series with a source or a named terminal.
    Source,
}

/// The circuit as elements between nets.
#[derive(Clone)]
struct Net {
    els: Vec<El>,
    /// Nets with a label or ground symbol.
    named: BTreeSet<usize>,
    /// Nets with a ground symbol.
    ground: BTreeSet<usize>,
    /// Elements set aside.
    out: Vec<El>,
    /// Symbols of the lower halves of split supplies, with their upper half.
    halves: Vec<(usize, usize)>,
    /// Symbols bridged by [`Cut::Series`].
    bridged: Vec<usize>,
    /// Symbol → what it is in series with, before any cut.
    branches: BTreeMap<usize, Branch>,
}

impl Net {
    fn read(s: &Schematic) -> Net {
        let nets = s.nets();
        let mut n = Net {
            els: Vec::new(),
            named: BTreeSet::new(),
            ground: BTreeSet::new(),
            out: Vec::new(),
            halves: Vec::new(),
            bridged: Vec::new(),
            branches: BTreeMap::new(),
        };
        for (i, (y, pins)) in s.symbols.iter().zip(&nets.pins).enumerate() {
            let el = |class, a, b, directed| El {
                class,
                a,
                b,
                symbol: i,
                winding: 0,
                directed,
            };
            let p = |k: usize| pins.get(k).copied().unwrap_or(usize::MAX);
            match &y.data {
                SymbolData::Resistor { .. } => n.els.push(el(Class::R, p(0), p(1), false)),
                SymbolData::Capacitor { .. } => n.els.push(el(Class::C, p(0), p(1), false)),
                SymbolData::Inductor { .. } => n.els.push(el(Class::L, p(0), p(1), false)),
                SymbolData::VoltageSource { .. } => n.els.push(el(Class::V, p(0), p(1), true)),
                SymbolData::CurrentSource { .. } => n.els.push(el(Class::I, p(0), p(1), true)),
                SymbolData::Switch { .. } => n.els.push(el(Class::Switch, p(0), p(1), false)),
                SymbolData::Diode { .. } => n.els.push(el(Class::Diode, p(1), p(0), true)),
                SymbolData::Mosfet { .. } | SymbolData::Igbt { .. } => {
                    n.els.push(el(Class::Switch, p(0), p(1), true));
                }
                SymbolData::Transformer { windings, .. } => {
                    for w in 0..windings.len() {
                        n.els.push(El {
                            winding: w,
                            ..el(Class::Winding, p(2 * w), p(2 * w + 1), true)
                        });
                    }
                }
                SymbolData::Vcvs { .. } | SymbolData::Vccs { .. } | SymbolData::OpAmp { .. } => {
                    n.els.push(el(Class::Other, p(0), p(1), true));
                }
                // No template has one.
                SymbolData::Thyristor { .. } => {
                    n.els.push(el(Class::Other, p(0), p(1), true));
                }
                // Between supply and converter; no template has one.
                SymbolData::Lisn(_) => {
                    n.els.push(el(Class::Other, p(0), p(2), true));
                    n.els.push(el(Class::Other, p(1), p(3), true));
                }
                SymbolData::CmChoke(_) => {
                    n.els.push(el(Class::Other, p(0), p(1), true));
                    n.els.push(el(Class::Other, p(2), p(3), true));
                }
                SymbolData::Ground => {
                    n.named.insert(p(0));
                    n.ground.insert(p(0));
                }
                SymbolData::NetLabel { .. } => {
                    n.named.insert(p(0));
                }
                SymbolData::Probe => {}
                // The thermal network is no part of the converter.
                SymbolData::ThermalResistor { .. }
                | SymbolData::ThermalCapacitor { .. }
                | SymbolData::HeatSource { .. }
                | SymbolData::FixedTemperature { .. }
                | SymbolData::ThermalAmbient
                | SymbolData::DeviceHeat { .. } => {}
            }
        }
        n
    }

    fn at(&self, net: usize) -> impl Iterator<Item = (usize, &El)> {
        self.els
            .iter()
            .enumerate()
            .filter(move |(_, e)| e.touches(net))
    }

    fn degree(&self, net: usize) -> usize {
        self.at(net).count()
    }

    fn set_aside(&mut self, i: usize) {
        let e = self.els.remove(i);
        self.out.push(e);
    }

    /// Replaces net `from` by `to` everywhere, also in the elements set aside.
    fn merge(&mut self, from: usize, to: usize) {
        for e in self.els.iter_mut().chain(&mut self.out) {
            for x in [&mut e.a, &mut e.b] {
                if *x == from {
                    *x = to;
                }
            }
        }
        for marks in [&mut self.named, &mut self.ground] {
            if marks.remove(&from) {
                marks.insert(to);
            }
        }
    }

    /// Reductions that never change which converter it is.
    fn simplify(&mut self) {
        loop {
            let els = &self.els;
            // Shorted element.
            if let Some(i) = els.iter().position(|e| e.a == e.b) {
                self.set_aside(i);
                continue;
            }
            // The diode of a switch, also drawn beside it. It gives a plain switch its direction.
            let pair = els.iter().enumerate().find_map(|(i, d)| {
                let fits = |s: &El| {
                    s.class == Class::Switch
                        && if s.directed {
                            (s.a, s.b) == (d.a, d.b)
                        } else {
                            s.on(d.a, d.b)
                        }
                };
                (d.class == Class::Diode)
                    .then(|| els.iter().position(fits).map(|s| (i, s)))
                    .flatten()
            });
            if let Some((d, s)) = pair {
                let (a, b) = (self.els[d].a, self.els[d].b);
                let e = &mut self.els[s];
                (e.a, e.b, e.directed) = (a, b, true);
                self.set_aside(d);
                continue;
            }
            // Equal elements in parallel.
            let twin = els.iter().enumerate().find_map(|(i, e)| {
                let same = |o: &El| {
                    o.class == e.class
                        && match e.class {
                            Class::Switch | Class::Diode if e.directed && o.directed => {
                                (o.a, o.b) == (e.a, e.b)
                            }
                            Class::Switch | Class::R | Class::C => o.on(e.a, e.b),
                            _ => false,
                        }
                };
                els[..i].iter().any(same).then_some(i)
            });
            if let Some(i) = twin {
                self.set_aside(i);
                continue;
            }
            // R and C in series with nothing between them: a snubber.
            let snubber = els.iter().enumerate().find_map(|(i, r)| {
                if r.class != Class::R {
                    return None;
                }
                [r.a, r.b].into_iter().find_map(|n| {
                    let mut others = self.at(n).filter(|(k, _)| *k != i);
                    match (others.next(), others.next()) {
                        (Some((c, e)), None) if e.class == Class::C => Some((i, c, n)),
                        _ => None,
                    }
                })
            });
            if let Some((r, c, n)) = snubber {
                debug_assert!(self.degree(n) == 2);
                self.set_aside(r.max(c));
                self.set_aside(r.min(c));
                continue;
            }
            // R in series with an inductor, on the way to a net that is not a rail: the winding
            // resistance or a current sensor. To a rail it is the load.
            let sensor = els.iter().find(|r| {
                r.class == Class::R
                    && [r.a, r.b].into_iter().any(|n| {
                        let far = r.other(n);
                        self.degree(n) == 2
                            && self.at(n).any(|(_, e)| e.class == Class::L)
                            && !self.ground.contains(&far)
                            && !self.at(far).any(|(_, e)| e.class == Class::V)
                    })
            });
            if let Some(symbol) = sensor.map(|r| r.symbol) {
                self.cut(Cut::Series(symbol));
                continue;
            }
            // Sources in series (a split supply): one source.
            let split = els.iter().enumerate().find_map(|(i, u)| {
                if u.class != Class::V {
                    return None;
                }
                let mut others = self.at(u.b).filter(|(k, _)| *k != i);
                match (others.next(), others.next()) {
                    (Some((k, l)), None) if l.class == Class::V && l.a == u.b => Some((i, k)),
                    _ => None,
                }
            });
            if let Some((u, l)) = split {
                let lower = self.els[l].b;
                self.halves.push((self.els[u].symbol, self.els[l].symbol));
                self.els[u].b = lower;
                self.set_aside(l);
                continue;
            }
            break;
        }
    }

    /// An inductor drawn beside a winding.
    fn beside_winding(&self, e: &El) -> bool {
        let beside = |w: &El| w.class == Class::Winding && w.on(e.a, e.b);
        e.class == Class::L && self.els.iter().any(beside)
    }

    /// Follows the leads of element `i` through R, L and C to a winding or a source.
    fn branch(&self, i: usize) -> Option<Branch> {
        let mut found = None;
        for start in [self.els[i].a, self.els[i].b] {
            let (mut k, mut n) = (i, start);
            for _ in 0..self.els.len() {
                let others: Vec<(usize, &El)> = self
                    .at(n)
                    .filter(|(q, e)| *q != k && !self.beside_winding(e))
                    .collect();
                match others[..] {
                    [(_, e)] if e.class == Class::Winding => {
                        return Some(Branch::Winding(e.symbol, e.winding));
                    }
                    [(_, e)] if e.class == Class::V => found = Some(Branch::Source),
                    [] if self.named.contains(&n) => found = Some(Branch::Source),
                    [(q, e)] if matches!(e.class, Class::R | Class::L | Class::C) => {
                        (k, n) = (q, e.other(n));
                        continue;
                    }
                    _ => {}
                }
                break;
            }
        }
        found
    }

    /// Reductions that may or may not be right; each is tried.
    fn options(&self) -> Vec<Cut> {
        let mut out = Vec::new();
        for (i, e) in self.els.iter().enumerate() {
            let end = |n: &usize| match self.degree(*n) {
                1 => e.class == Class::L && self.named.contains(n),
                d => d == 2,
            };
            if matches!(e.class, Class::R | Class::L | Class::C) && [e.a, e.b].iter().any(end) {
                out.push(Cut::Series(e.symbol));
            }
            // A magnetising inductor drawn beside the winding.
            if self.beside_winding(e) {
                out.push(Cut::Parallel(e.symbol));
            }
            // Clamp: diodes into a net that holds only R, C and sources to one other net.
            if e.class == Class::Diode {
                let far: Option<BTreeSet<usize>> = self
                    .at(e.a)
                    .filter(|(_, o)| !(o.class == Class::Diode && o.a == e.a))
                    .map(|(k, o)| {
                        let passive = matches!(o.class, Class::R | Class::C | Class::V);
                        (passive && k != i).then(|| o.other(e.a))
                    })
                    .collect();
                if far.is_some_and(|f| f.len() == 1) && !out.contains(&Cut::Clamp(e.a)) {
                    out.push(Cut::Clamp(e.a));
                }
            }
        }
        out.truncate(10);
        out
    }

    /// Bridged elements in series with a winding.
    fn series(&self, class: Class, winding: &El) -> Vec<&El> {
        let at = Branch::Winding(winding.symbol, winding.winding);
        let mut out = self.out.iter().collect::<Vec<_>>();
        out.retain(|e| {
            e.class == class
                && self.bridged.contains(&e.symbol)
                && self.branches.get(&e.symbol) == Some(&at)
        });
        out
    }

    fn cut(&mut self, cut: Cut) {
        let find = |n: &Net, symbol: usize| n.els.iter().position(|e| e.symbol == symbol);
        match cut {
            Cut::Series(symbol) => {
                if let Some(i) = find(self, symbol) {
                    let (a, b) = (self.els[i].a, self.els[i].b);
                    self.set_aside(i);
                    self.bridged.push(symbol);
                    self.merge(a.max(b), a.min(b));
                }
            }
            Cut::Parallel(symbol) => {
                if let Some(i) = find(self, symbol) {
                    self.set_aside(i);
                }
            }
            Cut::Clamp(net) => {
                while let Some(i) = self.els.iter().position(|e| e.touches(net)) {
                    self.set_aside(i);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    /// Bridges the element.
    Series(usize),
    /// Removes the element.
    Parallel(usize),
    /// Removes everything at this net.
    Clamp(usize),
}

/// A finished assignment of elements to the places of a pattern.
struct Fit {
    /// Element per slot.
    of: Vec<usize>,
    nets: [Option<usize>; NETS],
    differences: Vec<TemplateHint>,
}

struct Search<'a> {
    net: &'a Net,
    pattern: &'a Pattern,
    schematic: &'a Schematic,
    assumed: &'a Assumed<'a>,
    /// Differences allowed.
    slack: usize,
    of: Vec<usize>,
    nets: [Option<usize>; NETS],
    best: Option<Fit>,
    /// Steps left; a hopeless case ends.
    steps: usize,
}

impl Search<'_> {
    fn name(&self, i: usize) -> String {
        self.schematic.symbols[self.net.els[i].symbol].name.clone()
    }

    /// Binds the net variable `v` to `net`. `Some(true)` if it was free.
    fn bind(&mut self, v: u8, net: usize) -> Option<bool> {
        if let Some(n) = self.nets[usize::from(v)] {
            return (n == net).then_some(false);
        }
        // Two variables are two nets, except the returns of both sides (one ground symbol).
        let returns = self.pattern.output.map(|o| (self.pattern.input.1, o.1));
        for (o, n) in self.nets.iter().enumerate() {
            if *n == Some(net) {
                let pair = (o.min(usize::from(v)) as u8, o.max(usize::from(v)) as u8);
                if self.pattern.secondary == NONE || returns != Some(pair) {
                    return None;
                }
            }
        }
        self.nets[usize::from(v)] = Some(net);
        Some(true)
    }

    fn run(&mut self) {
        if self.steps == 0 {
            return;
        }
        self.steps -= 1;
        let k = self.of.len();
        let Some(&(slot, a, b, _)) = self.pattern.slots.get(k) else {
            self.finish();
            return;
        };
        for i in 0..self.net.els.len() {
            let e = &self.net.els[i];
            let fits = match slot {
                Slot::S => e.class == Class::Switch || (self.slack > 0 && e.class == Class::Diode),
                Slot::Q => matches!(e.class, Class::Diode | Class::Switch),
                Slot::L => e.class == Class::L,
                Slot::W => e.class == Class::Winding,
            };
            if !fits || self.of.contains(&i) {
                continue;
            }
            // Windings may lie the other way; the dots are compared at the end.
            let turn = !e.directed || slot == Slot::W || self.slack > 0;
            let (x, y) = (e.a, e.b);
            for (x, y) in [(x, y), (y, x)].into_iter().take(1 + usize::from(turn)) {
                let before = self.nets;
                if self.bind(a, x).is_some() && self.bind(b, y).is_some() {
                    self.of.push(i);
                    self.run();
                    self.of.pop();
                }
                self.nets = before;
            }
        }
    }

    /// Names of R, C and I at a place where they change the converter.
    fn stray(
        &self,
        input: (Option<usize>, Option<usize>),
        output: Option<(Option<usize>, Option<usize>)>,
    ) -> Vec<String> {
        let net = self.net;
        let bridge = matches!(
            self.pattern.topology,
            TemplateTopology::FullBridge | TemplateTopology::Dab
        );
        let at = |e: &El, p: (Option<usize>, Option<usize>)| matches!(p, (Some(a), Some(b)) if e.on(a, b));
        let returns = (input.1, output.and_then(|o| o.1));
        let rails: Vec<usize> = [Some(input), output]
            .into_iter()
            .flatten()
            .flat_map(|(p, n)| [p, n])
            .flatten()
            .collect();
        let ok = |e: &El| {
            let device = |o: &El| o.core() && o.on(e.a, e.b);
            let loose = |n: usize| net.degree(n) == 1 && !net.named.contains(&n);
            let ends = [e.a, e.b];
            match e.class {
                Class::I => output.is_some_and(|o| at(e, o)),
                Class::R | Class::C if ends.into_iter().any(loose) => true,
                // The load of an inverter.
                Class::R | Class::C if output.is_none() => {
                    at(e, input) || !ends.iter().any(|n| rails.contains(n))
                }
                Class::C => ends.iter().all(|n| rails.contains(n)) || net.els.iter().any(device),
                Class::R => {
                    at(e, input)
                        || output.is_some_and(|o| at(e, o))
                        || at(e, returns)
                        || net.els.iter().any(device)
                }
                _ => true,
            }
        };
        let here = net.els.iter().filter(|e| !ok(e));
        let bridged = net.out.iter().filter(|e| {
            net.bridged.contains(&e.symbol)
                && match (e.class, net.branches.get(&e.symbol)) {
                    (Class::C, Some(Branch::Winding(..))) => !bridge,
                    (Class::C, _) | (Class::L, None) => true,
                    _ => false,
                }
        });
        here.chain(bridged)
            .map(|e| self.schematic.symbols[e.symbol].name.clone())
            .collect()
    }

    /// All places are filled: do sources, load and dots fit as well?
    fn finish(&mut self) {
        let var = |v: u8| self.nets[usize::from(v)];
        let input = (var(self.pattern.input.0), var(self.pattern.input.1));
        let output = self.pattern.output.map(|(p, n)| (var(p), var(n)));
        let mut diff: Vec<TemplateHint> = Vec::new();
        let hint = |code, parts: Vec<String>| TemplateHint { code, parts };

        // Every element of the skeleton is used.
        let core = self.net.els.iter().filter(|e| e.core()).count();
        if core != self.of.len() {
            return;
        }
        // Sources lie on the ports.
        let star = self.pattern.output.map_or(var(STAR), |_| None);
        let mut fed = false;
        let mut sources = false;
        for (i, e) in self.net.els.iter().enumerate() {
            if e.class != Class::V {
                continue;
            }
            sources = true;
            let ends = (Some(e.a), Some(e.b));
            let back = (Some(e.b), Some(e.a));
            // An inverter whose load returns to the middle of a split supply.
            let half = |e: (Option<usize>, Option<usize>)| {
                star.is_some() && (e == (input.0, star) || e == (star, input.1))
            };
            let at_input = ends == input || back == input || half(ends) || half(back);
            let at_output = output.is_some_and(|o| ends == o || back == o);
            if !at_input && !at_output {
                return;
            }
            fed |= at_input;
            if ends != input && Some(ends) != output && !half(ends) {
                diff.push(hint(TemplateHintCode::SourceReversed, vec![self.name(i)]));
            }
        }
        // Something shows that the ports are ports: an element across, or named wires.
        let across = |(p, n): (Option<usize>, Option<usize>), classes: &[Class]| {
            let (Some(p), Some(n)) = (p, n) else {
                return false;
            };
            let mut els = self.net.els.iter();
            els.any(|e| classes.contains(&e.class) && e.on(p, n))
        };
        let shown = |port: (Option<usize>, Option<usize>)| {
            across(port, &[Class::V, Class::R, Class::C, Class::I])
                || matches!(port, (Some(p), Some(n))
                    if self.net.named.contains(&p) && self.net.named.contains(&n))
        };
        if (sources && !fed) || (!sources && !shown(input)) || !output.is_none_or(shown) {
            return;
        }
        if !sources {
            // Without a source ground is a return, and the load is not at the input.
            let returns = [input.1, output.and_then(|o| o.1), star];
            let mut ground = self.net.ground.iter();
            let load = [Class::R, Class::I];
            if !ground.all(|g| returns.contains(&Some(*g)))
                || across(input, &load) && !output.is_some_and(|o| across(o, &load))
            {
                return;
            }
        }
        let stray = self.stray(input, output);
        if !stray.is_empty() {
            if self.slack == 0 {
                return;
            }
            diff.push(hint(TemplateHintCode::ExtraParts, stray));
        }
        // One series capacitor makes a CLL converter, and it is on the primary side.
        if self.pattern.topology == TemplateTopology::Dab {
            let on = |role: &str| {
                let k = self.pattern.slots.iter().position(|s| s.3 == role);
                k.is_some_and(|k| {
                    !self
                        .net
                        .series(Class::C, &self.net.els[self.of[k]])
                        .is_empty()
                })
            };
            if on("secondary") && !on("primary") {
                return;
            }
        }
        // A load current flows out of the plus of the output.
        for (i, e) in self.net.els.iter().enumerate() {
            if e.class == Class::I && Some((Some(e.b), Some(e.a))) == output {
                diff.push(hint(TemplateHintCode::SourceReversed, vec![self.name(i)]));
            }
        }

        let mut wrong: Vec<String> = Vec::new();
        let mut in_switch = Vec::new();
        let mut in_rectifier = Vec::new();
        let mut flips: Vec<(usize, bool)> = Vec::new();
        for (&i, (slot, a, _, _)) in self.of.iter().zip(self.pattern.slots) {
            let e = &self.net.els[i];
            let turned = Some(e.a) != var(*a);
            match slot {
                Slot::W => flips.push((i, turned)),
                Slot::S | Slot::Q => {
                    if e.directed && turned {
                        wrong.push(self.name(i));
                    }
                    if *slot == Slot::S && e.class == Class::Diode {
                        in_switch.push(self.name(i));
                    }
                    if *slot == Slot::Q && e.class == Class::Switch {
                        in_rectifier.push(self.name(i));
                    }
                }
                Slot::L => {}
            }
        }
        if let Some((w, _)) = flips.first() {
            let t = self.net.els[*w].symbol;
            if flips.iter().any(|(i, _)| self.net.els[*i].symbol != t) {
                return;
            }
            let name = self.name(*w);
            // All dots at the other ends is the same transformer.
            let turned = flips.iter().filter(|(_, f)| *f).count();
            if turned != 0 && turned != flips.len() && !(self.assumed)(&name, SymbolParameter::Dots)
            {
                diff.push(hint(TemplateHintCode::Dots, vec![name]));
            }
        }
        if !in_switch.is_empty() && in_switch.len() == in_rectifier.len() {
            // A diode in the wrong place necessarily points the wrong way or not; one remark.
            wrong.retain(|w| !in_switch.contains(w) && !in_rectifier.contains(w));
            let mut parts = in_switch;
            parts.extend(in_rectifier);
            diff.push(hint(TemplateHintCode::Swapped, parts));
        } else if !in_switch.is_empty() {
            diff.push(hint(TemplateHintCode::DiodeForSwitch, in_switch));
        }
        diff.extend(
            wrong
                .into_iter()
                .map(|w| hint(TemplateHintCode::Reversed, vec![w])),
        );
        if diff.len() <= self.slack
            && self
                .best
                .as_ref()
                .is_none_or(|b| diff.len() < b.differences.len())
        {
            self.best = Some(Fit {
                of: self.of.clone(),
                nets: self.nets,
                differences: diff,
            });
            if self.best.as_ref().is_some_and(|b| b.differences.is_empty()) {
                self.steps = 0;
            }
        }
    }
}

/// Finds the converters in a schematic.
///
/// Exact matches if there are any, else the ones with the fewest differences (at most two); empty
/// if the circuit is none of the templates. `assumed` tells which values are only starting values
/// (`&|_, _| false` if all are meant).
pub fn recognise_templates(schematic: &Schematic, assumed: &Assumed) -> Vec<TemplateMatch> {
    let mut net = Net::read(schematic);
    if net.els.len() > MAX_ELEMENTS
        || net.els.iter().any(|e| e.class == Class::Other)
        || !net.els.iter().any(|e| e.class == Class::Switch)
    {
        return Vec::new();
    }
    net.simplify();
    net.branches = (0..net.els.len())
        .filter_map(|i| Some((net.els[i].symbol, net.branch(i)?)))
        .collect();
    for slack in [0, 2] {
        let options = net.options();
        // Few reductions first: what can stay, stays.
        let mut sets: Vec<u32> = (0..1u32 << options.len())
            .filter(|s| s.count_ones() <= 6)
            .collect();
        sets.sort_by_key(|s| (s.count_ones(), *s));
        let mut found: Vec<TemplateMatch> = Vec::new();
        let mut size = u32::MAX;
        for set in sets {
            if set.count_ones() > size {
                break;
            }
            let mut n = net.clone();
            for (k, cut) in options.iter().enumerate() {
                if set & (1 << k) != 0 {
                    n.cut(*cut);
                }
            }
            if set != 0 {
                n.simplify();
            }
            let core = n.els.iter().filter(|e| e.core()).count();
            for pattern in PATTERNS.iter().filter(|p| p.slots.len() == core) {
                let mut search = Search {
                    net: &n,
                    pattern,
                    schematic,
                    assumed,
                    slack,
                    of: Vec::new(),
                    nets: [None; NETS],
                    best: None,
                    steps: 200_000,
                };
                search.run();
                let Some(fit) = search.best else { continue };
                let m = describe(schematic, &n, pattern, &fit, assumed);
                let better = found.iter().position(|o| o.topology == m.topology);
                match better {
                    Some(o) if found[o].differences.len() > m.differences.len() => found[o] = m,
                    Some(_) => {}
                    None => found.push(m),
                }
                size = set.count_ones();
            }
        }
        if !found.is_empty() {
            let least = found.iter().map(|m| m.differences.len()).min().unwrap_or(0);
            found.retain(|m| m.differences.len() == least);
            return found;
        }
    }
    Vec::new()
}

/// The match in the words of the registry.
fn describe(
    s: &Schematic,
    net: &Net,
    pattern: &Pattern,
    fit: &Fit,
    assumed: &Assumed,
) -> TemplateMatch {
    let var = |v: u8| fit.nets[usize::from(v)];
    let port = |(p, n): (u8, u8)| (var(p), var(n));
    let input = port(pattern.input);
    let output = pattern.output.map(port);
    let name = |e: &El| s.symbols[e.symbol].name.clone();
    let on =
        |e: &El, p: (Option<usize>, Option<usize>)| matches!(p, (Some(a), Some(b)) if e.on(a, b));
    let across = |class: Class, p: Option<(Option<usize>, Option<usize>)>| {
        let p = p?;
        net.els.iter().find(|e| e.class == class && on(e, p))
    };

    let place = |role: &str| {
        let k = pattern.slots.iter().position(|p| p.3 == role)?;
        Some(&net.els[fit.of[k]])
    };
    let primary = place("primary").or_else(|| place("primary_a"));
    let secondary = place("secondary").or_else(|| place("secondary_a"));
    let series = |class: Class, side: Option<&El>| -> Vec<&El> {
        side.map_or(Vec::new(), |w| net.series(class, w))
    };
    let topology = if pattern.topology == TemplateTopology::Dab {
        match (
            series(Class::C, primary).is_empty(),
            series(Class::C, secondary).is_empty(),
        ) {
            (true, true) => TemplateTopology::Dab,
            (false, false) => TemplateTopology::Cllc,
            _ => TemplateTopology::BidirectionalCll,
        }
    } else {
        pattern.topology
    };

    // --- Values.
    let mut used: BTreeSet<usize> = fit.of.iter().map(|i| net.els[*i].symbol).collect();
    let mut values: BTreeMap<&str, f64> = BTreeMap::new();
    let value = |e: &El| -> Option<f64> {
        let y = &s.symbols[e.symbol];
        if assumed(&y.name, SymbolParameter::Value) {
            return None;
        }
        match &y.data {
            SymbolData::Resistor { r, .. } => Some(*r),
            SymbolData::Capacitor { c, .. } => Some(*c),
            SymbolData::Inductor { l, .. } => Some(*l),
            SymbolData::VoltageSource {
                waveform: Waveform::Dc { value },
            }
            | SymbolData::CurrentSource {
                waveform: Waveform::Dc { value },
            } => Some(*value),
            _ => None,
        }
    };
    let total = |list: &[&El]| -> Option<f64> {
        let v: Option<Vec<f64>> = list.iter().map(|e| value(e)).collect();
        v.filter(|v| !v.is_empty()).map(|v| v.iter().sum())
    };
    let info = topology.info();
    let mut set = |key: &'static str, v: Option<f64>| {
        if let (Some(p), Some(v)) = (info.parameter(key), v) {
            // A value out of range (a negative voltage of a reversed source) is not taken over.
            if p.in_range(v) {
                values.insert(p.key, v);
            }
        }
    };
    if let Some(v) = across(Class::V, Some(input)) {
        used.insert(v.symbol);
        let lower = |o: &&El| net.halves.contains(&(v.symbol, o.symbol));
        let halves: Vec<&El> = std::iter::once(v)
            .chain(net.out.iter().filter(lower))
            .collect();
        used.extend(halves.iter().map(|h| h.symbol));
        let v = total(&halves);
        set("v_in", v);
        set("v_dc", v);
    }
    if pattern.output.is_none() {
        let half = |p| across(Class::V, Some(p));
        if let (Some(p), Some(n)) = (half((input.0, var(STAR))), half((var(STAR), input.1))) {
            used.extend([p.symbol, n.symbol]);
            set("v_dc", total(&[p, n]));
        }
    }
    if let Some(v) = across(Class::V, output) {
        used.insert(v.symbol);
        set("v_out", value(v));
    }
    if let Some(i) = across(Class::I, output) {
        used.insert(i.symbol);
        set("i_out", value(i));
        set("i_l_avg", value(i));
    }
    // Load and capacitors at the ports, several in parallel included.
    let at_port = |class: Class, p: Option<(Option<usize>, Option<usize>)>| -> Vec<&El> {
        let all = net.els.iter().chain(&net.out);
        all.filter(|e| e.class == class && e.a != e.b && p.is_some_and(|p| on(e, p)))
            .collect()
    };
    let output_caps = at_port(Class::C, output);
    let c_out = total(&output_caps);
    used.extend(output_caps.iter().map(|e| e.symbol));
    used.extend(at_port(Class::R, output).iter().map(|e| e.symbol));
    used.extend(at_port(Class::C, Some(input)).iter().map(|e| e.symbol));
    set("l", place("inductor").and_then(value));
    // Gate of the first switch.
    let gate = pattern
        .slots
        .iter()
        .zip(&fit.of)
        .filter(|(p, _)| p.0 == Slot::S)
        .find_map(|(_, i)| {
            let y = &s.symbols[net.els[*i].symbol];
            match &y.data {
                _ if assumed(&y.name, SymbolParameter::Gate) => None,
                SymbolData::Switch { gate, .. }
                | SymbolData::Mosfet { gate, .. }
                | SymbolData::Igbt { gate, .. } => Some(gate.f_sw),
                _ => None,
            }
        });
    set("f_sw", gate);
    if let (Some(p), Some(q)) = (primary, secondary) {
        let y = &s.symbols[p.symbol];
        if let SymbolData::Transformer { windings, l_m, .. } = &y.data {
            if !assumed(&y.name, SymbolParameter::Turns) {
                set(
                    "n",
                    Some(windings[p.winding].turns / windings[q.winding].turns),
                );
            }
            let beside = |e: &&El| e.class == Class::L && e.on(p.a, p.b) && e.a != e.b;
            let parallel = net.out.iter().find(beside);
            used.extend(parallel.map(|e| e.symbol));
            // Referred to winding 1 of the symbol: only the primary as winding 1 is taken over.
            let own = (!assumed(&y.name, SymbolParameter::MagnetizingInductance) && p.winding == 0)
                .then_some(*l_m);
            let v = parallel.map_or(own, value);
            set("l_m", v);
            set("l_p", v);
            for (key, w) in [("l_r1", p), ("l_r2", q)] {
                if !assumed(&y.name, SymbolParameter::LeakageInductance) {
                    set(key, Some(windings[w.winding].l_leak));
                }
            }
        }
        for (key, class, side) in [
            ("l_s", Class::L, primary),
            ("l_lk", Class::L, primary),
            ("l_r1", Class::L, primary),
            ("c_r1", Class::C, primary),
            ("c_s", Class::C, primary),
            ("l_r2", Class::L, secondary),
            ("c_r2", Class::C, secondary),
        ] {
            if info.parameter(key).is_some() {
                let list = series(class, side);
                // Capacitors in series do not add up; more than one is left to the user.
                if class == Class::L || list.len() == 1 {
                    used.extend(list.iter().map(|e| e.symbol));
                    set(key, total(&list));
                }
            }
        }
    }
    if topology == TemplateTopology::Flyback {
        // The source of the clamp.
        let v = net.out.iter().find(|e| e.class == Class::V);
        used.extend(v.map(|e| e.symbol));
        set("v_clamp", v.and_then(value));
    }

    // --- Notes on devices.
    let mut as_mosfet = Vec::new();
    let mut as_igbt = Vec::new();
    for ((slot, ..), i) in pattern.slots.iter().zip(&fit.of) {
        let e = &net.els[*i];
        if *slot == Slot::Q && e.class == Class::Diode && pattern.topology == TemplateTopology::Buck
        {
            as_mosfet.push(name(e));
        }
        if matches!(slot, Slot::S | Slot::Q) && e.class == Class::Switch {
            let igbt = matches!(s.symbols[e.symbol].data, SymbolData::Igbt { .. });
            match topology {
                TemplateTopology::B6 if !igbt => as_igbt.push(name(e)),
                TemplateTopology::B6 => {}
                _ if igbt => as_mosfet.push(name(e)),
                _ => {}
            }
        }
    }
    let notes = [
        (TemplateHintCode::CalculatedAsMosfet, as_mosfet),
        (TemplateHintCode::CalculatedAsIgbt, as_igbt),
    ]
    .into_iter()
    .filter(|(_, p)| !p.is_empty())
    .map(|(code, parts)| TemplateHint { code, parts })
    .collect();

    // Antiparallel diodes and equal devices in parallel belong to their device.
    let device = |e: &El| {
        matches!(e.class, Class::Diode | Class::Switch)
            && e.a != e.b
            && fit.of.iter().any(|i| net.els[*i].on(e.a, e.b))
    };
    used.extend(net.out.iter().filter(|e| device(e)).map(|e| e.symbol));
    let left: BTreeSet<usize> = net
        .els
        .iter()
        .chain(&net.out)
        .map(|e| e.symbol)
        .filter(|k| !used.contains(k))
        .collect();
    let has_l = values.contains_key("l");
    TemplateMatch {
        topology,
        differences: fit.differences.clone(),
        notes,
        diode_rectifier: pattern
            .slots
            .iter()
            .zip(&fit.of)
            .any(|(p, i)| p.0 == Slot::Q && net.els[*i].class == Class::Diode),
        parts: pattern
            .slots
            .iter()
            .zip(&fit.of)
            .map(|(p, i)| (p.3.to_string(), name(&net.els[*i])))
            .collect(),
        left_out: left
            .into_iter()
            .map(|k| s.symbols[k].name.clone())
            .collect(),
        missing: info
            .parameters
            .iter()
            .filter(|p| !p.is_choice() && p.default.is_some() && !values.contains_key(p.key))
            // The inductance replaces the ripple.
            .filter(|p| !(has_l && p.key == "i_ripple"))
            .map(|p| p.key.to_string())
            .collect(),
        values: values
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        c_out,
    }
}

/// The template project for a match: the registry defaults with the values of the schematic. Its
/// parts are the example parts of the template; a drawn diode rectifier gets the diode of the
/// example IGBT module where the template allows diodes.
///
/// # Errors
///
/// [`IoError::Invalid`] for a match with differences (the circuit is not that converter) or a
/// value the template does not take.
pub fn template_project(m: &TemplateMatch, name: &str) -> Result<Project, IoError> {
    if !m.differences.is_empty() {
        return Err(IoError::Invalid(format!(
            "the circuit is not exactly a {} converter",
            m.topology
        )));
    }
    let mut p = template_default_project(m.topology);
    if !name.trim().is_empty() {
        p.name = name.trim().to_string();
    }
    if m.diode_rectifier {
        for r in m.topology.info().roles {
            if r.kinds.contains(&PartKind::Diode) && r.kinds.contains(&PartKind::Mosfet) {
                for id in r.default_part_ids() {
                    if let Some(part) = p.parts.iter_mut().find(|p| p.id == id) {
                        part.kind = PartKind::Diode;
                        part.library_id = DIODE_PART.into();
                    }
                }
            }
        }
    }
    for (key, v) in &m.values {
        set_template_value(&mut p.study, key, Some(*v))?;
        if key == "l" {
            set_template_value(&mut p.study, "i_ripple", None)?;
        }
    }
    if m.c_out.is_some() {
        p.simulation.c_out = m.c_out;
    }
    Ok(p)
}
