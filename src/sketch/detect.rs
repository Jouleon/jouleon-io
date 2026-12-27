//! The parts of a photo found on the device (`jouleon-sketch-parts`, jouleon/jouleon#409), as a
//! [`SketchDraft`]. What the network is not sure of stays open and becomes a question in
//! [`super::review`]; writing is covered but not read.

use std::collections::BTreeMap;

use jouleon_sketch_parts::{Detector, Edge, FoundPart, PartClass};

use super::{DraftPart, GrayImage, Side, SketchDraft, MAX_ENTRIES, MAX_PARTS};
use crate::schematic::SymbolKind;

/// Lowest score of a wire end. Below it most are none, and a missed one does no harm: its wire just
/// ends. A missed part joins the wires on both sides of it, so parts are taken from the lowest
/// score of the recogniser on, and the doubtful ones are asked.
const LEAST_TERMINAL: f32 = 0.4;

/// Share from which the side of the first pin is taken; below it the user is asked.
const SURE_SIDE: f32 = 0.8;

/// Kind of a class; `None` for symbols Jouleon has no part for.
fn kind(class: PartClass) -> Option<SymbolKind> {
    Some(match class {
        PartClass::Resistor => SymbolKind::Resistor,
        PartClass::Capacitor => SymbolKind::Capacitor,
        PartClass::Inductor => SymbolKind::Inductor,
        PartClass::Diode => SymbolKind::Diode,
        PartClass::VoltageSource => SymbolKind::VoltageSource,
        PartClass::CurrentSource => SymbolKind::CurrentSource,
        PartClass::Switch => SymbolKind::Switch,
        PartClass::Mosfet => SymbolKind::Mosfet,
        PartClass::Igbt => SymbolKind::Igbt,
        PartClass::Transformer => SymbolKind::Transformer,
        PartClass::OpAmp => SymbolKind::OpAmp,
        PartClass::Ground => SymbolKind::Ground,
        PartClass::Terminal => SymbolKind::NetLabel,
        _ => return None,
    })
}

/// Name prefix, the SPICE letters of the schematic editor.
fn prefix(class: PartClass) -> &'static str {
    match class {
        PartClass::Resistor => "R",
        PartClass::Capacitor => "C",
        PartClass::Inductor => "L",
        PartClass::Diode => "D",
        PartClass::VoltageSource => "V",
        PartClass::CurrentSource => "I",
        PartClass::Switch => "S",
        PartClass::Mosfet => "M",
        PartClass::Igbt => "Q",
        PartClass::Transformer => "T",
        PartClass::OpAmp => "U",
        PartClass::Ground => "GND",
        PartClass::Terminal => "N",
        _ => "X",
    }
}

/// Probability that a part is there and of this kind, from its score and that of the next best
/// kind: a logistic fit to the held-out photos of `jouleon-sketch-parts/training`. Fitted on one half
/// of them it agrees with the other half within about 0.1.
fn confidence(f: &FoundPart) -> f64 {
    let logit = |v: f32| (f64::from(v) / (1.0 - f64::from(v))).ln().clamp(-5.0, 5.0);
    1.0 / (1.0 + (0.7 * logit(f.second.1) - 2.5 * logit(f.score)).exp())
}

fn side(e: Edge) -> Side {
    match e {
        Edge::Top => Side::Top,
        Edge::Right => Side::Right,
        Edge::Bottom => Side::Bottom,
        Edge::Left => Side::Left,
    }
}

/// Finds the parts in the photo of a drawn circuit on this device, without a network connection.
/// The draft has their boxes, kinds and directions and covers the writing. Names are numbered from
/// left to right; values are not read ([`super::IssueCode::ValueMissing`]). An empty draft if
/// nothing is found. Takes about a second.
pub fn find_parts(image: &GrayImage) -> SketchDraft {
    draft_of(image, Detector::new().detect(image))
}

fn draft_of(image: &GrayImage, mut found: Vec<FoundPart>) -> SketchDraft {
    let mut draft = SketchDraft {
        width: image.width(),
        height: image.height(),
        ..SketchDraft::default()
    };
    found.retain(|f| f.class != PartClass::Terminal || f.score >= LEAST_TERMINAL);
    // The surest ones, should there be too many.
    let mut parts = 0;
    found.retain(|f| {
        if f.class == PartClass::Text {
            if draft.texts.len() < MAX_ENTRIES {
                draft.texts.push(f.area);
            }
            return false;
        }
        parts += 1;
        parts <= MAX_PARTS
    });
    found.sort_by(|a, b| {
        let (a, b) = (a.area.center(), b.area.center());
        a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y))
    });
    let mut numbers: BTreeMap<&str, usize> = BTreeMap::new();
    for f in found {
        let prefix = prefix(f.class);
        let n = numbers.entry(prefix).or_default();
        *n += 1;
        let mut part = DraftPart::new(format!("{prefix}{n}"), kind(f.class), f.area);
        part.confidence = Some(confidence(&f));
        if part.kind.is_some() && f.class.has_direction() && f.first_pin.1 >= SURE_SIDE {
            part.first_pin = Some(side(f.first_pin.0));
        }
        if f.class == PartClass::Bjt {
            part.label = Some("bipolar transistor".into());
        }
        draft.parts.push(part);
    }
    draft
}
