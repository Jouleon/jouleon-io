//! Import of a hand-drawn circuit from a photo (jouleon/jouleon#406, plan
//! `docs/roadmap/hand-drawn-schematics.md` in the umbrella repo).
//!
//! 1. Somebody finds the parts: the user by tapping, a language model, or the recognition on the
//!    device ([`find_parts`], `jouleon-sketch-parts`). The result is a [`SketchDraft`]: part boxes in photo pixels, kinds, labels.
//! 2. [`trace_draft`] follows the wires between the boxes (`jouleon-sketch`).
//! 3. [`review`] joins both: pins, nets, values, and every open question as a [`SketchIssue`]. The
//!    user answers by changing the draft; the review is computed again.
//! 4. [`SketchReview::to_schematic`] draws the circuit as a normal [`Schematic`].
//!
//! The rules: **drawn is drawn.** Nothing is corrected, completed or invented silently. An unknown
//! symbol stays unknown, a missing value is an editor default and marked as such
//! ([`ValueSource::Default`]), a gap in a wire stays a gap until the user closes it. The draft holds
//! no photo and is not part of a project file.

mod detect;
mod layout;
mod value;

use std::collections::{BTreeMap, BTreeSet};

use jouleon_core::circuit::{Pwm, Waveform};
use serde::{Deserialize, Serialize};

pub use detect::find_parts;
pub use jouleon_sketch::{
    CrossingChoice, GapTo, GrayImage, ImageError, Point, Rect, Trace, TraceOptions,
};
pub use value::{hand_value_unit, parse_hand_value, parse_turns};

use crate::recognise::SymbolParameter;
use crate::schematic::{
    pin_offsets, transform, transformer_pin_offsets, GridPoint, PinDef, Rotation, Schematic,
    SymbolData, SymbolKind, SymbolWinding,
};

/// Most parts a draft may hold.
pub const MAX_PARTS: usize = 300;

/// Most entries each other list of a draft may hold (texts, crossings, joins, read nets, pins of a
/// read net).
pub const MAX_ENTRIES: usize = 5000;

/// Confidence of a recogniser from which a part needs no question of its own.
pub const SURE: f64 = 0.7;

/// A side of a part box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// Upper edge.
    Top,
    /// Right edge.
    Right,
    /// Lower edge.
    Bottom,
    /// Left edge.
    Left,
}

impl Side {
    const ALL: [Side; 4] = [Side::Top, Side::Right, Side::Bottom, Side::Left];

    fn opposite(self) -> Side {
        match self {
            Side::Top => Side::Bottom,
            Side::Right => Side::Left,
            Side::Bottom => Side::Top,
            Side::Left => Side::Right,
        }
    }

    /// Middle of this side of `r`.
    fn middle(self, r: &Rect) -> Point {
        let c = r.center();
        match self {
            Side::Top => Point::new(c.x, r.y0),
            Side::Right => Point::new(r.x1, c.y),
            Side::Bottom => Point::new(c.x, r.y1),
            Side::Left => Point::new(r.x0, c.y),
        }
    }

    /// The side of `r` nearest to `p`, measured relative to the size of the box.
    fn nearest(r: &Rect, p: Point) -> Side {
        let (w, h) = (r.width().max(1.0), r.height().max(1.0));
        let d = |s: Side| match s {
            Side::Top => (p.y - r.y0).abs() / h,
            Side::Right => (p.x - r.x1).abs() / w,
            Side::Bottom => (p.y - r.y1).abs() / h,
            Side::Left => (p.x - r.x0).abs() / w,
        };
        Side::ALL
            .into_iter()
            .min_by(|a, b| d(*a).total_cmp(&d(*b)))
            .unwrap_or(Side::Top)
    }

    /// The rotation that turns the first pin of a two-pin symbol (at the top) to this side.
    fn rotation(self) -> Rotation {
        match self {
            Side::Top => Rotation::R0,
            Side::Right => Rotation::R90,
            Side::Bottom => Rotation::R180,
            Side::Left => Rotation::R270,
        }
    }
}

/// One part found in the photo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DraftPart {
    /// Name, unique in the draft (R1, C2, …), as drawn or numbered by the recogniser.
    pub name: String,
    /// Kind of symbol; `None` for a symbol Jouleon has no part for (see `label`). A
    /// [`SymbolKind::NetLabel`] is a terminal or a named wire end.
    #[serde(default)]
    pub kind: Option<SymbolKind>,
    /// Box around the symbol without its label, px of the photo.
    #[serde(rename = "box")]
    pub area: Rect,
    /// The side of the box with the first pin: `plus`, `anode`, `drain`, `collector`; the end the
    /// arrow of a current source starts from (the current flows from `a` through the source to
    /// `b`); the output of an amplifier. `None`: not known. Matters only for parts with a
    /// direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_pin: Option<Side>,
    /// Transformer only: per winding (left to right, then top to bottom) true if the dot is at the
    /// lower end or, for a winding that lies, at the right end.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dots_reversed: Vec<bool>,
    /// Pin places in the order of the symbol's pins, px, given by the user; overrides
    /// `first_pin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<Vec<Point>>,
    /// The value or type as written in the photo (`4k7`, `10:1`, `C3M0075120K`), or the name of a
    /// net label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Value entered by the user, SI ([`hand_value_unit`]); wins over `text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// How sure the recogniser is of kind and writing, 0 to 1; below [`SURE`] it is asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// What an unknown symbol looks like, for the message to the user (`relay`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl DraftPart {
    /// A part with nothing known but its name, kind and box (px).
    pub fn new(name: impl Into<String>, kind: Option<SymbolKind>, area: Rect) -> Self {
        DraftPart {
            name: name.into(),
            kind,
            area,
            first_pin: None,
            dots_reversed: Vec::new(),
            pins: None,
            text: None,
            value: None,
            confidence: None,
            label: None,
        }
    }
}

/// A pin, by part name and pin name ([`pin_offsets`]).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PinRef {
    /// [`DraftPart::name`].
    pub part: String,
    /// Pin name, e.g. `"drain"`.
    pub pin: String,
}

impl std::fmt::Display for PinRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.part, self.pin)
    }
}

/// What was recognised in a photo and what the user decided about it. JSON for the app and the
/// tools; it is never stored in a project file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SketchDraft {
    /// Width of the photo the coordinates refer to, px.
    pub width: u32,
    /// Height of that photo, px.
    pub height: u32,
    /// Parts.
    pub parts: Vec<DraftPart>,
    /// Boxes around writing, px: it is not taken for wires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<Rect>,
    /// Decisions about crossings of wires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crossings: Vec<CrossingChoice>,
    /// Pins the user connected (a gap closed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joins: Vec<[PinRef; 2]>,
    /// [`SketchIssue::key`]s the user looked at and accepted; they are not reported again. Only
    /// the user can say this: whoever takes a draft from a recogniser clears the list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<String>,
    /// Ground where none is drawn: the net of this pin becomes the reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground: Option<PinRef>,
    /// Connections as the recogniser read them. With a photo they only serve as a comparison;
    /// without one ([`review`] with `trace` = `None`) they are the nets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_nets: Vec<Vec<PinRef>>,
}

