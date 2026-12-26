//! Import of hand-drawn circuits ([`jouleon_io::sketch`]): real photos from `jouleon-sketch/tests/data`
//! (CGHD, CC BY 4.0) with the parts as a recogniser reports them. The expected circuits are read
//! from the photos by hand.

use std::collections::BTreeSet;

use jouleon_io::schematic::{Severity, SymbolData, SymbolKind};
use jouleon_io::sketch::{
    review, trace_draft, GrayImage, IssueCode, IssueLevel, PinRef, SketchDraft, SketchReview,
    ValueSource,
};
use jouleon_io::{TemplateHintCode, TemplateTopology};
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

fn image(jpeg: &[u8]) -> GrayImage {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut d = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let px = d.decode().unwrap();
    let info = d.info().unwrap();
    GrayImage::new(info.width.into(), info.height.into(), px).unwrap()
}

/// Forward converter with a demagnetising winding.
fn forward() -> (GrayImage, SketchDraft) {
    let photo = image(include_bytes!(
        "../jouleon-sketch/tests/data/C126_D1_P1.jpg"
    ));
    (photo, draft(include_str!("data/sketch_forward.json")))
}

/// Source, diode, switch, inductor, capacitor, resistor.
fn step_down() -> (GrayImage, SketchDraft) {
    let photo = image(include_bytes!(
        "../jouleon-sketch/tests/data/C138_D1_P1.jpg"
    ));
    (photo, draft(include_str!("data/sketch_step_down.json")))
}

fn draft(json: &str) -> SketchDraft {
    SketchDraft::from_json(json).unwrap()
}

/// Nets as sets of `"R1 a"`.
fn nets(r: &SketchReview) -> BTreeSet<BTreeSet<String>> {
    r.nets
        .iter()
        .map(|n| n.pins.iter().map(PinRef::to_string).collect())
        .collect()
}

fn expect(lines: &[&str]) -> BTreeSet<BTreeSet<String>> {
    lines
        .iter()
        .map(|l| l.split(", ").map(String::from).collect())
        .collect()
}

#[test]
fn forward_converter_from_a_photo() {
    let (photo, d) = forward();
    let r = review(&d, Some(&trace_draft(&photo, &d)));
    assert_eq!(
        nets(&r),
        expect(&[
            "Ue+ net, C1 a, X1 a1, X1 b2",
            "Ue- net, C1 b, T1 source, D1 anode",
            "X1 b1, T1 drain",
            "X1 a2, D1 cathode",
            "X1 a3, D2 anode",
            "D2 cathode, D3 cathode, L1 a",
            "L1 b, C2 a, Ua+ net",
            "X1 b3, D3 anode, C2 b, Ua- net",
        ])
    );
}

#[test]
fn the_schematic_has_the_nets_and_the_layout_of_the_photo() {
    let (photo, mut d) = forward();
    d.ground = Some(pin("T1", "source"));
    let r = review(&d, Some(&trace_draft(&photo, &d)));
    let s = r.to_schematic("Forward converter");
    assert_eq!(s.title, "Forward converter");
    // 8 parts, 4 labels, the ground symbol; everything is wired, no label was needed.
    assert_eq!(s.symbols.len(), 13);
    let at = |n: &str| s.symbols.iter().find(|y| y.name == n).unwrap().position;
    assert!(at("C1").x < at("X1").x && at("X1").x < at("D2").x && at("D2").x < at("D3").x);
    assert!(at("D2").y < at("D3").y && at("X1").y < at("T1").y);
    assert_eq!(at("D2").y, at("L1").y, "one row in the photo");
    assert_eq!(at("T1").y, at("D1").y);
    let errors: Vec<_> = s
        .validate()
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert_eq!(errors, []);
    // The project of the editor takes it.
    let c = s.to_circuit().unwrap().circuit;
    let names: Vec<&str> = c.elements.iter().map(|e| e.name.as_str()).collect();
    for n in [
        "C1", "X1", "X1.2", "X1.3", "T1", "D1", "D2", "D3", "L1", "C2",
    ] {
        assert!(names.contains(&n), "{n} missing in {names:?}");
    }
}

