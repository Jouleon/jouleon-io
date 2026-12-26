//! Any picture and any boxes are valid input: no panic, finite coordinates, valid indices.

use jouleon_sketch::{
    trace, CrossingChoice, GapTo, GrayImage, Net, Point, Rect, Trace, TraceOptions,
};

/// xorshift64: reproducible noise without a dependency.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn up_to(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n.max(1))) as u32
    }
}

fn check(image: &GrayImage, parts: &[Rect], texts: &[Rect], options: &TraceOptions) {
    let t = trace(image, parts, texts, options);
    let finite = |p: Point| p.x.is_finite() && p.y.is_finite();
    for n in &t.nets {
        assert!(!n.contacts.is_empty());
        assert!(n
            .contacts
            .iter()
            .all(|c| c.part < parts.len() && finite(c.at)));
        assert!(n.lines.iter().flatten().all(|p| finite(*p)));
    }
    for g in &t.gaps {
        assert!(g.net < t.nets.len() && finite(g.from) && finite(g.to));
        match g.target {
            GapTo::Net(n) => assert!(n < t.nets.len()),
            GapTo::Part(p) => assert!(p < parts.len()),
            _ => {}
        }
    }
    assert!(t.crossings.iter().all(|c| finite(c.at)));
    assert!(t.stroke_width.is_finite());
}

#[test]
fn random_pictures_and_boxes() {
    let mut r = Noise(0x1234_5678_9abc_def1);
    for round in 0..60 {
        let (w, h) = (1 + r.up_to(180), 1 + r.up_to(180));
        let density = r.up_to(100);
        let px = (0..w * h)
            .map(|_| if r.up_to(100) < density { 20 } else { 220 })
            .collect();
        let image = GrayImage::new(w, h, px).unwrap();
        let boxes = |r: &mut Noise| -> Vec<Rect> {
            (0..r.up_to(6))
                .map(|_| {
                    let mut c = || r.up_to(260) as f32 - 40.0;
                    Rect::new(c(), c(), c(), c())
                })
                .collect()
        };
        let (parts, texts) = (boxes(&mut r), boxes(&mut r));
        let mut options = TraceOptions::default();
        options.crossings = (0..round % 3)
            .map(|i| CrossingChoice {
                at: Point::new(r.up_to(200) as f32, r.up_to(200) as f32),
                connected: i == 0,
            })
            .collect();
        check(&image, &parts, &texts, &options);
    }
}

#[test]
fn strange_boxes() {
    let mut px = vec![230; 300 * 200];
    for x in 20..280 {
        for y in 99..102 {
            px[y * 300 + x] = 10;
        }
    }
    let image = GrayImage::new(300, 200, px).unwrap();
    let odd = [
        Rect::new(f32::NAN, 0.0, 10.0, 10.0),
        Rect::new(
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::INFINITY,
        ),
        Rect::new(1e30, 1e30, -1e30, 1e30),
        // Large, finite and over the picture.
        Rect::new(-1e30, -1e30, 100.0, 100.0),
        Rect::new(100.0, 50.0, 1e30, 1e9),
        Rect::new(50.0, 90.0, 50.0, 90.0),
        Rect::new(290.0, 190.0, 250.0, 60.0),
    ];
    for b in odd {
        trace(&image, &[b], &[], &TraceOptions::default());
        trace(
            &image,
            &[b, Rect::new(5.0, 80.0, 40.0, 120.0)],
            &[b],
            &TraceOptions::default(),
        );
    }
}

#[test]
fn plain_and_black_pages() {
    for grey in [0, 255] {
        for (w, h) in [(1, 1), (1, 500), (500, 1), (400, 300)] {
            let image = GrayImage::new(w, h, vec![grey; (w * h) as usize]).unwrap();
            check(
                &image,
                &[Rect::new(0.0, 0.0, 50.0, 50.0)],
                &[],
                &TraceOptions::default(),
            );
        }
    }
}

/// Lines 4 px wide on a white page.
fn page(w: u32, h: u32, lines: &[[u32; 4]]) -> GrayImage {
    let mut px = vec![230; (w * h) as usize];
    for &[x0, y0, x1, y1] in lines {
        for y in y0.saturating_sub(2)..y1 + 2 {
            for x in x0.saturating_sub(2)..x1 + 2 {
                px[(y * w + x) as usize] = 10;
            }
        }
    }
    GrayImage::new(w, h, px).unwrap()
}

fn square(x: f32, y: f32, half: f32) -> Rect {
    Rect::new(x - half, y - half, x + half, y + half)
}

/// Parts per net.
fn parts(t: &Trace) -> Vec<Vec<usize>> {
    let of = |n: &Net| {
        let mut p: Vec<usize> = n.contacts.iter().map(|c| c.part).collect();
        p.sort_unstable();
        p.dedup();
        p
    };
    t.nets.iter().map(of).collect()
}

/// Two wires cross a third one close to each other; the user decides about one of them only.
#[test]
fn a_decision_is_for_one_crossing() {
    let image = page(
        600,
        400,
        &[
            [60, 200, 540, 200],
            [280, 60, 280, 340],
            [304, 60, 304, 340],
        ],
    );
    let boxes = [
        square(40.0, 200.0, 20.0),
        square(560.0, 200.0, 20.0),
        square(276.0, 50.0, 10.0),
        square(308.0, 50.0, 10.0),
        square(276.0, 350.0, 10.0),
        square(308.0, 350.0, 10.0),
    ];
    let plain = trace(&image, &boxes, &[], &TraceOptions::default());
    // No wire counts for the box next to its own.
    assert_eq!(parts(&plain), [vec![0, 1], vec![2, 4], vec![3, 5]]);
    assert_eq!(plain.crossings.len(), 2);
    let mut options = TraceOptions::default();
    options.crossings.push(CrossingChoice {
        at: Point::new(278.0, 202.0),
        connected: true,
    });
    let t = trace(&image, &boxes, &[], &options);
    assert_eq!(parts(&t), [vec![0, 1, 2, 4], vec![3, 5]]);
    let decided: Vec<bool> = t.crossings.iter().map(|c| c.decided).collect();
    assert_eq!(decided.iter().filter(|d| **d).count(), 1, "{t:?}");
}

#[test]
fn boxes_that_touch_are_marked() {
    let image = page(400, 200, &[[70, 100, 330, 100]]);
    let boxes = [
        Rect::new(60.0, 60.0, 200.0, 140.0),
        Rect::new(201.0, 60.0, 340.0, 140.0),
    ];
    let t = trace(&image, &boxes, &[], &TraceOptions::default());
    assert_eq!(parts(&t), [vec![0, 1]]);
    assert!(t.nets[0].touching);
}

#[test]
fn a_large_photo_is_reduced_without_overflow() {
    let image = GrayImage::new(5000, 5000, vec![255; 25_000_000]).unwrap();
    let (small, _) = image.reduced(1);
    assert_eq!(small.pixels(), [255]);
}