/// What an issue is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum IssueCode {
    /// The symbol is not known to Jouleon; it is left out.
    UnknownPart,
    /// Two parts have the same name, or a name is empty.
    PartName,
    /// The recogniser is not sure of the kind or the writing of a part.
    Unsure,
    /// The direction of a diode, source, transistor or amplifier is not known.
    Polarity,
    /// The number of wires at a transformer does not fit its windings.
    Windings,
    /// A pin is connected to nothing.
    OpenPin,
    /// A wire stops shortly before another wire or part.
    Gap,
    /// Two wires cross: connected or not?
    Crossing,
    /// One wire connects both ends of a part or of a winding.
    ShortedPart,
    /// A wire meets a part away from its pins and is left out.
    SideContact,
    /// The recogniser read other connections than the wires show, or separate nets where a wire
    /// connects.
    NetsDiffer,
    /// Two part boxes touch and are taken as connected without a wire to be seen.
    TouchingParts,
    /// The pattern of the paper is as dark as the drawing.
    PaperPattern,
    /// The photo is small: wires side by side may be taken as connected.
    SmallPhoto,
    /// The writing next to the part could not be read as a value.
    ValueUnreadable,
    /// No value is written; the editor default is used. At a terminal: no name is written.
    ValueMissing,
    /// The value is far from usual ones; probably a prefix was not read.
    ValueUnlikely,
    /// Devices whose parameters are starting values of the editor; a type name is not looked up.
    StartingParameters,
    /// An entry of the draft cannot be used: a pin that does not exist, a wrong number of pins.
    DraftEntry,
    /// Nothing is connected to ground; the simulation needs a reference.
    NoGround,
    /// The gate wire is left out: Jouleon drives gates by a PWM parameter.
    GateWire,
    /// The connections were read by the recogniser and not checked against a photo.
    Unchecked,
}

/// How much an issue matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum IssueLevel {
    /// The schematic would be wrong or incomplete: to be answered first.
    Question,
    /// Worth a look.
    Check,
    /// Only for information.
    Info,
}

/// One open question about the draft.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SketchIssue {
    /// Stable name of this question; [`SketchDraft::accepted`] takes it.
    pub key: String,
    /// What it is about.
    pub code: IssueCode,
    /// How much it matters.
    pub level: IssueLevel,
    /// English text.
    pub message: String,
    /// The part concerned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// Place in the photo, px.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Point>,
    /// A connection that would settle it, for [`SketchDraft::joins`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<[PinRef; 2]>,
    /// A pin that is probably on ground, for [`SketchDraft::ground`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground: Option<PinRef>,
}

/// Where the value of a part comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ValueSource {
    /// Read from the photo.
    Read,
    /// Entered by the user.
    Entered,
    /// Not known: the starting value of the editor.
    Default,
}

/// A pin of a part in the photo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReviewPin {
    /// Pin name.
    pub name: String,
    /// Place in the photo, px.
    pub at: Point,
    /// Index in [`SketchReview::nets`], `None` for an open pin.
    pub net: Option<usize>,
}

/// A part of the draft as it will be placed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReviewPart {
    /// [`DraftPart::name`].
    pub name: String,
    /// Kind; `None` = left out.
    pub kind: Option<SymbolKind>,
    /// Box, px.
    #[serde(rename = "box")]
    pub area: Rect,
    /// Rotation of the symbol.
    pub rotation: Rotation,
    /// Pins in the order of the symbol.
    pub pins: Vec<ReviewPin>,
    /// Main value in SI units ([`hand_value_unit`]), `None` for a kind without one.
    pub value: Option<f64>,
    /// Unit of `value`.
    pub unit: Option<String>,
    /// Origin of the value, for a transformer of its turns. A device without a single value
    /// (transistor, diode, switch, amplifier) has the starting parameters of the editor:
    /// [`ValueSource::Default`]. `None` for a kind without parameters.
    pub value_source: Option<ValueSource>,
    /// Transformer: the dots were read or the pins were given; otherwise all windings are taken
    /// as dotted at the top.
    #[serde(default)]
    pub dots_known: bool,
    /// The symbol with its parameters.
    pub data: Option<SymbolData>,
}

/// A net of the draft: at least two pins, or a ground or label symbol with one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReviewNet {
    /// `0` for ground, the name of a label, else `n1`, `n2`, ….
    pub name: String,
    /// Pins on it.
    pub pins: Vec<PinRef>,
    /// Traced lines, px.
    pub lines: Vec<Vec<Point>>,
}

/// Result of [`review`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SketchReview {
    /// Parts in draft order.
    pub parts: Vec<ReviewPart>,
    /// Nets.
    pub nets: Vec<ReviewNet>,
    /// Open questions, the most important first.
    pub issues: Vec<SketchIssue>,
}

impl SketchDraft {
    /// Reads a draft from JSON.
    ///
    /// # Errors
    ///
    /// [`crate::IoError`] for malformed JSON (also a number out of range), text over the size limit
    /// of all files, more than [`MAX_PARTS`] parts, or a list with more than [`MAX_ENTRIES`].
    pub fn from_json(text: &str) -> Result<Self, crate::IoError> {
        crate::check_file_size(text.len() as u64)?;
        let d: SketchDraft = serde_json::from_str(text)?;
        if d.parts.len() > MAX_PARTS {
            return Err(crate::IoError::Invalid(format!(
                "sketch draft: {} parts, at most {MAX_PARTS} are possible",
                d.parts.len()
            )));
        }
        let inner = d.read_nets.iter().map(Vec::len);
        let pins = d.parts.iter().flat_map(|p| p.pins.as_ref().map(Vec::len));
        let longest = [
            d.texts.len(),
            d.crossings.len(),
            d.joins.len(),
            d.read_nets.len(),
        ];
        let longest = longest.into_iter().chain(inner).chain(pins).max();
        if longest.is_some_and(|n| n > MAX_ENTRIES) {
            return Err(crate::IoError::Invalid(format!(
                "sketch draft: a list with more than {MAX_ENTRIES} entries"
            )));
        }
        Ok(d)
    }

    /// Renames a part everywhere in the draft. `false` (nothing changed) if `old` does not exist, or
    /// `new` is empty or taken.
    pub fn rename(&mut self, old: &str, new: &str) -> bool {
        let new = new.trim();
        if new.is_empty() || self.parts.iter().any(|p| p.name == new) {
            return false;
        }
        let Some(p) = self.parts.iter_mut().find(|p| p.name == old) else {
            return false;
        };
        p.name = new.to_string();
        let pins = self.joins.iter_mut().flatten().chain(&mut self.ground);
        for r in pins.chain(self.read_nets.iter_mut().flatten()) {
            if r.part == old {
                r.part = new.to_string();
            }
        }
        true
    }
}

