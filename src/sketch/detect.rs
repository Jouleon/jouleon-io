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

/// Share from which the side of the first pin is taken; below it the user is asked. The output of an
/// amplifier is always asked: the held-out photos do not say on which side it is, so how often the
/// network is right was never measured.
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
/// kind: a logistic fit to the held-out photos (`jouleon-sketch-parts/training/evaluate.py` prints
/// it). With [`super::SURE`] about every fifth part is asked, among them three of five wrong ones;
/// about 7 % of the parts that are not asked are wrong.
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
/// nothing is found; of a crowded picture the surest [`MAX_PARTS`] parts. Takes one to two seconds
/// on a desktop computer.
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
        let directed = f.class.has_direction() && f.class != PartClass::OpAmp;
        if part.kind.is_some() && directed && f.first_pin.1 >= SURE_SIDE {
            part.first_pin = Some(side(f.first_pin.0));
        }
        if f.class == PartClass::Bjt {
            part.label = Some("bipolar transistor".into());
        }
        draft.parts.push(part);
    }
    draft
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sketch::{Rect, SURE};

    fn found(class: PartClass, x: f32, score: f32, share: f32) -> FoundPart {
        let area = Rect::new(x, 10.0, x + 20.0, 30.0);
        let second = (PartClass::Other, 0.05);
        FoundPart::new(class, area, score, second, (Edge::Left, share))
    }

    fn draft(found: Vec<FoundPart>) -> SketchDraft {
        let image = GrayImage::new(400, 100, vec![255; 40_000]).unwrap();
        draft_of(&image, found)
    }

    #[test]
    fn parts_are_named_from_left_to_right_and_writing_is_covered() {
        let d = draft(vec![
            found(PartClass::Resistor, 200.0, 0.9, 0.3),
            found(PartClass::Text, 50.0, 0.9, 0.3),
            found(PartClass::Resistor, 100.0, 0.8, 0.3),
            found(PartClass::Bjt, 300.0, 0.8, 0.9),
        ]);
        assert_eq!((d.width, d.height, d.texts.len()), (400, 100, 1));
        let parts: Vec<_> = d.parts.iter().map(|p| (&*p.name, p.area.x0)).collect();
        assert_eq!(parts, [("R1", 100.0), ("R2", 200.0), ("X1", 300.0)]);
        assert_eq!(d.parts[2].kind, None);
        assert_eq!(d.parts[2].label.as_deref(), Some("bipolar transistor"));
    }

    #[test]
    fn only_a_sure_and_measured_direction_is_taken() {
        let d = draft(vec![
            found(PartClass::Diode, 0.0, 0.9, 0.95),
            found(PartClass::Diode, 100.0, 0.9, 0.6),
            found(PartClass::Resistor, 200.0, 0.9, 0.95),
            found(PartClass::OpAmp, 300.0, 0.9, 0.95),
        ]);
        let sides: Vec<_> = d.parts.iter().map(|p| p.first_pin).collect();
        assert_eq!(sides, [Some(Side::Left), None, None, None]);
    }

    #[test]
    fn weak_terminals_are_dropped_and_weak_parts_are_doubtful() {
        let d = draft(vec![
            found(PartClass::Terminal, 0.0, 0.35, 0.3),
            found(PartClass::Capacitor, 100.0, 0.35, 0.3),
            found(PartClass::Capacitor, 200.0, 0.9, 0.3),
        ]);
        assert_eq!(d.parts.len(), 2);
        assert!(d.parts[0].confidence.unwrap() < SURE);
        assert!(d.parts[1].confidence.unwrap() > SURE);
    }

    #[test]
    fn a_likely_second_kind_lowers_the_confidence() {
        let mut f = found(PartClass::Capacitor, 0.0, 0.6, 0.3);
        let alone = confidence(&f);
        f.second = (PartClass::Resistor, 0.5);
        assert!(confidence(&f) < alone);
        for score in [0.0, 1.0] {
            f.score = score;
            assert!((0.0..=1.0).contains(&confidence(&f)));
        }
    }

    #[test]
    fn the_surest_parts_stay_if_there_are_too_many() {
        let n = MAX_PARTS + 5;
        let score = |i: usize| 0.9 - 0.5 * i as f32 / n as f32;
        let many = (0..n).map(|i| found(PartClass::Resistor, (n - i) as f32, score(i), 0.3));
        let d = draft(many.collect());
        assert_eq!(d.parts.len(), MAX_PARTS);
        // The five weakest are the ones farthest to the left.
        assert_eq!(d.parts[0].area.x0, 6.0);
    }
}
