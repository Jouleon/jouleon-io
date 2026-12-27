//! # jouleon-sketch-parts
//!
//! Finds the parts in the photo of a hand-drawn circuit on the device, without a network
//! connection (plan `docs/roadmap/hand-drawn-schematics.md` in the umbrella repo jouleon/jouleon,
//! jouleon/jouleon#409): a grey image in, boxes with the kind of symbol, the side of the first pin
//! and a confidence out ([`Detector::detect`]). The wires between the boxes are the work of
//! `jouleon-sketch`, values and questions that of `jouleon_io::sketch`.
//!
//! The recogniser is a small neural network of our own (3.2 million weights, plain convolutions,
//! CenterNet-like output), trained from scratch with the scripts in `training/` on photos of the
//! dataset CGHD (source and licence: `training/README.md`) and on symbols drawn by a program. It reads no
//! writing: [`PartClass::Text`] only says where some is.
//!
//! No I/O, no threads, no dependencies besides `jouleon-sketch`; any picture is valid input.

mod ink;
mod net;

use jouleon_sketch::{GrayImage, Rect};

/// Kinds of symbols the network tells apart.
const CLASSES: usize = 16;

/// The trained weights (`training/export.py`).
const WEIGHTS: &[u8] = include_bytes!("../model/parts.bin");

/// Longer side of the picture the network sees, px. Larger photos are reduced to it; smaller ones
/// are taken as they are, although the training only had pictures of this size.
pub const WORKING_SIDE: u32 = 1024;

/// What a found box holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PartClass {
    /// Resistor (zigzag or box).
    Resistor,
    /// Capacitor, also with a polarity.
    Capacitor,
    /// Inductor.
    Inductor,
    /// Diode, also Zener, Schottky and light-emitting.
    Diode,
    /// Voltage source: circle with signs, line or wave, or a battery.
    VoltageSource,
    /// Current source.
    CurrentSource,
    /// Switch.
    Switch,
    /// MOSFET or another field-effect transistor.
    Mosfet,
    /// IGBT.
    Igbt,
    /// Transformer.
    Transformer,
    /// Operational amplifier or comparator.
    OpAmp,
    /// Ground.
    Ground,
    /// End of a wire: a small circle, a supply arrow.
    Terminal,
    /// Writing; not read.
    Text,
    /// Bipolar transistor.
    Bjt,
    /// A symbol of another kind: integrated circuit, gate, lamp, potentiometer, thyristor, …
    Other,
}

impl PartClass {
    /// All classes in the order of the network's output.
    pub const ALL: &[PartClass] = &[
        PartClass::Resistor,
        PartClass::Capacitor,
        PartClass::Inductor,
        PartClass::Diode,
        PartClass::VoltageSource,
        PartClass::CurrentSource,
        PartClass::Switch,
        PartClass::Mosfet,
        PartClass::Igbt,
        PartClass::Transformer,
        PartClass::OpAmp,
        PartClass::Ground,
        PartClass::Terminal,
        PartClass::Text,
        PartClass::Bjt,
        PartClass::Other,
    ];

    /// True for a symbol whose [`FoundPart::first_pin`] means something.
    pub fn has_direction(self) -> bool {
        matches!(
            self,
            PartClass::Diode
                | PartClass::VoltageSource
                | PartClass::CurrentSource
                | PartClass::Mosfet
                | PartClass::Igbt
                | PartClass::Bjt
                | PartClass::OpAmp
        )
    }
}

/// A side of a box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edge {
    /// Upper edge.
    Top,
    /// Right edge.
    Right,
    /// Lower edge.
    Bottom,
    /// Left edge.
    Left,
}

/// One symbol or piece of writing found in the photo.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct FoundPart {
    /// Kind of symbol.
    pub class: PartClass,
    /// Box around it without its leads, px of the photo.
    pub area: Rect,
    /// Score of the network, 0 to 1. Not a probability.
    pub score: f32,
    /// The next best other class at the same place and its score.
    pub second: (PartClass, f32),
    /// Side with the first pin (anode, plus, drain, collector, tail of the arrow, output of an
    /// amplifier) and the share the network gives it, 0.25 to 1. Meaningless without
    /// [`PartClass::has_direction`].
    pub first_pin: (Edge, f32),
}