/// Follows the wires of the photo between the parts of the draft. The coordinates of the draft
/// refer to [`SketchDraft::width`] × `height`, `image` may have another size.
pub fn trace_draft(image: &GrayImage, draft: &SketchDraft) -> Trace {
    let kx = image.width() as f32 / draft.width.max(1) as f32;
    let ky = image.height() as f32 / draft.height.max(1) as f32;
    let to = |r: &Rect| Rect::new(r.x0 * kx, r.y0 * ky, r.x1 * kx, r.y1 * ky);
    let parts: Vec<Rect> = draft.parts.iter().map(|p| to(&p.area)).collect();
    let texts: Vec<Rect> = draft.texts.iter().map(to).collect();
    let mut options = TraceOptions::default();
    options
        .crossings
        .extend(draft.crossings.iter().map(|c| CrossingChoice {
            at: Point::new(c.at.x * kx, c.at.y * ky),
            ..*c
        }));
    let mut t = jouleon_sketch::trace(image, &parts, &texts, &options);
    let back = |p: &mut Point| *p = Point::new(p.x / kx, p.y / ky);
    for n in &mut t.nets {
        n.contacts.iter_mut().for_each(|c| back(&mut c.at));
        n.lines.iter_mut().flatten().for_each(back);
    }
    t.crossings.iter_mut().for_each(|c| back(&mut c.at));
    for g in &mut t.gaps {
        back(&mut g.from);
        back(&mut g.to);
    }
    t
}

/// The place of a part before its pins are connected.
struct Placed {
    /// Pin table of the symbol; empty for an unknown part.
    defs: &'static [PinDef],
    /// Pin places, px.
    at: Vec<Point>,
    rotation: Rotation,
}

/// Kinds whose two ends are not the same.
fn directed(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::VoltageSource
            | SymbolKind::CurrentSource
            | SymbolKind::Diode
            | SymbolKind::Mosfet
            | SymbolKind::Igbt
    )
}

/// Kinds with a gate that may be drawn as a third wire.
fn gated(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Mosfet | SymbolKind::Igbt | SymbolKind::Switch
    )
}

/// The sides on which a two-pin part has its pins, from the places where wires meet it.
fn axis(area: &Rect, contacts: &[Point]) -> Option<Side> {
    let mut count = [0usize; 4];
    for c in contacts {
        count[Side::nearest(area, *c) as usize] += 1;
    }
    let both = |a: Side, b: Side| count[a as usize].min(count[b as usize]);
    let any = |a: Side, b: Side| count[a as usize] + count[b as usize];
    let vertical = (both(Side::Top, Side::Bottom), any(Side::Top, Side::Bottom));
    let level = (both(Side::Left, Side::Right), any(Side::Left, Side::Right));
    match vertical.cmp(&level) {
        std::cmp::Ordering::Greater => Some(Side::Top),
        std::cmp::Ordering::Less => Some(Side::Left),
        std::cmp::Ordering::Equal => None,
    }
}

/// Pin places of a transformer from the places where wires meet its box, per winding
/// [upper or left end, lower or right end]. Windings are listed left to right, on one side top to
/// bottom. A side with three wires is a winding with a centre tap (two windings). `None` if the
/// wires do not pair up.
fn windings(area: &Rect, contacts: &[Point]) -> Option<Vec<[Point; 2]>> {
    let mut on: [Vec<Point>; 4] = Default::default();
    for c in contacts {
        on[Side::nearest(area, *c) as usize].push(*c);
    }
    let [top, right, bottom, left] = &mut on;
    let mut out = Vec::new();
    if left.is_empty() && right.is_empty() {
        // Leads at the top and the bottom, windings side by side.
        if top.len() != bottom.len() || top.len() < 2 {
            return None;
        }
        top.sort_by(|a, b| a.x.total_cmp(&b.x));
        bottom.sort_by(|a, b| a.x.total_cmp(&b.x));
        out.extend(top.iter().zip(bottom.iter()).map(|(a, b)| [*a, *b]));
    } else {
        // Leads to the sides; one that leaves at the top or bottom belongs to its half.
        let middle = area.center().x;
        for p in top.iter().chain(bottom.iter()) {
            if p.x < middle {
                &mut *left
            } else {
                &mut *right
            }
            .push(*p);
        }
        for side in [left, right] {
            side.sort_by(|a, b| a.y.total_cmp(&b.y));
            match side.len() {
                2 => out.push([side[0], side[1]]),
                3 => out.extend([[side[0], side[1]], [side[1], side[2]]]),
                4 => out.extend([[side[0], side[1]], [side[2], side[3]]]),
                _ => return None,
            }
        }
    }
    (2..=4).contains(&out.len()).then_some(out)
}

/// Places the pins of `part`; `contacts` are the places where wires meet its box and `read` is the
/// number of windings the read nets name (0 if the wires decide). The second value names the
/// problem, if any.
fn place(part: &DraftPart, contacts: &[Point], read: usize) -> (Placed, Option<IssueCode>) {
    let area = part.area.ordered();
    let Some(kind) = part.kind else {
        let none = Placed {
            defs: &[],
            at: Vec::new(),
            rotation: Rotation::R0,
        };
        return (none, Some(IssueCode::UnknownPart));
    };
    let table = pin_offsets(kind);
    let mut problem = None;
    let (defs, rotation, auto): (&'static [PinDef], Rotation, Vec<Point>) = match kind {
        SymbolKind::Transformer => {
            let given = match part.pins.as_ref().map(Vec::len) {
                Some(n @ (4 | 6 | 8)) => n / 2,
                _ => read,
            };
            let found = windings(&area, contacts);
            let count = match (&found, given) {
                (_, 2..=4) => given,
                (Some(w), _) => w.len(),
                _ => part.dots_reversed.len().clamp(2, 4),
            };
            let defs = transformer_pin_offsets(count);
            if given == 0
                && (found.is_none()
                    || !matches!(part.dots_reversed.len(), 0) && part.dots_reversed.len() != count)
            {
                problem = Some(IssueCode::Windings);
            }
            let ends = found.unwrap_or_else(|| {
                // The corners as the symbol has them.
                let at = |d: &PinDef| in_box(&area, defs, GridPoint::new(d.x, d.y));
                defs.chunks(2).map(|w| [at(&w[0]), at(&w[1])]).collect()
            });
            let pins = ends
                .iter()
                .enumerate()
                .flat_map(|(k, [a, b])| {
                    if part.dots_reversed.get(k) == Some(&true) {
                        [*b, *a]
                    } else {
                        [*a, *b]
                    }
                })
                .collect();
            (defs, Rotation::R0, pins)
        }
        SymbolKind::Vcvs | SymbolKind::Vccs => {
            let r = part.first_pin.unwrap_or(Side::Top).rotation();
            (table, r, turned(&area, table, r))
        }
        SymbolKind::OpAmp => {
            if part.first_pin.is_none() && part.pins.is_none() {
                problem = Some(IssueCode::Polarity);
            }
            // The output of the unturned symbol points to the right.
            let r = match part.first_pin.unwrap_or(Side::Right) {
                Side::Right => Rotation::R0,
                Side::Bottom => Rotation::R90,
                Side::Left => Rotation::R180,
                Side::Top => Rotation::R270,
            };
            (table, r, turned(&area, table, r))
        }
        SymbolKind::Ground | SymbolKind::NetLabel | SymbolKind::Probe => {
            let at = contacts.first().copied().unwrap_or(area.center());
            (table, Rotation::R0, vec![at])
        }
        _ => {
            let seen = axis(&area, contacts);
            let shape = if area.width() > area.height() {
                Side::Left
            } else {
                Side::Top
            };
            let same_axis = |a: Side, b: Side| a == b || a == b.opposite();
            let first = match (part.first_pin, seen) {
                (Some(f), Some(s)) if !same_axis(f, s) => {
                    // The recogniser and the wires disagree.
                    if directed(kind) {
                        problem = Some(IssueCode::Polarity);
                    }
                    s
                }
                (Some(f), _) => f,
                (None, s) => {
                    if directed(kind) {
                        problem = Some(IssueCode::Polarity);
                    }
                    s.unwrap_or(shape)
                }
            };
            let at = vec![first.middle(&area), first.opposite().middle(&area)];
            (table, first.rotation(), at)
        }
    };
    let (at, rotation) = match &part.pins {
        Some(p) if p.len() == defs.len() => {
            let r = if defs.len() == 2 {
                problem = None;
                Side::nearest(&area, p[0]).rotation()
            } else {
                rotation
            };
            (p.clone(), r)
        }
        _ => (auto, rotation),
    };
    (Placed { defs, at, rotation }, problem)
}

