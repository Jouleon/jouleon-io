//! Import of hand-drawn circuits ([`jouleon_io::sketch`]): real photos from `jouleon-sketch/tests/data`
//! (CGHD) with the parts as a recogniser reports them. The expected circuits are read
//! from the photos by hand.

use std::collections::BTreeSet;

use jouleon_io::schematic::{Severity, SymbolData, SymbolKind};
use jouleon_io::sketch::{
    review, trace_draft, DraftPart, GrayImage, IssueCode, IssueLevel, PinRef, SketchDraft,
    SketchReview, Trace, ValueSource,
};
use jouleon_io::{SymbolParameter, TemplateHintCode, TemplateTopology};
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
fn the_output_of_an_amplifier_and_the_name_of_a_terminal_are_asked() {
    let of = |json: &str| {
        let r = review(&draft(json), None);
        let asked = |c| r.issues.iter().filter(|i| i.code == c).count();
        (asked(IssueCode::Polarity), asked(IssueCode::ValueMissing))
    };
    let two = |amplifier: &str, first: &str| {
        of(&format!(
            r#"{{"width": 400, "height": 300, "parts": [
                {{"name": "U1", "kind": "op_amp", "box": [100, 100, 160, 160]{amplifier}}},
                {{"name": "N1", "kind": "net_label", "box": [20, 100, 30, 110]{first}}},
                {{"name": "N2", "kind": "net_label", "box": [300, 100, 310, 110]}}]}}"#
        ))
    };
    assert_eq!(two("", ""), (1, 2));
    assert_eq!(
        two(r#", "first_pin": "left""#, r#", "text": "Vcc""#),
        (0, 1)
    );
    // A single terminal is a net of its own whatever its name.
    let one = r#"{"width": 400, "height": 300, "parts": [
        {"name": "N1", "kind": "net_label", "box": [20, 100, 30, 110]}]}"#;
    assert_eq!(of(one), (0, 0));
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

fn codes(r: &SketchReview) -> BTreeSet<IssueCode> {
    r.issues.iter().map(|i| i.code).collect()
}

/// A trace with the given contacts per net, `(part, x, y)`.
fn trace_of(nets: &[&[(usize, f32, f32)]], gaps: serde_json::Value) -> Trace {
    let contact =
        |c: &(usize, f32, f32)| serde_json::json!({ "part": c.0, "at": { "x": c.1, "y": c.2 } });
    let nets: Vec<_> = nets
        .iter()
        .map(|n| {
            let c: Vec<_> = n.iter().map(contact).collect();
            serde_json::json!({ "contacts": c, "lines": [] })
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "nets": nets, "gaps": gaps, "crossings": [], "stroke_width": 3.0,
        "printed_paper": false, "pattern_left": false,
    }))
    .unwrap()
}

/// Transformer at 100..200 × 100..300, resistors left and right of it.
fn transformer_draft(extra: &str) -> SketchDraft {
    draft(&format!(
        r#"{{ "width": 600, "height": 400, "parts": [
        {{ "name": "X1", "kind": "transformer", "text": "4:1:1",
          "box": {{ "x0": 100, "y0": 100, "x1": 200, "y1": 300 }} {extra} }},
        {{ "name": "R1", "kind": "resistor", "text": "10",
          "box": {{ "x0": 20, "y0": 150, "x1": 40, "y1": 250 }} }},
        {{ "name": "R2", "kind": "resistor", "text": "10",
          "box": {{ "x0": 300, "y0": 150, "x1": 320, "y1": 250 }} }} ] }}"#
    ))
}

#[test]
fn a_centre_tap_belongs_to_two_windings() {
    let d = transformer_draft("");
    let t = trace_of(
        &[
            &[(0, 100.0, 120.0), (1, 30.0, 150.0)],
            &[(0, 100.0, 280.0), (1, 30.0, 250.0)],
            &[(0, 200.0, 120.0), (2, 310.0, 150.0)],
            &[(0, 200.0, 200.0), (2, 310.0, 250.0)],
            &[(0, 200.0, 280.0)],
        ],
        serde_json::json!([]),
    );
    let r = review(&d, Some(&t));
    let tap = |n: &BTreeSet<String>| n.contains("X1 b2") && n.contains("X1 a3");
    assert!(nets(&r).iter().any(|n| tap(n) && n.contains("R2 b")));
    let open: Vec<_> = r
        .issues
        .iter()
        .filter(|i| i.code == IssueCode::OpenPin)
        .collect();
    assert_eq!(open.len(), 1, "{open:?}"); // only the third lead, X1 b3
    assert!(open[0].message.contains("X1 b3"));
}