#[test]
fn nothing_is_invented_silently() {
    let (photo, d) = forward();
    let r = review(&d, Some(&trace_draft(&photo, &d)));
    let codes: Vec<(IssueCode, &str)> = r
        .issues
        .iter()
        .map(|i| (i.code, i.part.as_deref().unwrap_or("")))
        .collect();
    for want in [
        (IssueCode::ValueMissing, "C1"),
        (IssueCode::ValueMissing, "L1"),
        // "1:1:ü"
        (IssueCode::ValueUnreadable, "X1"),
        (IssueCode::GateWire, "T1"),
        (IssueCode::NoGround, ""),
    ] {
        assert!(codes.contains(&want), "{want:?} not in {codes:?}");
    }
    assert_eq!(r.questions(), 0, "{:?}", r.issues);
    let l1 = r.parts.iter().find(|p| p.name == "L1").unwrap();
    assert_eq!(l1.value_source, Some(ValueSource::Default));
    // Entered and read values.
    let mut d = d;
    let set = |d: &mut SketchDraft, n: &str, text: Option<&str>, value| {
        let p = d.parts.iter_mut().find(|p| p.name == n).unwrap();
        p.text = text.map(String::from);
        p.value = value;
    };
    set(&mut d, "L1", Some("22 µH"), None);
    set(&mut d, "C1", Some("47µF"), Some(100e-6));
    set(&mut d, "X1", Some("10:10:4"), None);
    let r = review(&d, None);
    let part = |n: &str| r.parts.iter().find(|p| p.name == n).unwrap();
    assert_eq!(part("L1").value, Some(22e-6));
    assert_eq!(part("L1").value_source, Some(ValueSource::Read));
    assert_eq!(part("C1").value, Some(100e-6));
    assert_eq!(part("C1").value_source, Some(ValueSource::Entered));
    let Some(SymbolData::Transformer { windings, .. }) = &part("X1").data else {
        panic!("{:?}", part("X1"));
    };
    // Without a photo the two dots given decide that there are three windings.
    assert_eq!(
        windings.iter().map(|w| w.turns).collect::<Vec<_>>(),
        [10.0, 10.0, 4.0]
    );
}

#[test]
fn drawn_is_drawn() {
    // The source of this sketch stands with its plus down; the import keeps it.
    let (photo, d) = step_down();
    let r = review(&d, Some(&trace_draft(&photo, &d)));
    assert_eq!(
        nets(&r),
        expect(&[
            "V1 minus, D1 anode",
            "D1 cathode, S1 a, L1 a",
            "L1 b, C1 a, R1 a",
            "V1 plus, S1 b, C1 b, R1 b",
        ])
    );
    let ground = r.issues.iter().find(|i| i.code == IssueCode::NoGround);
    assert_eq!(ground.unwrap().ground, Some(pin("V1", "minus")));
}

fn pin(part: &str, pin: &str) -> PinRef {
    PinRef {
        part: part.into(),
        pin: pin.into(),
    }
}

/// A drawing on white paper: black lines 3 px wide, `[x0, y0, x1, y1]`.
fn drawing(lines: &[[usize; 4]]) -> GrayImage {
    let (w, h) = (600, 400);
    let mut px = vec![235u8; w * h];
    for [x0, y0, x1, y1] in lines {
        for y in *y0..=y1 + 2 {
            for x in *x0..=x1 + 2 {
                px[y * w + x] = 25;
            }
        }
    }
    GrayImage::new(w as u32, h as u32, px).unwrap()
}

/// V1 (left), R1 (top), D1 (right) in a loop; `gap` px are missing in the wire R1–D1.
fn loop_draft(gap: usize) -> (GrayImage, SketchDraft) {
    let photo = drawing(&[
        [100, 100, 100, 160],
        [100, 100, 250, 100],
        [340, 100, 420, 100],
        [420 + gap, 100, 500, 100],
        [500, 100, 500, 160],
        [500, 240, 500, 300],
        [100, 300, 500, 300],
        [100, 240, 100, 300],
    ]);
    let d = draft(
        r#"{ "width": 600, "height": 400, "parts": [
        { "name": "V1", "kind": "voltage_source", "first_pin": "top", "text": "48V",
          "box": { "x0": 70, "y0": 160, "x1": 130, "y1": 240 } },
        { "name": "R1", "kind": "resistor", "text": "4k7",
          "box": { "x0": 250, "y0": 85, "x1": 340, "y1": 118 } },
        { "name": "D1", "kind": "diode",
          "box": { "x0": 475, "y0": 160, "x1": 525, "y1": 240 } } ] }"#,
    );
    (photo, d)
}

