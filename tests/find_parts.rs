//! From the photo to the nets without any help: `find_parts` and `trace_draft` on photos whose
//! circuits were held out of the training. The expected nets were read by hand
//! (`jouleon-sketch/tests/data/README.md`).

use std::collections::{BTreeMap, BTreeSet};

use jouleon_io::schematic::SymbolKind;
use jouleon_io::sketch::{
    find_parts, review, trace_draft, GrayImage, IssueCode, Rect, Side, SketchDraft,
};
use serde_json::Value;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

fn read(name: &str) -> Vec<u8> {
    let photos = concat!(env!("CARGO_MANIFEST_DIR"), "/jouleon-sketch/tests/data/");
    std::fs::read(format!("{photos}{name}")).unwrap()
}

fn photo(name: &str) -> GrayImage {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma);
    let jpeg = read(&format!("{name}.jpg"));
    let mut d = JpegDecoder::new_with_options(ZCursor::new(&jpeg), options);
    let px = d.decode().unwrap();
    let info = d.info().unwrap();
    GrayImage::new(info.width.into(), info.height.into(), px).unwrap()
}

/// Common area divided by the area both cover together.
fn overlap(a: Rect, b: Rect) -> f32 {
    let w = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let h = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    w * h / (a.width() * a.height() + b.width() * b.height() - w * h)
}

/// The name in the reference for every part of the draft; a box that is no part keeps its own.
fn names(draft: &SketchDraft, reference: &Value) -> Vec<String> {
    let parts: BTreeMap<String, [f32; 4]> =
        serde_json::from_value(reference["parts"].clone()).unwrap();
    let mut free: Vec<_> = parts
        .iter()
        .map(|(n, b)| (n, Rect::new(b[0], b[1], b[2], b[3])))
        .collect();
    let name = |p: &jouleon_io::sketch::DraftPart| {
        let best = (0..free.len())
            .max_by(|a, b| overlap(free[*a].1, p.area).total_cmp(&overlap(free[*b].1, p.area)))
            .filter(|i| overlap(free[*i].1, p.area) >= 0.4);
        best.map_or(format!("?{}", p.name), |i| free.swap_remove(i).0.clone())
    };
    draft.parts.iter().map(name).collect()
}

/// (right nets, nets of the reference, nets found) of a photo.
fn nets(name: &str) -> (usize, usize, usize) {
    let image = photo(name);
    let draft = find_parts(&image);
    let trace = trace_draft(&image, &draft);
    // Whatever was found, the review takes it.
    review(&draft, Some(&trace));
    let reference: Value = serde_json::from_slice(&read(&format!("{name}.json"))).unwrap();
    let names = names(&draft, &reference);
    let expected: Vec<BTreeSet<&str>> = reference["nets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap().split(' ').collect())
        .collect();
    let found: Vec<BTreeSet<&str>> = trace
        .nets
        .iter()
        .map(|n| n.contacts.iter().map(|c| names[c.part].as_str()).collect())
        .filter(|n: &BTreeSet<&str>| n.len() > 1)
        .collect();
    let right = expected.iter().filter(|e| found.contains(e)).count();
    println!(
        "{name}: {right} of {} nets, {} found",
        expected.len(),
        found.len()
    );
    (right, expected.len(), found.len())
}

#[test]
fn nets_of_held_out_photos() {
    let photos = [
        "C126_D1_P1",
        "C138_D1_P1",
        "C91_D1_P1",
        "C161_D1_P1",
        "C170_D1_P1",
        "C182_D1_P1",
        "C222_D1_P1",
    ];
    let (mut right, mut all) = (0, 0);
    for p in photos {
        let n = nets(p);
        right += n.0;
        all += n.1;
    }
    println!("{right} of {all} nets");
    // 82 of 91 with the weights of 2026-12-27; the margin is for other weights that are as good.
    assert!(right >= 75, "{right} of {all} nets");
}

#[test]
fn an_empty_photo_gives_an_empty_draft() {
    let image = GrayImage::new(400, 300, vec![230; 120_000]).unwrap();
    let draft = find_parts(&image);
    assert!(draft.parts.is_empty() && draft.texts.is_empty());
    assert_eq!((draft.width, draft.height), (400, 300));
}

/// Kinds and directions read from the photo by hand: the plus of the battery is at its lower end.
#[test]
fn kinds_and_directions_of_a_photo() {
    let image = photo("C138_D1_P1");
    let draft = find_parts(&image);
    let parts: Vec<_> = draft
        .parts
        .iter()
        .map(|p| (p.name.as_str(), p.kind.unwrap(), p.first_pin))
        .collect();
    assert_eq!(
        parts,
        [
            ("V1", SymbolKind::VoltageSource, Some(Side::Bottom)),
            ("D1", SymbolKind::Diode, Some(Side::Left)),
            ("S1", SymbolKind::Switch, None),
            ("L1", SymbolKind::Inductor, None),
            ("C1", SymbolKind::Capacitor, None),
            ("R1", SymbolKind::Resistor, None),
        ]
    );
    assert!(!draft.texts.is_empty());
    // Values are not read: each one is asked.
    let review = review(&draft, Some(&trace_draft(&image, &draft)));
    let asked = review
        .issues
        .iter()
        .filter(|i| i.code == IssueCode::ValueMissing);
    assert_eq!(asked.count(), 4);
    assert!(review.issues.iter().all(|i| i.code != IssueCode::Unsure));
}

/// The network is not sure of all parts of a crowded photo; those are asked.
#[test]
fn doubtful_parts_are_asked() {
    let image = photo("C182_D1_P1");
    let draft = find_parts(&image);
    let doubtful = |c: f64| c < jouleon_io::sketch::SURE;
    let review = review(&draft, Some(&trace_draft(&image, &draft)));
    let mut some = false;
    for p in &draft.parts {
        let c = p.confidence.unwrap();
        assert!((0.0..=1.0).contains(&c));
        if doubtful(c) && p.kind.is_some() {
            some = true;
            assert!(
                review
                    .issues
                    .iter()
                    .any(|i| i.code == IssueCode::Unsure
                        && i.part.as_deref() == Some(p.name.as_str()))
            );
        }
    }
    assert!(
        some,
        "nothing doubtful in this photo any more: take another one"
    );
}