impl FoundPart {
    /// A box with all its values, for a recogniser of another kind or a test.
    pub fn new(
        class: PartClass,
        area: Rect,
        score: f32,
        second: (PartClass, f32),
        first_pin: (Edge, f32),
    ) -> Self {
        Self {
            class,
            area,
            score,
            second,
            first_pin,
        }
    }
}

/// Lowest score of a reported symbol.
const LEAST: f32 = 0.25;

/// The recogniser. Reading the weights takes a moment and about 13 MB; keep it for several photos.
#[derive(Debug, Clone)]
pub struct Detector {
    net: net::Net,
}

impl Default for Detector {
    fn default() -> Self {
        Self::new()
    }
}

impl Detector {
    /// The recogniser with its built-in weights.
    pub fn new() -> Self {
        let net = net::Net::read(WEIGHTS).expect("the built-in weights fit the network (test)");
        Self { net }
    }

    /// Finds symbols and writing in `image`, the highest score first. The upright photo is
    /// expected: the photo is not turned.
    pub fn detect(&self, image: &GrayImage) -> Vec<FoundPart> {
        let (small, _) = image.reduced(WORKING_SIDE);
        let (w, h) = (small.width() as usize, small.height() as usize);
        let ink = ink::ink(&small);
        let pad = |n: usize| n.next_multiple_of(net::MULTIPLE);
        let (pw, ph) = (pad(w), pad(h));
        let mut input = vec![0.0; pw * ph];
        for (a, b) in ink.chunks_exact(w).zip(input.chunks_exact_mut(pw)) {
            b[..w].copy_from_slice(a);
        }
        let out = self.net.run(input, pw, ph);
        let mut found = peaks(&out);
        found.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut kept: Vec<FoundPart> = Vec::new();
        for f in found {
            if !kept.iter().any(|k| same_place(k, &f)) {
                kept.push(f);
            }
        }
        let kx = image.width() as f32 / w as f32;
        let ky = image.height() as f32 / h as f32;
        let (wide, high) = (image.width() as f32, image.height() as f32);
        for f in &mut kept {
            let a = f.area;
            f.area = Rect::new(
                (a.x0 * kx).clamp(0.0, wide),
                (a.y0 * ky).clamp(0.0, high),
                (a.x1 * kx).clamp(0.0, wide),
                (a.y1 * ky).clamp(0.0, high),
            );
        }
        kept.retain(|f| f.area.width() >= 1.0 && f.area.height() >= 1.0);
        kept
    }
}

/// Cells where a class has its highest score nearby, with their boxes in px of the input.
fn peaks(out: &net::Map) -> Vec<FoundPart> {
    let sigmoid = |v: f32| 1.0 / (1.0 + (-v).exp());
    let mut found = Vec::new();
    let logit = (LEAST / (1.0 - LEAST)).ln();
    for y in 0..out.h {
        for x in 0..out.w {
            let best = (0..CLASSES).max_by(|a, b| out.at(*a, x, y).total_cmp(&out.at(*b, x, y)));
            let Some(c) = best.filter(|c| out.at(*c, x, y) >= logit) else {
                continue;
            };
            let v = out.at(c, x, y);
            let around = (y.saturating_sub(1)..=(y + 1).min(out.h - 1))
                .flat_map(|b| (x.saturating_sub(1)..=(x + 1).min(out.w - 1)).map(move |a| (a, b)));
            // Of two equal neighbours the first one counts.
            if around
                .filter(|p| *p != (x, y))
                .any(|(a, b)| out.at(c, a, b) > v || out.at(c, a, b) == v && (b, a) < (y, x))
            {
                continue;
            }
            let second = (0..CLASSES)
                .filter(|k| *k != c)
                .max_by(|a, b| out.at(*a, x, y).total_cmp(&out.at(*b, x, y)))
                .unwrap_or(c);
            let edge = |i: usize| out.at(CLASSES + i, x, y).clamp(-4.0, 5.0).exp();
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            let cell = net::CELL as f32;
            let sides: [f32; 4] = std::array::from_fn(|i| out.at(CLASSES + 4 + i, x, y));
            let top = sides.iter().copied().fold(f32::MIN, f32::max);
            let sum: f32 = sides.iter().map(|s| (s - top).exp()).sum();
            let first = sides.iter().position(|s| *s == top).unwrap_or(0);
            found.push(FoundPart {
                class: PartClass::ALL[c],
                area: Rect::new(
                    (cx - edge(0)) * cell,
                    (cy - edge(1)) * cell,
                    (cx + edge(2)) * cell,
                    (cy + edge(3)) * cell,
                ),
                score: sigmoid(v),
                second: (PartClass::ALL[second], sigmoid(out.at(second, x, y))),
                first_pin: (
                    [Edge::Top, Edge::Right, Edge::Bottom, Edge::Left][first],
                    1.0 / sum,
                ),
            });
        }
    }
    found
}