/// A grid offset of a symbol with the pins `defs`, stretched over the box.
fn in_box(area: &Rect, defs: &[PinDef], p: GridPoint) -> Point {
    let half = |v: fn(&PinDef) -> i32| defs.iter().map(|d| v(d).abs()).max().unwrap_or(1).max(1);
    let (hx, hy) = (half(|d| d.x), half(|d| d.y));
    let c = area.center();
    Point::new(
        c.x + p.x as f32 / hx as f32 * area.width() / 2.0,
        c.y + p.y as f32 / hy as f32 * area.height() / 2.0,
    )
}

/// Pins of a turned symbol in the box.
fn turned(area: &Rect, defs: &'static [PinDef], r: Rotation) -> Vec<Point> {
    let t: Vec<PinDef> = defs
        .iter()
        .map(|d| {
            let p = transform(GridPoint::new(d.x, d.y), r, false);
            PinDef {
                x: p.x,
                y: p.y,
                ..*d
            }
        })
        .collect();
    t.iter()
        .map(|d| in_box(area, &t, GridPoint::new(d.x, d.y)))
        .collect()
}

/// Distributes the wires at a part to its pins: per contact the pin, `None` for a wire that
/// belongs to no pin. A centre tap is one contact with two pins, listed at the end.
fn assign(part: &DraftPart, placed: &Placed, contacts: &[Point]) -> Vec<(usize, Option<usize>)> {
    let nearest = |c: &Point| {
        (0..placed.at.len()).min_by(|a, b| {
            placed.at[*a]
                .distance(*c)
                .total_cmp(&placed.at[*b].distance(*c))
        })
    };
    if placed.defs.len() != 2 {
        let mut out: Vec<(usize, Option<usize>)> =
            contacts.iter().map(nearest).enumerate().collect();
        for (j, pin) in placed.at.iter().enumerate() {
            let same = |i: &usize| contacts[*i].distance(*pin) < 0.5;
            if out.iter().all(|(_, p)| *p != Some(j)) {
                let tap = (0..contacts.len()).find(same);
                out.extend(tap.map(|i| (i, Some(j))));
            }
        }
        return out;
    }
    let area = part.area.ordered();
    let side = |p: Point| Side::nearest(&area, p);
    let pins = [side(placed.at[0]), side(placed.at[1])];
    let mut out: Vec<Option<usize>> = contacts
        .iter()
        .map(|c| pins.iter().position(|s| *s == side(*c)))
        .collect();
    // A pin without a wire on its own side takes the nearest one of its half beside it.
    for (k, pin) in placed.at.iter().enumerate() {
        if out.contains(&Some(k)) {
            continue;
        }
        let best = (0..contacts.len())
            .filter(|i| out[*i].is_none() && nearest(&contacts[*i]) == Some(k))
            .min_by(|a, b| {
                let d = |i: usize| pin.distance(contacts[i]);
                d(*a).total_cmp(&d(*b))
            });
        if let Some(i) = best {
            out[i] = Some(k);
        }
    }
    out.into_iter().enumerate().collect()
}

/// Disjoint sets of pins.
struct Sets(Vec<usize>);

impl Sets {
    fn find(&mut self, i: usize) -> usize {
        let mut r = i;
        while self.0[r] != r {
            r = self.0[r];
        }
        self.0[i] = r;
        r
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        self.0[a.max(b)] = a.min(b);
    }
}

/// Default parameters of a symbol where the photo gives none: the starting values of the
/// editor. `None` for a kind that is not drawn (`windings` only matters for a transformer).
fn default_data(kind: SymbolKind, windings: usize) -> Option<SymbolData> {
    let gate = Pwm::new(100e3, 0.5);
    Some(match kind {
        SymbolKind::Resistor => SymbolData::Resistor { r: 1e3 },
        SymbolKind::Capacitor => SymbolData::Capacitor { c: 1e-6, v0: 0.0 },
        SymbolKind::Inductor => SymbolData::Inductor { l: 10e-6, i0: 0.0 },
        SymbolKind::VoltageSource => SymbolData::VoltageSource {
            waveform: Waveform::Dc { value: 10.0 },
        },
        SymbolKind::CurrentSource => SymbolData::CurrentSource {
            waveform: Waveform::Dc { value: 1.0 },
        },
        SymbolKind::Switch => SymbolData::Switch {
            r_on: 0.01,
            r_off: 1e6,
            gate,
        },
        SymbolKind::Diode => SymbolData::Diode {
            r_on: 0.01,
            r_off: 1e6,
            v_f0: 0.7,
        },
        SymbolKind::Mosfet => SymbolData::Mosfet {
            r_on: 0.01,
            r_off: 1e6,
            gate,
            body_diode: None,
            synchronous_rectifier: false,
        },
        SymbolKind::Igbt => SymbolData::Igbt {
            r_on: 0.01,
            r_off: 1e6,
            v_ce0: 1.0,
            gate,
            diode: None,
        },
        SymbolKind::Transformer => SymbolData::Transformer {
            l_m: 1e-3,
            windings: vec![
                SymbolWinding {
                    turns: 10.0,
                    r: 0.01,
                    l_leak: 1e-6,
                    i0: 0.0,
                };
                windings
            ],
            core: None,
        },
        SymbolKind::Vcvs => SymbolData::Vcvs { gain: 10.0 },
        SymbolKind::Vccs => SymbolData::Vccs { gm: 1e-3 },
        SymbolKind::OpAmp => SymbolData::OpAmp { model: None },
        SymbolKind::Ground => SymbolData::Ground,
        SymbolKind::NetLabel => SymbolData::NetLabel { net: String::new() },
        SymbolKind::Probe => SymbolData::Probe,
    })
}

