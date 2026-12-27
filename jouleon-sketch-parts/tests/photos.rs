//! Real photos whose circuits were held out of the training (`tests/data/README.md`). The limits
//! are below the measured figures, so that a new set of weights that is as good passes; they are
//! no statement about quality, that is `training/evaluate.py`.

use std::collections::BTreeMap;

use jouleon_sketch::{GrayImage, Rect};
use jouleon_sketch_parts::{Detector, FoundPart, PartClass};
use serde_json::Value;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

/// Score from which a box counts here.
const SCORE: f32 = 0.35;

fn read(name: &str) -> Vec<u8> {
    let photos = concat!(env!("CARGO_MANIFEST_DIR"), "/../jouleon-sketch/tests/data/");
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

/// Kinds by photo and part, and the boxes of the parts.
fn parts(name: &str, kinds: &BTreeMap<String, String>) -> Vec<(String, Rect)> {
    let c: Value = serde_json::from_slice(&read(&format!("{name}.json"))).unwrap();
    let mut out = Vec::new();
    for (kind, names) in kinds {
        for n in names.split(' ') {
            let b: [f32; 4] = serde_json::from_value(c["parts"][n].clone()).unwrap();
            out.push((kind.clone(), Rect::new(b[0], b[1], b[2], b[3])));
        }
    }
    out
}

/// Common area divided by the area both cover together.
fn overlap(a: Rect, b: Rect) -> f32 {
    let w = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let h = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    w * h / (a.width() * a.height() + b.width() * b.height() - w * h)
}

#[test]
fn parts_of_held_out_circuits() {
    let kinds: BTreeMap<String, BTreeMap<String, String>> =
        serde_json::from_str(include_str!("data/kinds.json")).unwrap();
    let detector = Detector::new();
    let (mut all, mut seen, mut right, mut wrong) = (0, 0, 0, 0);
    for (name, kinds) in &kinds {
        let mut found: Vec<FoundPart> = detector.detect(&photo(name));
        found.retain(|f| f.score >= SCORE && f.class != PartClass::Text);
        let before = (all, seen, right, wrong);
        for (kind, area) in parts(name, kinds) {
            all += 1;
            let best = (0..found.len())
                .max_by(|a, b| {
                    let at = |i: usize| overlap(found[i].area, area);
                    at(*a).total_cmp(&at(*b))
                })
                .filter(|i| overlap(found[*i].area, area) >= 0.4);
            if let Some(i) = best {
                seen += 1;
                right += usize::from(format!("{:?}", found.swap_remove(i).class) == kind);
            }
        }
        wrong += found.len();
        println!(
            "{name}: {} parts, {} found, {} with the right kind, {} other boxes",
            all - before.0,
            seen - before.1,
            right - before.2,
            wrong - before.3
        );
    }
    println!("{all} parts, {seen} found, {right} with the right kind, {wrong} other boxes");
    assert!(seen * 100 >= all * SEEN, "found {seen} of {all}");
    assert!(right * 100 >= all * RIGHT, "right kind {right} of {all}");
    assert!(wrong * 100 <= all * WRONG, "{wrong} other boxes");
}

/// Limits in percent of the parts. Measured with the weights of 2026-12-27: 93, 86 and 12.
const SEEN: usize = 88;
const RIGHT: usize = 80;
const WRONG: usize = 20;