#[test]
fn a_missing_direction_is_a_question() {
    let (photo, mut d) = loop_draft(0);
    let t = trace_draft(&photo, &d);
    let r = review(&d, Some(&t));
    let q: Vec<_> = r
        .issues
        .iter()
        .filter(|i| i.level == IssueLevel::Question)
        .collect();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(
        (q[0].code, q[0].key.as_str()),
        (IssueCode::Polarity, "polarity:D1")
    );
    // The answer.
    d.parts[2].first_pin = serde_json::from_str("\"bottom\"").unwrap();
    let r = review(&d, Some(&t));
    assert_eq!(r.questions(), 0, "{:?}", r.issues);
    assert!(nets(&r).contains(&["R1 b", "D1 cathode"].map(String::from).into()));
    // A direction across the wires is a mistake of the recogniser: ask again.
    d.parts[2].first_pin = serde_json::from_str("\"left\"").unwrap();
    assert_eq!(review(&d, Some(&t)).issues[0].code, IssueCode::Polarity);
}

#[test]
fn a_gap_is_closed_by_the_user_only() {
    let (photo, mut d) = loop_draft(18);
    d.parts[2].first_pin = serde_json::from_str("\"top\"").unwrap();
    let t = trace_draft(&photo, &d);
    let r = review(&d, Some(&t));
    assert_eq!(r.questions(), 1, "{:?}", r.issues);
    let gap = r.issues[0].clone();
    assert_eq!(gap.code, IssueCode::Gap);
    let at = gap.at.unwrap();
    assert!(
        (at.x - 430.0).abs() < 6.0 && (at.y - 101.0).abs() < 6.0,
        "{at:?}"
    );
    // Accepted as drawn: no question, still open.
    d.accepted = vec![gap.key.clone()];
    let r = review(&d, Some(&t));
    assert_eq!((r.questions(), r.nets.len()), (0, 2));
    // Closed.
    d.accepted.clear();
    d.joins = vec![gap.join.unwrap()];
    let r = review(&d, Some(&t));
    assert_eq!((r.questions(), r.nets.len()), (0, 3), "{:?}", r.issues);
}

#[test]
fn unknown_parts_and_double_names() {
    let (photo, mut d) = loop_draft(0);
    d.parts[2].kind = None;
    d.parts[2].label = Some("relay".into());
    let t = trace_draft(&photo, &d);
    let r = review(&d, Some(&t));
    let unknown = r.issues.iter().find(|i| i.code == IssueCode::UnknownPart);
    assert!(unknown.unwrap().message.contains("relay"));
    // The wires that ended there are open now, and the part is not in the schematic.
    let open = |r: &SketchReview| {
        let i = r.issues.iter().filter(|i| i.code == IssueCode::OpenPin);
        i.count()
    };
    assert_eq!(open(&r), 2); // R1 b, V1 minus
    assert!(r.to_schematic("").symbols.iter().all(|s| s.name != "D1"));

    d.parts[2].name = "R1".into();
    let r = review(&d, Some(&t));
    assert!(r.issues.iter().any(|i| i.code == IssueCode::PartName));
    assert!(!d.rename("V1", "R1") && !d.rename("X", "Y") && !d.rename("V1", " "));
    d.joins = vec![[pin("V1", "plus"), pin("R1", "a")]];
    assert!(d.rename("V1", "Vin"));
    assert_eq!(d.joins[0][0], pin("Vin", "plus"));
}

#[test]
fn the_reading_of_the_recogniser_is_only_a_hint() {
    let (photo, mut d) = loop_draft(18);
    d.parts[2].first_pin = serde_json::from_str("\"top\"").unwrap();
    d.read_nets = vec![
        vec![pin("V1", "plus"), pin("R1", "a")],
        vec![pin("V1", "plus"), pin("D1", "cathode")],
    ];
    let r = review(&d, Some(&trace_draft(&photo, &d)));
    // V1 plus and D1 cathode are not joined, only reported.
    let differ = r.issues.iter().find(|i| i.code == IssueCode::NetsDiffer);
    assert_eq!(
        differ.unwrap().join,
        Some([pin("V1", "plus"), pin("D1", "cathode")])
    );
    assert!(!nets(&r)
        .iter()
        .any(|n| n.contains("V1 plus") && n.contains("D1 cathode")));
    // Without a photo it is all there is, and marked as unchecked.
    let r = review(&d, None);
    assert!(r.issues.iter().any(|i| i.code == IssueCode::Unchecked));
    assert_eq!(nets(&r).len(), 1, "{:?}", r.nets);
}