/// The symbol of `part` with the value from the photo or the user, and where it comes from.
fn data_of(
    part: &DraftPart,
    kind: SymbolKind,
    pins: usize,
) -> (Option<SymbolData>, Option<f64>, Option<ValueSource>) {
    let mut data = default_data(kind, pins / 2);
    let text = part.text.as_deref().unwrap_or_default().trim();
    if let Some(SymbolData::NetLabel { net }) = &mut data {
        *net = if text.is_empty() { &part.name } else { text }.to_string();
        return (data, None, None);
    }
    if let Some(SymbolData::Transformer { windings, .. }) = &mut data {
        let turns = parse_turns(text).filter(|t| t.len() == windings.len());
        let source = if let Some(t) = turns {
            windings.iter_mut().zip(t).for_each(|(w, n)| w.turns = n);
            ValueSource::Read
        } else {
            ValueSource::Default
        };
        return (data, None, Some(source));
    }
    if hand_value_unit(kind).is_none() {
        let device = !matches!(kind, SymbolKind::Ground | SymbolKind::Probe);
        return (data, None, device.then_some(ValueSource::Default));
    }
    let usable = |v: &f64| {
        v.is_finite()
            && (*v > 0.0 || matches!(kind, SymbolKind::VoltageSource | SymbolKind::CurrentSource))
    };
    let read = || parse_hand_value(kind, text).map(|v| (v, ValueSource::Read));
    let given = part
        .value
        .filter(usable)
        .map(|v| (v, ValueSource::Entered))
        .or_else(read);
    let mut source = ValueSource::Default;
    let mut value = None;
    let slot = match data.as_mut() {
        Some(SymbolData::Resistor { r }) => Some(r),
        Some(SymbolData::Capacitor { c, .. }) => Some(c),
        Some(SymbolData::Inductor { l, .. }) => Some(l),
        Some(
            SymbolData::VoltageSource {
                waveform: Waveform::Dc { value },
            }
            | SymbolData::CurrentSource {
                waveform: Waveform::Dc { value },
            },
        ) => Some(value),
        _ => None,
    };
    if let Some(slot) = slot {
        if let Some((v, s)) = given {
            *slot = v;
            source = s;
        }
        value = Some(*slot);
    }
    (data, value, Some(source))
}

/// A value nobody writes in a circuit of power electronics; usually the prefix was not read.
fn unlikely(kind: SymbolKind, v: f64) -> bool {
    match kind {
        SymbolKind::Resistor => v >= 1e9,
        SymbolKind::Capacitor => v >= 0.1,
        SymbolKind::Inductor => v >= 10.0,
        _ => false,
    }
}

