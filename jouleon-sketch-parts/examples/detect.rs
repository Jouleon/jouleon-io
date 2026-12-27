//! Finds the parts in grey pictures (binary PGM, 8 bit) and prints one JSON line per picture:
//! `[class, x0, y0, x1, y1, score, second class, its score, side of the first pin, its share]` for
//! every box, classes and sides as numbers. Used by `training/evaluate.py`.
//!
//! `cargo run --release -p jouleon-sketch-parts --example detect -- a.pgm b.pgm`

use jouleon_sketch::GrayImage;
use jouleon_sketch_parts::Detector;

/// The picture of a PGM file without comments.
fn pgm(bytes: &[u8]) -> Option<GrayImage> {
    let mut at = 0;
    let mut word = || {
        let rest = bytes.get(at..)?;
        let n = rest.iter().position(u8::is_ascii_whitespace)?;
        at += n + 1;
        std::str::from_utf8(&rest[..n]).ok()
    };
    if word()? != "P5" {
        return None;
    }
    let (w, h) = (word()?.parse().ok()?, word()?.parse().ok()?);
    if word()? != "255" {
        return None;
    }
    GrayImage::new(w, h, bytes.get(at..)?.to_vec()).ok()
}

fn main() {
    let detector = Detector::new();
    for path in std::env::args().skip(1) {
        let image = std::fs::read(&path).ok().and_then(|b| pgm(&b));
        let Some(image) = image else {
            eprintln!("{path}: no 8-bit binary PGM");
            std::process::exit(1);
        };
        let boxes: Vec<String> = detector
            .detect(&image)
            .iter()
            .map(|f| {
                format!(
                    "[{}, {:.1}, {:.1}, {:.1}, {:.1}, {:.4}, {}, {:.4}, {}, {:.4}]",
                    f.class as u8,
                    f.area.x0,
                    f.area.y0,
                    f.area.x1,
                    f.area.y1,
                    f.score,
                    f.second.0 as u8,
                    f.second.1,
                    f.first_pin.0 as u8,
                    f.first_pin.1
                )
            })
            .collect();
        println!("[{}]", boxes.join(", "));
    }
}