#[test]
fn a_photo_of_another_size_gives_the_same_nets() {
    let (photo, mut d) = step_down();
    let want = nets(&review(&d, Some(&trace_draft(&photo, &d))));
    // Coordinates of a reduced copy, as a recogniser sees it.
    let k = 0.6;
    let shrink = |r: &mut jouleon_io::sketch::Rect| {
        *r = jouleon_io::sketch::Rect::new(r.x0 * k, r.y0 * k, r.x1 * k, r.y1 * k);
    };
    d.parts.iter_mut().for_each(|p| shrink(&mut p.area));
    d.texts.iter_mut().for_each(shrink);
    (d.width, d.height) = (960, 720);
    let t = trace_draft(&photo, &d);
    assert_eq!(nets(&review(&d, Some(&t))), want);
    let contacts = t.nets.iter().flat_map(|n| &n.contacts);
    assert!(contacts
        .into_iter()
        .all(|c| c.at.x < 960.0 && c.at.y < 720.0));
}

#[test]
fn bad_drafts_are_errors_not_panics() {
    for json in [
        "",
        "{}",
        r#"{"width":1,"height":1,"parts":[{"name":"R1","kind":"valve","box":{"x0":0,"y0":0,"x1":1,"y1":1}}]}"#,
        r#"{"width":1,"height":1,"parts":[{"name":"R1","box":{"x0":0,"y0":0,"x1":1e300,"y1":1}}]}"#,
    ] {
        assert!(SketchDraft::from_json(json).is_err(), "{json}");
    }
    // Strange but valid: empty page, boxes of no size, references to nothing.
    let d = draft(
        r#"{ "width": 0, "height": 0, "parts": [
        { "name": "R1", "kind": "resistor", "box": { "x0": 5, "y0": 5, "x1": 5, "y1": 5 } },
        { "name": "T1", "kind": "transformer", "box": { "x0": 9, "y0": 9, "x1": 0, "y1": 0 },
          "pins": [ { "x": 1, "y": 1 } ], "text": "::" },
        { "name": "U1", "kind": "op_amp", "box": { "x0": 5, "y0": 5, "x1": 5, "y1": 5 } } ],
        "joins": [ [ { "part": "?", "pin": "a" }, { "part": "R1", "pin": "?" } ] ],
        "read_nets": [ [], [ { "part": "R1", "pin": "a" } ] ] }"#,
    );
    let photo = GrayImage::new(3, 3, vec![0; 9]).unwrap();
    for r in [review(&d, None), review(&d, Some(&trace_draft(&photo, &d)))] {
        assert_eq!(r.parts.len(), 3);
        assert_eq!(r.to_schematic("").symbols.len(), 3);
        let back: SketchReview = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back.nets, r.nets);
    }
    assert_eq!(SymbolKind::Transformer, d.parts[1].kind.unwrap());
}

#[test]
fn a_sketch_is_compared_with_the_templates_as_drawn() {
    let found = |(photo, d): (GrayImage, SketchDraft)| {
        let s = review(&d, Some(&trace_draft(&photo, &d))).to_schematic("");
        jouleon_io::recognise_templates(&s, &|_, _| false)
    };
    // Switch and diode stand in each other's place. With the two exchanged it is a buck converter
    // with the switch in the return: the plus of the source is the lower wire, the load hangs on
    // it. So the source, although upside down, is no second difference.
    let m = found(step_down());
    assert_eq!(m.len(), 1, "{m:#?}");
    assert_eq!(m[0].topology, TemplateTopology::Buck);
    let codes: Vec<_> = m[0].differences.iter().map(|d| d.code).collect();
    assert_eq!(codes, [TemplateHintCode::Swapped]);
    // The single-switch forward converter is no template.
    assert_eq!(found(forward()), []);
}