/// Joins the parts of the draft with the wires of the photo and lists every open question.
///
/// `trace` is the result of [`trace_draft`] for this draft; `None` when no photo is at hand
/// (a tool call): then [`SketchDraft::read_nets`] are the connections. Every draft gives a review;
/// what cannot be used is an issue.
pub fn review(draft: &SketchDraft, trace: Option<&Trace>) -> SketchReview {
    let n = draft.parts.len();
    let mut issues: Vec<SketchIssue> = Vec::new();
    let contacts: Vec<Vec<(usize, Point)>> = {
        let mut c = vec![Vec::new(); n];
        for (k, net) in trace.iter().flat_map(|t| t.nets.iter().enumerate()) {
            for x in &net.contacts {
                if let Some(list) = c.get_mut(x.part) {
                    list.push((k, x.at));
                }
            }
        }
        c
    };
    let issue = |code: IssueCode, level, what: &str, message: String| SketchIssue {
        key: format!(
            "{}:{what}",
            serde_json::to_value(code)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default()
        ),
        code,
        level,
        message,
        part: None,
        at: None,
        join: None,
        ground: None,
    };
    let at_part = |i: SketchIssue, p: &DraftPart| SketchIssue {
        part: Some(p.name.clone()),
        at: i.at.or(Some(p.area.center())),
        ..i
    };

    // --- Names.
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for p in &draft.parts {
        if p.name.trim().is_empty() || !names.insert(&p.name) {
            issues.push(at_part(
                issue(
                    IssueCode::PartName,
                    IssueLevel::Question,
                    &p.name,
                    format!("The part name \"{}\" is empty or used twice", p.name),
                ),
                p,
            ));
        }
    }

    // --- Doubts of the recogniser; a value entered by the user settles them.
    for p in &draft.parts {
        if p.kind.is_some() && p.value.is_none() && p.confidence.is_some_and(|c| c < SURE) {
            issues.push(at_part(
                issue(
                    IssueCode::Unsure,
                    IssueLevel::Check,
                    &p.name,
                    format!("{} was not read clearly: compare symbol and value", p.name),
                ),
                p,
            ));
        }
    }

    // --- Pins.
    let mut placed = Vec::with_capacity(n);
    for (p, c) in draft.parts.iter().zip(&contacts) {
        let points: Vec<Point> = c.iter().map(|x| x.1).collect();
        // Without a photo the read nets tell how many windings there are.
        let read = match (trace, p.kind) {
            (None, Some(SymbolKind::Transformer)) => draft
                .read_nets
                .iter()
                .flatten()
                .filter(|r| r.part == p.name)
                .filter_map(|r| r.pin.get(1..)?.parse::<usize>().ok())
                .max()
                .map_or(0, |n| n.clamp(2, 4)),
            _ => 0,
        };
        let (mut q, problem) = place(p, &points, read);
        if draft.parts.iter().filter(|o| o.name == p.name).count() > 1 || p.name.trim().is_empty() {
            q.defs = &[];
        }
        let what = match problem {
            Some(IssueCode::UnknownPart) => Some(format!(
                "{} ({}) is not a part Jouleon knows; it is left out",
                p.name,
                p.label.as_deref().unwrap_or("unknown symbol")
            )),
            // Without wires the direction says nothing yet.
            Some(IssueCode::Polarity) => Some(match p.kind {
                Some(SymbolKind::Diode) => {
                    format!("{}: which end is the cathode (the bar)?", p.name)
                }
                Some(SymbolKind::Mosfet) => format!("{}: which end is the drain?", p.name),
                Some(SymbolKind::Igbt) => format!("{}: which end is the collector?", p.name),
                Some(SymbolKind::CurrentSource) => {
                    format!("{}: in which direction does the current flow?", p.name)
                }
                Some(SymbolKind::OpAmp) => {
                    format!("{}: on which side is the output?", p.name)
                }
                _ => format!("{}: which end is plus?", p.name),
            }),
            Some(IssueCode::Windings) => Some(format!(
                "{}: the wires do not pair up to windings; check the pins",
                p.name
            )),
            _ => None,
        };
        if p.kind == Some(SymbolKind::Transformer) && p.dots_reversed.is_empty() && p.pins.is_none()
        {
            issues.push(at_part(
                issue(
                    IssueCode::Polarity,
                    IssueLevel::Check,
                    &p.name,
                    format!(
                        "{}: no dots were read; all windings are taken as dotted at the top",
                        p.name
                    ),
                ),
                p,
            ));
        }
        if let Some(given) = p.pins.as_ref().map(Vec::len) {
            if !q.defs.is_empty() && given != q.defs.len() {
                issues.push(at_part(
                    issue(
                        IssueCode::DraftEntry,
                        IssueLevel::Check,
                        &p.name,
                        format!(
                            "{}: {given} pin places are given, the symbol has {}; they are not used",
                            p.name,
                            q.defs.len()
                        ),
                    ),
                    p,
                ));
            }
        }
        if let (Some(code), Some(m)) = (problem, what) {
            issues.push(at_part(issue(code, IssueLevel::Question, &p.name, m), p));
        }
        placed.push(q);
    }

    // --- Numbers of all pins and the nets of the trace.
    let mut first = Vec::with_capacity(n);
    let mut total = 0;
    for q in &placed {
        first.push(total);
        total += q.defs.len();
    }
    let pin_ref = |i: usize, j: usize| PinRef {
        part: draft.parts[i].name.clone(),
        pin: placed[i].defs[j].name.to_string(),
    };
    let find_pin = |r: &PinRef| {
        let i = draft.parts.iter().position(|p| p.name == r.part)?;
        let j = placed[i].defs.iter().position(|d| d.name == r.pin)?;
        Some((i, j))
    };
    let mut sets = Sets((0..total).collect());
    let traced = trace.map_or(0, |t| t.nets.len());
    // Per traced net the pins it meets.
    let mut on_net: Vec<Vec<(usize, usize)>> = vec![Vec::new(); traced];
    let mut side: Vec<(usize, usize, Point)> = Vec::new();
    for i in 0..n {
        if placed[i].defs.is_empty() {
            continue;
        }
        let points: Vec<Point> = contacts[i].iter().map(|x| x.1).collect();
        let pins = assign(&draft.parts[i], &placed[i], &points);
        for (c, pin) in pins {
            let (net, at) = &contacts[i][c];
            match pin {
                Some(j) => on_net[*net].push((i, j)),
                None => side.push((i, *net, *at)),
            }
        }
    }
    for pins in &on_net {
        for w in pins.windows(2) {
            sets.join(first[w[0].0] + w[0].1, first[w[1].0] + w[1].1);
        }
    }
    if trace.is_none() {
        for net in &draft.read_nets {
            let pins: Vec<usize> = net
                .iter()
                .filter_map(find_pin)
                .map(|(i, j)| first[i] + j)
                .collect();
            pins.windows(2).for_each(|w| sets.join(w[0], w[1]));
        }
        issues.push(issue(
            IssueCode::Unchecked,
            IssueLevel::Check,
            "nets",
            "The connections were read by the assistant and not checked against the photo"
                .to_string(),
        ));
    }
    // Entries that name a pin of a known part wrongly, or no part at all.
    let refs = draft.joins.iter().flatten().chain(&draft.ground);
    let lost: BTreeSet<String> = refs
        .chain(draft.read_nets.iter().flatten())
        .filter(|r| {
            let part = draft.parts.iter().position(|p| p.name == r.part);
            find_pin(r).is_none() && part.is_none_or(|i| !placed[i].defs.is_empty())
        })
        .map(PinRef::to_string)
        .collect();
    if !lost.is_empty() {
        let list: Vec<&str> = lost.iter().take(10).map(String::as_str).collect();
        issues.push(issue(
            IssueCode::DraftEntry,
            IssueLevel::Check,
            "pins",
            format!(
                "The draft names pins that do not exist: {}",
                list.join(", ")
            ),
        ));
    }
    // What holds besides the wires: the user's joins, equal names.
    let mut same: Vec<(usize, usize)> = Vec::new();
    for [a, b] in &draft.joins {
        if let (Some(a), Some(b)) = (find_pin(a), find_pin(b)) {
            same.push((first[a.0] + a.1, first[b.0] + b.1));
        }
    }
    // Ground symbols and labels of the same name are one net.
    let mut named: BTreeMap<String, usize> = BTreeMap::new();
    for (i, p) in draft.parts.iter().enumerate() {
        if placed[i].defs.is_empty() {
            continue;
        }
        let name = match p.kind {
            Some(SymbolKind::Ground) => "0".to_string(),
            Some(SymbolKind::NetLabel) => match data_of(p, SymbolKind::NetLabel, 1).0 {
                Some(SymbolData::NetLabel { net }) if net == "0" => net,
                Some(SymbolData::NetLabel { net }) if net.eq_ignore_ascii_case("gnd") => "0".into(),
                Some(SymbolData::NetLabel { net }) => net,
                _ => continue,
            },
            _ => continue,
        };
        match named.get(&name) {
            Some(o) => same.push((*o, first[i])),
            None => {
                named.insert(name, first[i]);
            }
        }
    }

    if let Some((i, j)) = draft.ground.as_ref().and_then(find_pin) {
        match named.get("0") {
            Some(o) => same.push((*o, first[i] + j)),
            None => {
                named.insert("0".into(), first[i] + j);
            }
        }
    }

    same.iter().for_each(|(a, b)| sets.join(*a, *b));

    // --- Nets.
    let mut members: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    for i in 0..n {
        for j in 0..placed[i].defs.len() {
            let root = sets.find(first[i] + j);
            members.entry(root).or_default().push((i, j));
        }
    }
    let mut name_of: BTreeMap<usize, String> = BTreeMap::new();
    // Ground wins over a label on the same net.
    let ground = named.get_key_value("0");
    for (name, pin) in ground.into_iter().chain(&named) {
        let root = sets.find(*pin);
        name_of.entry(root).or_insert_with(|| name.clone());
    }
    let mut net_of: BTreeMap<usize, usize> = BTreeMap::new();
    let mut nets: Vec<ReviewNet> = Vec::new();
    let mut number = 0;
    for (root, pins) in &members {
        if pins.len() < 2 && !name_of.contains_key(root) {
            continue;
        }
        let name = name_of.get(root).cloned().unwrap_or_else(|| loop {
            number += 1;
            let name = format!("n{number}");
            if !named.contains_key(&name) {
                break name;
            }
        });
        net_of.insert(*root, nets.len());
        nets.push(ReviewNet {
            name,
            pins: pins.iter().map(|(i, j)| pin_ref(*i, *j)).collect(),
            lines: Vec::new(),
        });
    }
    if let Some(t) = trace {
        for (k, pins) in on_net.iter().enumerate() {
            if let Some((i, j)) = pins.first() {
                if let Some(x) = net_of.get(&sets.find(first[*i] + j)) {
                    nets[*x].lines.extend(t.nets[k].lines.iter().cloned());
                }
            }
        }
    }

    // --- Questions about connections.
    let read_partner = |sets: &mut Sets, i: usize, j: usize| {
        let me = pin_ref(i, j);
        let net = draft.read_nets.iter().find(|n| n.contains(&me))?;
        net.iter().filter(|r| **r != me).find_map(|r| {
            let (a, b) = find_pin(r)?;
            (sets.find(first[a] + b) != sets.find(first[i] + j)).then(|| r.clone())
        })
    };
    let mut open: BTreeSet<(usize, usize)> = BTreeSet::new();
    for pins in members.values() {
        let [(i, j)] = pins[..] else { continue };
        let p = &draft.parts[i];
        let lonely = !matches!(p.kind, Some(SymbolKind::NetLabel | SymbolKind::Probe));
        if lonely {
            open.insert((i, j));
        }
    }
    let mut gap_of: BTreeMap<(usize, usize), [PinRef; 2]> = BTreeMap::new();
    for g in trace.iter().flat_map(|t| &t.gaps) {
        let Some(&(i, j)) = on_net.get(g.net).and_then(|p| p.first()) else {
            continue;
        };
        let other = match g.target {
            GapTo::Net(k) => on_net.get(k).and_then(|p| p.first()).copied(),
            GapTo::Part(k) if k < n && !placed[k].defs.is_empty() => {
                // The free pin nearest to the gap, else the nearest one.
                (0..placed[k].defs.len())
                    .min_by(|a, b| {
                        let d =
                            |j: usize| (!open.contains(&(k, j)), placed[k].at[j].distance(g.to));
                        let (a, b) = (d(*a), d(*b));
                        a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
                    })
                    .map(|j| (k, j))
            }
            _ => None,
        };
        let Some((k, l)) = other else { continue };
        if (k, l) == (i, j) || sets.find(first[i] + j) == sets.find(first[k] + l) {
            continue;
        }
        let join = [pin_ref(i, j), pin_ref(k, l)];
        gap_of.entry((i, j)).or_insert_with(|| join.clone());
        gap_of.entry((k, l)).or_insert_with(|| join.clone());
        let mut x = issue(
            IssueCode::Gap,
            IssueLevel::Question,
            &format!("{}/{}", join[0], join[1]),
            format!("The wire from {} stops just before {}", join[0], join[1]),
        );
        x.at = Some(Point::new(
            (g.from.x + g.to.x) / 2.0,
            (g.from.y + g.to.y) / 2.0,
        ));
        x.join = Some(join);
        if !issues.iter().any(|o| o.key == x.key) {
            issues.push(x);
        }
    }
    for &(i, j) in &open {
        // The gap says the same with a place.
        if gap_of.contains_key(&(i, j)) {
            continue;
        }
        let p = &draft.parts[i];
        let me = pin_ref(i, j);
        let mut partner = read_partner(&mut sets, i, j);
        if p.kind == Some(SymbolKind::OpAmp) && me.pin == "ref" {
            // Nobody draws it: usually ground.
            partner = named.get("0").and_then(|_| {
                let g = |p: &DraftPart| p.kind == Some(SymbolKind::Ground);
                let k = draft.parts.iter().position(g)?;
                (!placed[k].defs.is_empty()).then(|| pin_ref(k, 0))
            });
        }
        let mut x = issue(
            IssueCode::OpenPin,
            IssueLevel::Question,
            &me.to_string(),
            match &partner {
                Some(o) => format!("{me} is connected to nothing; perhaps it belongs to {o}"),
                None => format!("{me} is connected to nothing"),
            },
        );
        x.at = placed[i].at.get(j).copied();
        x.join = partner.map(|o| [me, o]);
        issues.push(at_part(x, p));
    }
    for (i, p) in draft.parts.iter().enumerate() {
        let count = placed[i].defs.len();
        let windings = p.kind == Some(SymbolKind::Transformer);
        if count != 2 && !windings {
            continue;
        }
        for w in 0..count / 2 {
            let a = first[i] + 2 * w;
            if sets.find(a) != sets.find(a + 1) {
                continue;
            }
            let what = if windings {
                format!("{} winding {}", p.name, w + 1)
            } else {
                p.name.clone()
            };
            issues.push(at_part(
                issue(
                    IssueCode::ShortedPart,
                    IssueLevel::Question,
                    &what,
                    format!("Both ends of {what} are on the same wire"),
                ),
                p,
            ));
        }
    }
    for (i, net, at) in side {
        let p = &draft.parts[i];
        let own = |sets: &mut Sets, j: usize| {
            on_net[net]
                .first()
                .is_some_and(|(a, b)| sets.find(first[*a] + b) == sets.find(first[i] + j))
        };
        if own(&mut sets, 0) || own(&mut sets, 1) {
            continue;
        }
        let x = if p.kind.is_some_and(gated) {
            issue(
                IssueCode::GateWire,
                IssueLevel::Info,
                &p.name,
                format!(
                    "The gate wire of {} is left out; the gate signal is a parameter",
                    p.name
                ),
            )
        } else {
            issue(
                IssueCode::SideContact,
                IssueLevel::Check,
                &p.name,
                format!(
                    "A wire touches {} away from its ends and is left out",
                    p.name
                ),
            )
        };
        if !issues.iter().any(|o| o.key == x.key) {
            issues.push(at_part(SketchIssue { at: Some(at), ..x }, p));
        }
    }
    if let Some(t) = trace {
        for c in t.crossings.iter().filter(|c| !c.decided) {
            // Tenths of a percent of the page, stable against small changes.
            let place = |v: f32, len: u32| (v / len.max(1) as f32 * 200.0).round() as i32;
            let mut x = issue(
                IssueCode::Crossing,
                IssueLevel::Check,
                &format!(
                    "{}/{}",
                    place(c.at.x, draft.width),
                    place(c.at.y, draft.height)
                ),
                if c.connected {
                    "Wires meet here and are taken as connected".to_string()
                } else {
                    "Two wires cross here without a dot and are taken as not connected".to_string()
                },
            );
            x.at = Some(c.at);
            issues.push(x);
        }
        if t.pattern_left {
            issues.push(issue(
                IssueCode::PaperPattern,
                IssueLevel::Question,
                "page",
                "The squares of the paper are as dark as the drawing; the connections are not \
                 reliable. Use a darker pen or plain paper"
                    .to_string(),
            ));
        } else if t.printed_paper {
            issues.push(issue(
                IssueCode::PaperPattern,
                IssueLevel::Check,
                "page",
                "Squared or lined paper: thin strokes may be missing".to_string(),
            ));
        }
        if t.small {
            issues.push(issue(
                IssueCode::SmallPhoto,
                IssueLevel::Check,
                "page",
                format!(
                    "The photo is small (under {} px): wires close to each other may be taken as \
                     connected. Take a larger photo or compare every net",
                    jouleon_sketch::SMALL_SIDE
                ),
            ));
        }
        for net in t.nets.iter().filter(|n| n.touching) {
            let [a, b] = net.contacts[..] else { continue };
            let (Some(p), Some(q)) = (draft.parts.get(a.part), draft.parts.get(b.part)) else {
                continue;
            };
            let mut x = issue(
                IssueCode::TouchingParts,
                IssueLevel::Check,
                &format!("{}/{}", p.name, q.name),
                format!("{} and {} touch and are taken as connected", p.name, q.name),
            );
            x.at = Some(a.at);
            issues.push(x);
        }
        // Where a wire connects what the recogniser read as two nets.
        let mut read = Sets((0..total).collect());
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        for net in &draft.read_nets {
            let pins: Vec<usize> = net
                .iter()
                .filter_map(find_pin)
                .map(|(i, j)| first[i] + j)
                .collect();
            pins.windows(2).for_each(|w| read.join(w[0], w[1]));
            // A pin alone says nothing.
            if pins.len() > 1 {
                seen.extend(pins);
            }
        }
        same.iter().for_each(|(a, b)| read.join(*a, *b));
        for pins in members.values() {
            let mut of: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
            for (i, j) in pins {
                if seen.contains(&(first[*i] + j)) {
                    of.entry(read.find(first[*i] + j)).or_insert((*i, *j));
                }
            }
            let mut found = of.into_values();
            let Some(a) = found.next() else { continue };
            for b in found {
                let (x, y) = (pin_ref(a.0, a.1), pin_ref(b.0, b.1));
                let mut i = issue(
                    IssueCode::NetsDiffer,
                    IssueLevel::Check,
                    &format!("{x}={y}"),
                    format!(
                        "The wires in the photo connect {x} with {y}, the recognition does not"
                    ),
                );
                i.at = placed[b.0].at.get(b.1).copied();
                issues.push(i);
            }
        }
        // Where the recogniser saw a connection the wires do not show.
        for net in &draft.read_nets {
            let pins: Vec<(usize, usize)> = net.iter().filter_map(find_pin).collect();
            let Some(&(i, j)) = pins.first() else {
                continue;
            };
            let root = sets.find(first[i] + j);
            for &(a, b) in &pins[1..] {
                let settled = [(i, j), (a, b)]
                    .iter()
                    .any(|p| open.contains(p) || gap_of.contains_key(p));
                if sets.find(first[a] + b) != root && !settled {
                    let join = [pin_ref(i, j), pin_ref(a, b)];
                    let mut x = issue(
                        IssueCode::NetsDiffer,
                        IssueLevel::Check,
                        &format!("{}/{}", join[0], join[1]),
                        format!(
                            "The recognition connects {} with {}, the wires in the photo do not",
                            join[0], join[1]
                        ),
                    );
                    x.at = placed[a].at.get(b).copied();
                    x.join = Some(join);
                    issues.push(x);
                    break;
                }
            }
        }
    }

    // --- Values.
    let mut parts = Vec::with_capacity(n);
    let mut starting: Vec<String> = Vec::new();
    let labels = draft
        .parts
        .iter()
        .filter(|p| p.kind == Some(SymbolKind::NetLabel));
    let terminals = labels.count();
    for (i, p) in draft.parts.iter().enumerate() {
        let q = &placed[i];
        let usable = p.kind.filter(|_| !q.defs.is_empty());
        let (data, value, source) = match usable {
            Some(k) => data_of(p, k, q.defs.len()),
            None => (None, None, None),
        };
        let text = p.text.as_deref().unwrap_or_default().trim();
        let transformer = usable == Some(SymbolKind::Transformer);
        if transformer {
            starting.push(format!("{} (inductances)", p.name));
        } else if source == Some(ValueSource::Default) && value.is_none() {
            starting.push(match text {
                "" => p.name.clone(),
                t if t == p.name => p.name.clone(),
                t => format!("{} ({t})", p.name),
            });
        }
        if let (Some(v), Some(ValueSource::Read), Some(k)) = (value, source, usable) {
            if unlikely(k, v) {
                let unit = hand_value_unit(k).unwrap_or_default();
                let m = format!(
                    "{}: \"{text}\" was read as {v} {unit}; is a prefix missing?",
                    p.name
                );
                issues.push(at_part(
                    issue(IssueCode::ValueUnlikely, IssueLevel::Check, &p.name, m),
                    p,
                ));
            }
        }
        // Two of them are one net only if they are called the same.
        if p.kind == Some(SymbolKind::NetLabel) && text.is_empty() && terminals > 1 {
            issues.push(at_part(
                issue(
                    IssueCode::ValueMissing,
                    IssueLevel::Check,
                    &p.name,
                    format!(
                        "{}: no name was read at this terminal; terminals of one name are connected",
                        p.name
                    ),
                ),
                p,
            ));
        }
        if source == Some(ValueSource::Default) && (value.is_some() || transformer) {
            let what = if p.kind == Some(SymbolKind::Transformer) {
                "turns ratio"
            } else {
                "value"
            };
            // The name of the part or a word (`Resistor`) next to it is no value.
            let word = text == p.name || !text.contains(|c: char| c.is_ascii_digit());
            let x = if word {
                issue(
                    IssueCode::ValueMissing,
                    IssueLevel::Check,
                    &p.name,
                    format!("{} has no {what}; a starting value is used", p.name),
                )
            } else {
                issue(
                    IssueCode::ValueUnreadable,
                    IssueLevel::Check,
                    &p.name,
                    format!("{}: \"{text}\" is not a readable {what}", p.name),
                )
            };
            issues.push(at_part(x, p));
        }
        parts.push(ReviewPart {
            name: p.name.clone(),
            kind: usable,
            area: p.area.ordered(),
            rotation: q.rotation,
            pins: q
                .defs
                .iter()
                .zip(&q.at)
                .enumerate()
                .map(|(j, (d, at))| ReviewPin {
                    name: d.name.to_string(),
                    at: *at,
                    net: net_of.get(&sets.find(first[i] + j)).copied(),
                })
                .collect(),
            value,
            unit: usable.and_then(hand_value_unit).map(String::from),
            value_source: source,
            dots_known: transformer && (!p.dots_reversed.is_empty() || p.pins.is_some()),
            data,
        });
    }
    if !starting.is_empty() {
        issues.push(issue(
            IssueCode::StartingParameters,
            IssueLevel::Info,
            "page",
            format!("Starting parameters are used for {}", starting.join(", ")),
        ));
    }
    if !named.contains_key("0") && parts.iter().any(|p| p.kind.is_some_and(|k| k.is_element())) {
        let mut x = issue(
            IssueCode::NoGround,
            IssueLevel::Check,
            "page",
            "No ground is drawn; the simulation needs one as its reference".to_string(),
        );
        // Usually the minus of the source.
        x.ground = draft
            .parts
            .iter()
            .position(|p| p.kind == Some(SymbolKind::VoltageSource))
            .filter(|i| placed[*i].defs.len() == 2)
            .map(|i| pin_ref(i, 1));
        issues.push(x);
    }

    issues.retain(|i| !draft.accepted.contains(&i.key));
    issues.sort_by_key(|i| (i.level, i.code));
    SketchReview {
        parts,
        nets,
        issues,
    }
}

impl SketchReview {
    /// Draws the parts and nets as a schematic, laid out like the photo. Unknown parts are left
    /// out. The nets of the result are always those of the review: a wire that finds no way is
    /// replaced by net labels.
    pub fn to_schematic(&self, title: &str) -> Schematic {
        layout::draw(self, title)
    }

    /// True if this parameter of the part is only a starting value, not read or entered: for
    /// [`crate::recognise_templates`]. Gate signals and the inductances of a transformer are
    /// never read.
    pub fn assumed(&self, part: &str, parameter: SymbolParameter) -> bool {
        let Some(p) = self.parts.iter().find(|p| p.name == part) else {
            return false;
        };
        match parameter {
            SymbolParameter::Value | SymbolParameter::Turns => {
                p.value_source == Some(ValueSource::Default)
            }
            SymbolParameter::Dots => !p.dots_known,
            SymbolParameter::Gate
            | SymbolParameter::MagnetizingInductance
            | SymbolParameter::LeakageInductance => true,
        }
    }

    /// Issues that should be answered before the circuit is taken over.
    pub fn questions(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.level == IssueLevel::Question)
            .count()
    }
}
