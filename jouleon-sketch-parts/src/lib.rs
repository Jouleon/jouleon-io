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
//! dataset CGHD (CC BY 4.0, see `training/README.md`) and on symbols drawn by a program. It reads no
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

/// Longer side of the picture the network sees, px. Photos are reduced to it.
pub const WORKING_SIDE: u32 = 1024;

/// What a found box holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    pub const ALL: [PartClass; CLASSES] = [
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
    /// expected: a circuit on its side is read as it lies.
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

/// True if `b` is the symbol `a` found once more: the boxes cover each other for the most part.
/// Writing inside a symbol (the name of an integrated circuit) is not the symbol.
fn same_place(a: &FoundPart, b: &FoundPart) -> bool {
    let (r, s) = (a.area, b.area);
    let w = (r.x1.min(s.x1) - r.x0.max(s.x0)).max(0.0);
    let h = (r.y1.min(s.y1) - r.y0.max(s.y0)).max(0.0);
    let both = w * h;
    let (ra, sa) = (r.width() * r.height(), s.width() * s.height());
    both > 0.45 * (ra + sa - both)
        || (a.class == PartClass::Text) == (b.class == PartClass::Text) && both > 0.7 * ra.min(sa)
}