/// True if `b` is the symbol `a` found once more: the boxes cover each other for the most part, or a
/// good deal of each other if both are of one kind (the halves of a wide transformer). Writing inside
/// a symbol (the name of an integrated circuit) is not the symbol.
fn same_place(a: &FoundPart, b: &FoundPart) -> bool {
    let (r, s) = (a.area, b.area);
    let w = (r.x1.min(s.x1) - r.x0.max(s.x0)).max(0.0);
    let h = (r.y1.min(s.y1) - r.y0.max(s.y0)).max(0.0);
    let both = w * h;
    let (ra, sa) = (r.width() * r.height(), s.width() * s.height());
    let least = match a.class {
        PartClass::Text => 0.45,
        c if c == b.class => 0.3,
        _ => 0.45,
    };
    both > least * (ra + sa - both)
        || (a.class == PartClass::Text) == (b.class == PartClass::Text) && both > 0.7 * ra.min(sa)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(class: PartClass, area: [f32; 4]) -> FoundPart {
        let [x0, y0, x1, y1] = area;
        let other = (PartClass::Other, 0.1);
        FoundPart::new(
            class,
            Rect::new(x0, y0, x1, y1),
            0.8,
            other,
            (Edge::Top, 0.9),
        )
    }

    #[test]
    fn a_symbol_found_twice_is_one() {
        use PartClass::{Diode, Other, Resistor, Text, Transformer};
        let a = [0.0, 0.0, 100.0, 100.0];
        // Common area 60 of 140: 0.43 of the area of both.
        let b = [40.0, 0.0, 140.0, 100.0];
        assert!(same_place(&part(Transformer, a), &part(Transformer, b)));
        assert!(!same_place(&part(Resistor, a), &part(Diode, b)));
        assert!(!same_place(&part(Text, a), &part(Text, b)));
        // Side by side, a little overlap: 0.11.
        let c = [80.0, 0.0, 180.0, 100.0];
        assert!(!same_place(&part(Resistor, a), &part(Resistor, c)));
        // A small box inside: the same symbol, unless it is the writing in it.
        let d = [10.0, 10.0, 40.0, 40.0];
        assert!(same_place(&part(Other, a), &part(Diode, d)));
        assert!(!same_place(&part(Other, a), &part(Text, d)));
    }

    /// An output of 6 × 4 cells with one score well above the others at (2, 1).
    #[test]
    fn a_peak_becomes_a_box_with_side_and_second_kind() {
        let (w, h) = (6, 4);
        let mut out = net::Map {
            c: net::OUTPUTS,
            w,
            h,
            v: vec![0.0; net::OUTPUTS * w * h],
        };
        out.v[..CLASSES * w * h].fill(-9.0);
        let mut set = |c: usize, x: usize, y: usize, v: f32| out.v[(c * h + y) * w + x] = v;
        let diode = 3;
        set(diode, 2, 1, 2.0);
        // A lower neighbour is the same symbol, an equal one counts once.
        set(diode, 3, 1, 1.0);
        set(diode, 2, 2, 2.0);
        set(0, 2, 1, -1.0);
        // Edges: 1, 2, 1 and 2 cells away.
        set(CLASSES + 1, 2, 1, 2f32.ln());
        set(CLASSES + 3, 2, 1, 2f32.ln());
        set(CLASSES + 4 + 3, 2, 1, 3.0);
        let found = peaks(&out);
        assert_eq!(found.len(), 1, "{found:?}");
        let f = found[0];
        assert_eq!(f.class, PartClass::Diode);
        assert!((f.score - 0.8808).abs() < 1e-3);
        assert_eq!(f.second.0, PartClass::Resistor);
        assert!((f.second.1 - 0.2689).abs() < 1e-3);
        let a = f.area;
        for (v, e) in [(a.x0, 12.0), (a.y0, -4.0), (a.x1, 28.0), (a.y1, 28.0)] {
            assert!((v - e).abs() < 1e-3, "{a:?}");
        }
        assert_eq!(f.first_pin.0, Edge::Left);
        assert!((f.first_pin.1 - 0.8700).abs() < 1e-3);
    }
}
