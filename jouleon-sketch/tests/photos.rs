//! Real photos: the nets must be those read from the photo by hand (`tests/data/README.md`).

use std::collections::{BTreeMap, BTreeSet};

use jouleon_sketch::{trace, GrayImage, Rect, Trace, TraceOptions};
use serde_json::Value;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

struct Case {
    names: Vec<String>,
    trace: Trace,
    expected: Vec<BTreeSet<String>>,
}

fn rect(v: &Value) -> Rect {
    let x: Vec<f32> = serde_json::from_value(v.clone()).unwrap();
    Rect::new(x[0], x[1], x[2], x[3])
}

fn run(jpeg: &[u8], json: &str) -> Case {
    run_at(jpeg, json, u32::MAX)
}

/// The photo reduced to `side` px.
fn run_at(jpeg: &[u8], json: &str, side: u32) -> Case {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut d = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let px = d.decode().unwrap();
    let info = d.info().unwrap();
    let image = GrayImage::new(info.width.into(), info.height.into(), px).unwrap();
    let (image, k) = image.reduced(side);
    let rect = |v: &Value| {
        let r = rect(v);
        Rect::new(r.x0 / k, r.y0 / k, r.x1 / k, r.y1 / k)
    };
    let c: Value = serde_json::from_str(json).unwrap();
    let parts: BTreeMap<String, Value> = serde_json::from_value(c["parts"].clone()).unwrap();
    let texts: Vec<Rect> = c["texts"].as_array().unwrap().iter().map(rect).collect();
    let boxes: Vec<Rect> = parts.values().map(rect).collect();
    Case {
        names: parts.into_keys().collect(),
        trace: trace(&image, &boxes, &texts, &TraceOptions::default()),
        expected: c["nets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap().split(' ').map(String::from).collect())
            .collect(),
    }
}

impl Case {
    /// Nets between at least two parts, by part names.
    fn found(&self) -> Vec<BTreeSet<String>> {
        self.trace
            .nets
            .iter()
            .map(|n| {
                n.contacts
                    .iter()
                    .map(|c| self.names[c.part].clone())
                    .collect::<BTreeSet<_>>()
            })
            .filter(|n| n.len() > 1)
            .collect()
    }

    fn assert_all(&self) {
        let mut found = self.found();
        for e in &self.expected {
            let i = found.iter().position(|f| f == e);
            let i = i.unwrap_or_else(|| panic!("missing net {e:?}, left: {found:?}"));
            found.swap_remove(i);
        }
        assert!(found.is_empty(), "wrong nets: {found:?}");
    }
}

macro_rules! case {
    ($name:literal) => {
        run(
            include_bytes!(concat!("data/", $name, ".jpg")),
            include_str!(concat!("data/", $name, ".json")),
        )
    };
}

#[test]
fn forward_converter() {
    let c = case!("C126_D1_P1");
    c.assert_all();
    assert!(!c.trace.printed_paper);
}

#[test]
fn step_down_converter() {
    case!("C138_D1_P1").assert_all();
}

#[test]
fn squared_paper() {
    let c = case!("C91_D1_P1");
    c.assert_all();
    assert!(!c.trace.pattern_left);
}

#[test]
fn crossings_without_a_dot() {
    let c = case!("C161_D1_P1");
    c.assert_all();
    // Seen in the photo: the emitter wire of Q2 crosses the wires of R4 and C2, the wire of C3
    // crosses that of C2 and C4.
    let apart = c.trace.crossings.iter().filter(|x| !x.connected).count();
    assert_eq!(apart, 3, "{:?}", c.trace.crossings);
}

#[test]
fn many_parts() {
    case!("C170_D1_P1").assert_all();
}

/// Boxes as a language model read them from the photo: not exact, but good enough.
#[test]
fn boxes_read_by_a_language_model() {
    let c = case!("C182_D1_P1");
    c.assert_all();
    assert!(c.trace.printed_paper && !c.trace.pattern_left);
    // The bus capacitor's wire crosses that of the bridge, the rectifier's that of the winding.
    let apart = c.trace.crossings.iter().filter(|x| !x.connected).count();
    assert_eq!(apart, 2, "{:?}", c.trace.crossings);
}

/// The dark table around the paper does not count as thick strokes: dots are still seen.
#[test]
fn paper_on_a_dark_table() {
    let c = case!("C222_D1_P1");
    c.assert_all();
    assert!(c.trace.stroke_width < 6.0, "{}", c.trace.stroke_width);
}

/// In a smaller picture a net may fall apart, but nothing is joined that is apart in the drawing.
#[test]
fn a_smaller_picture_joins_nothing_wrong() {
    for side in [1300, 1000] {
        let c = run_at(
            include_bytes!("data/C182_D1_P1.jpg"),
            include_str!("data/C182_D1_P1.json"),
            side,
        );
        assert!(!c.trace.small);
        for net in c.found() {
            assert!(
                c.expected.iter().any(|e| net.is_subset(e)),
                "{side} px: {net:?}"
            );
        }
    }
}
