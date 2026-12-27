//! Any picture is valid input: no panic, boxes inside of the picture, scores between 0 and 1.

use jouleon_sketch::GrayImage;
use jouleon_sketch_parts::Detector;

/// xorshift64: reproducible noise without a dependency.
fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut s = seed;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 32) as u8
    };
    (0..n).map(|_| next()).collect()
}

fn check(detector: &Detector, w: u32, h: u32, px: Vec<u8>) -> usize {
    let found = detector.detect(&GrayImage::new(w, h, px).unwrap());
    for f in &found {
        let a = f.area;
        assert!(
            0.0 <= a.x0 && a.x0 < a.x1 && a.x1 <= w as f32,
            "{w}×{h}: {a:?}"
        );
        assert!(
            0.0 <= a.y0 && a.y0 < a.y1 && a.y1 <= h as f32,
            "{w}×{h}: {a:?}"
        );
        assert!((0.0..=1.0).contains(&f.score) && f.second.1 <= f.score);
        assert!((0.25..=1.0).contains(&f.first_pin.1));
        assert_ne!(f.class, f.second.0);
    }
    assert!(found.windows(2).all(|p| p[0].score >= p[1].score));
    found.len()
}

#[test]
fn any_size_and_content() {
    let d = Detector::new();
    for (i, (w, h)) in [(1, 1), (1, 300), (300, 1), (31, 33), (257, 90)]
        .into_iter()
        .enumerate()
    {
        let n = (w * h) as usize;
        check(&d, w, h, noise(i as u64 + 1, n));
        check(&d, w, h, vec![0; n]);
        check(&d, w, h, vec![255; n]);
    }
    // Far longer than wide, and larger than the size the network works at.
    check(&d, 3000, 40, noise(9, 120_000));
}

#[test]
fn an_empty_sheet_has_no_parts() {
    let d = Detector::new();
    // Paper with a shadow from one corner to the other.
    let px = (0..480 * 640)
        .map(|i| (150 + (i % 480) / 12 + i / 480 / 14) as u8)
        .collect();
    assert_eq!(check(&d, 480, 640, px), 0);
}