#[test]
fn wrong_entries_of_a_draft_are_reported() {
    // Seven pins for a transformer: 4, 6 or 8 are possible. The gap leads to it.
    let pins = r#", "pins": [ {"x":1,"y":1}, {"x":1,"y":1}, {"x":1,"y":1}, {"x":1,"y":1},
        {"x":1,"y":1}, {"x":1,"y":1}, {"x":1,"y":1} ]"#;
    let mut d = transformer_draft(pins);
    let gap = serde_json::json!([{ "net": 0, "from": { "x": 60.0, "y": 120.0 },
        "to": { "x": 100.0, "y": 120.0 }, "target": { "part": 0 } }]);
    let t = trace_of(&[&[(1, 30.0, 150.0)], &[(0, 200.0, 120.0)]], gap);
    let r = review(&d, Some(&t));
    let entry = r.issues.iter().find(|i| i.code == IssueCode::DraftEntry);
    assert!(entry.unwrap().message.contains("7 pin places"));
    assert!(codes(&r).contains(&IssueCode::Windings) && codes(&r).contains(&IssueCode::Gap));
    let x1 = &r.parts[0];
    assert_eq!(x1.pins.len(), 4);
    // Names that do not exist.
    d.parts[0].pins = None;
    d.joins = vec![[pin("R1", "a"), pin("R9", "a")]];
    d.read_nets = vec![vec![pin("R1", "top"), pin("R2", "a")]];
    let r = review(&d, Some(&t));
    let entry = r.issues.iter().find(|i| i.code == IssueCode::DraftEntry);
    let m = &entry.unwrap().message;
    assert!(m.contains("R1 top") && m.contains("R9 a"), "{m}");
}

#[test]
fn a_wire_around_a_winding_is_a_question() {
    let d = transformer_draft("");
    let t = trace_of(
        &[
            &[(0, 100.0, 120.0), (1, 30.0, 150.0)],
            &[(0, 100.0, 280.0), (1, 30.0, 250.0)],
            &[(0, 200.0, 120.0), (0, 200.0, 280.0)],
        ],
        serde_json::json!([]),
    );
    let r = review(&d, Some(&t));
    let short = r.issues.iter().find(|i| i.code == IssueCode::ShortedPart);
    assert_eq!(short.unwrap().key, "shorted_part:X1 winding 2");
}

#[test]
fn a_connection_the_recogniser_did_not_see_is_reported() {
    let (photo, mut d) = loop_draft(0);
    d.parts[2].first_pin = serde_json::from_str("\"bottom\"").unwrap();
    let t = trace_draft(&photo, &d);
    d.read_nets = vec![
        vec![pin("V1", "plus"), pin("R1", "a")],
        vec![pin("R1", "b"), pin("D1", "cathode")],
        vec![pin("V1", "minus"), pin("D1", "anode")],
    ];
    assert!(!codes(&review(&d, Some(&t))).contains(&IssueCode::NetsDiffer));
    // One net read as two, each with a second pin.
    d.read_nets[1] = vec![pin("R1", "b"), pin("R1", "a")];
    d.read_nets[0] = vec![pin("V1", "plus"), pin("D1", "cathode")];
    let r = review(&d, Some(&t));
    let m: Vec<_> = r
        .issues
        .iter()
        .filter(|i| i.key.contains('='))
        .map(|i| &i.message)
        .collect();
    assert_eq!(m.len(), 2, "{m:?}");
}

/// Ground chosen by the user on a net with a label that sorts before `0`.
#[test]
fn ground_wins_over_any_label() {
    for label in ["-", "+5V", "Vin-", "#1"] {
        let mut d = draft(
            r#"{ "width": 600, "height": 400, "parts": [
            { "name": "V1", "kind": "voltage_source", "first_pin": "top", "text": "48V",
              "box": { "x0": 70, "y0": 160, "x1": 130, "y1": 240 } },
            { "name": "R1", "kind": "resistor", "text": "4k7",
              "box": { "x0": 250, "y0": 160, "x1": 290, "y1": 240 } },
            { "name": "N1", "kind": "net_label",
              "box": { "x0": 20, "y0": 290, "x1": 40, "y1": 310 } } ],
            "read_nets": [
              [ { "part": "V1", "pin": "plus" }, { "part": "R1", "pin": "a" } ],
              [ { "part": "V1", "pin": "minus" }, { "part": "R1", "pin": "b" },
                { "part": "N1", "pin": "net" } ] ],
            "ground": { "part": "V1", "pin": "minus" } }"#,
        );
        d.parts[2].text = Some(label.into());
        let r = review(&d, None);
        assert!(
            r.nets.iter().any(|n| n.name == "0"),
            "{label}: {:?}",
            r.nets
        );
        let s = r.to_schematic("");
        let grounds = s.symbols.iter().filter(|s| s.kind() == SymbolKind::Ground);
        assert_eq!(grounds.count(), 1, "{label}");
        s.to_circuit().unwrap();
    }
}

