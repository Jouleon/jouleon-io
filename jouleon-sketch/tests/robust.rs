//! Any picture and any boxes are valid input: no panic, finite coordinates, valid indices.

use jouleon_sketch::{trace, CrossingChoice, GapTo, GrayImage, Point, Rect, TraceOptions};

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
        let options = TraceOptions {
            crossings: (0..round % 3)
                .map(|i| CrossingChoice {
                    at: Point::new(r.up_to(200) as f32, r.up_to(200) as f32),
                    connected: i == 0,
                })
                .collect(),
        };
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