#[test]
fn starting_parameters_and_odd_values_are_named() {
    let (photo, mut d) = loop_draft(0);
    d.parts[2].text = Some("1N4148".into());
    d.parts[1].kind = Some(SymbolKind::Capacitor);
    d.parts[1].text = Some("100".into());
    let r = review(&d, Some(&trace_draft(&photo, &d)));
    let message = |c: IssueCode| &r.issues.iter().find(|i| i.code == c).unwrap().message;
    assert!(message(IssueCode::StartingParameters).contains("D1 (1N4148)"));
    assert!(message(IssueCode::ValueUnlikely).contains("100 F"));
    let assumed = |p, x| r.assumed(p, x);
    assert!(assumed("D1", SymbolParameter::Value) && !assumed("R1", SymbolParameter::Value));
    assert!(assumed("V1", SymbolParameter::Gate) && !assumed("V1", SymbolParameter::Value));
}

/// A review that comes back from outside may name nets and pins that do not exist.
#[test]
fn a_damaged_review_is_drawn_without_a_panic() {
    let (photo, d) = loop_draft(0);
    let r = review(&d, Some(&trace_draft(&photo, &d)));
    let mut v = serde_json::to_value(&r).unwrap();
    v["parts"][0]["pins"][0]["net"] = 99.into();
    let extra = v["parts"][1]["pins"][0].clone();
    v["parts"][1]["pins"].as_array_mut().unwrap().push(extra);
    v["parts"][2]["pins"] = serde_json::json!([]);
    let r: SketchReview = serde_json::from_value(v).unwrap();
    assert_eq!(
        r.to_schematic("")
            .symbols
            .iter()
            .filter(|s| !s.name.is_empty())
            .count(),
        3
    );
}

/// The most parts a draft may hold, each in a row and column of its own.
#[test]
fn a_large_drawing_takes_no_minutes() {
    let mut d = SketchDraft::default();
    (d.width, d.height) = (30_000, 30_000);
    let mut ends = [Vec::new(), Vec::new()];
    for i in 0..300 {
        let (x, name) = (100.0 * i as f32, format!("R{i}"));
        let area = jouleon_io::sketch::Rect::new(x, x, x + 20.0, x + 60.0);
        ends[0].push(pin(&name, "a"));
        ends[1].push(pin(&name, "b"));
        d.parts
            .push(DraftPart::new(name, Some(SymbolKind::Resistor), area));
    }
    d.read_nets = ends.into();
    let r = review(&d, None);
    for n in [300, 90] {
        let mut r = r.clone();
        r.parts.truncate(n);
        let start = std::time::Instant::now();
        let s = r.to_schematic("");
        let nets: BTreeSet<usize> = s.nets().pins[..n].iter().flatten().copied().collect();
        assert_eq!(nets.len(), 2);
        // Debug build; seconds, not minutes.
        assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
    }
}

/// Without a photo the pins that were read say how many windings there are; the drawing gives no
/// question about wires that nobody followed.
#[test]
fn read_pins_give_the_windings() {
    let mut d = transformer_draft("");
    d.read_nets = vec![
        vec![pin("X1", "a1"), pin("R1", "a")],
        vec![pin("X1", "b1"), pin("R1", "b")],
        vec![pin("X1", "a2"), pin("R2", "a")],
        vec![pin("X1", "b2"), pin("X1", "a3"), pin("R2", "b")],
    ];
    let windings = |d: &SketchDraft| {
        let r = review(d, None);
        let asked = r.issues.iter().any(|i| i.code == IssueCode::Windings);
        (r.parts[0].pins.len() / 2, asked)
    };
    assert_eq!(windings(&d), (3, false));
    d.read_nets[3].remove(1);
    d.parts[0].text = Some("4:1".into());
    assert_eq!(windings(&d), (2, false));
    // With a photo the wires decide.
    let t = trace_of(&[], serde_json::json!([]));
    let r = review(&d, Some(&t));
    assert!(r.issues.iter().any(|i| i.code == IssueCode::Windings));
}

#[test]
fn a_small_photo_is_said() {
    let (photo, mut d) = step_down();
    let small = |photo: &GrayImage, d: &SketchDraft| {
        let r = review(d, Some(&trace_draft(photo, d)));
        r.issues.iter().any(|i| i.code == IssueCode::SmallPhoto)
    };
    assert!(!small(&photo, &d));
    let (photo, k) = photo.reduced(800);
    (d.width, d.height) = (photo.width(), photo.height());
    for p in &mut d.parts {
        let a = p.area;
        p.area = jouleon_io::sketch::Rect::new(a.x0 / k, a.y0 / k, a.x1 / k, a.y1 / k);
    }
    assert!(small(&photo, &d));
}

#[test]
fn a_doubt_of_the_recogniser_is_a_question() {
    let (_, mut d) = step_down();
    let unsure = |d: &SketchDraft| {
        let r = review(d, None);
        let of = |i: &&jouleon_io::sketch::SketchIssue| i.code == IssueCode::Unsure;
        r.issues.iter().filter(of).count()
    };
    for p in &mut d.parts {
        p.confidence = Some(0.9);
    }
    assert_eq!(unsure(&d), 0);
    d.parts[1].confidence = Some(0.4);
    assert_eq!(unsure(&d), 1);
    d.accepted.push(format!("unsure:{}", d.parts[1].name));
    assert_eq!(unsure(&d), 0);
}
