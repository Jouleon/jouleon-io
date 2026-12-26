//! From grey values to an ink mask: local threshold, squared and lined paper, stroke width.

use crate::image::GrayImage;

/// A binary image, `true` = ink.
#[derive(Debug, Clone)]
pub(crate) struct Mask {
    pub w: usize,
    pub h: usize,
    pub px: Vec<bool>,
}

impl Mask {
    #[cfg(test)]
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![false; w * h],
        }
    }

    /// The pixel, `false` outside.
    pub fn at(&self, x: i32, y: i32) -> bool {
        x >= 0
            && y >= 0
            && (x as usize) < self.w
            && (y as usize) < self.h
            && self.px[y as usize * self.w + x as usize]
    }

    /// Dilation (`grow`) or erosion by a square of (2r + 1) px; outside counts as paper for the
    /// dilation and as ink for the erosion, so a closing leaves the border unchanged.
    fn square(&self, r: usize, grow: bool) -> Mask {
        // Separable: a run-length pass along rows, then along columns.
        let pass = |src: &[bool], n_lines: usize, len: usize, step: usize, stride: usize| {
            let mut out = vec![!grow; src.len()];
            for l in 0..n_lines {
                let base = l * stride;
                for i in 0..len {
                    if src[base + i * step] == grow {
                        let a = i.saturating_sub(r);
                        let b = (i + r).min(len - 1);
                        for j in a..=b {
                            out[base + j * step] = grow;
                        }
                    }
                }
            }
            out
        };
        let rows = pass(&self.px, self.h, self.w, 1, self.w);
        let px = pass(&rows, self.w, self.h, self.w, 1);
        Mask { px, ..*self }
    }

    /// Morphological closing: fills gaps of up to 2r px.
    pub fn closed(&self, r: usize) -> Mask {
        if r == 0 {
            return self.clone();
        }
        self.square(r, true).square(r, false)
    }

    /// Grows the ink by up to `steps` px, only onto ink of `within`.
    fn regrow(&mut self, within: &Mask, steps: usize) {
        let mut front: Vec<usize> = (0..self.px.len()).filter(|i| self.px[*i]).collect();
        for _ in 0..steps {
            let mut next = Vec::new();
            for i in front {
                let (x, y) = ((i % self.w) as i32, (i / self.w) as i32);
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    if within.at(x + dx, y + dy) && !self.at(x + dx, y + dy) {
                        let j = (y + dy) as usize * self.w + (x + dx) as usize;
                        self.px[j] = true;
                        next.push(j);
                    }
                }
            }
            front = next;
        }
    }

    /// Fraction of ink pixels, 0 to 1.
    pub fn fraction(&self) -> f64 {
        self.px.iter().filter(|p| **p).count() as f64 / self.px.len().max(1) as f64
    }

    /// Typical stroke width in px: median over the ink pixels (every second row and column) of
    /// the shorter of the horizontal and the vertical run through the pixel. Runs over three times
    /// the median by length do not count: the edge of a dark table beside the paper is no stroke.
    pub fn stroke_width(&self) -> f32 {
        let mut hist = [0usize; 64];
        let run = |x: usize, y: usize, dx: i32, dy: i32| {
            let mut n = 1usize;
            for s in [-1, 1] {
                let (mut a, mut b) = (x as i32 + s * dx, y as i32 + s * dy);
                while n < 63 && self.at(a, b) {
                    n += 1;
                    a += s * dx;
                    b += s * dy;
                }
            }
            n
        };
        for y in (0..self.h).step_by(2) {
            for x in (0..self.w).step_by(2) {
                if self.px[y * self.w + x] {
                    hist[run(x, y, 1, 0).min(run(x, y, 0, 1)).min(63)] += 1;
                }
            }
        }
        let median = |weight: &dyn Fn(usize) -> f64| {
            let total: f64 = (1..64).map(weight).sum();
            let mut seen = 0.0;
            (1..64).find(|n| {
                seen += weight(*n);
                total > 0.0 && 2.0 * seen >= total
            })
        };
        let by_length = median(&|n| hist[n] as f64 / n as f64).unwrap_or(1);
        let near = |n: usize| {
            if n <= 3 * by_length {
                hist[n] as f64
            } else {
                0.0
            }
        };
        median(&near).unwrap_or(1) as f32
    }
}

/// The ink of a photo.
pub(crate) struct Ink {
    pub mask: Mask,
    /// The paper has a printed pattern (squared or lined) darker than the noise.
    pub pattern: bool,
    /// The pattern could not be separated from the drawing.
    pub pattern_left: bool,
}

/// Darkness of every pixel against its surroundings: local mean minus the pixel (3 × 3 average),
/// grey levels. The local mean makes shadows and uneven light harmless.
fn darkness(img: &GrayImage) -> Vec<i16> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    // Integral image with a zero row and column.
    let mut sum = vec![0u32; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0u32;
        for x in 0..w {
            row += u32::from(img.pixels()[y * w + x]);
            // At most 1600² · 255 < 2³²: `crate::trace` reduces the photo first.
            sum[(y + 1) * (w + 1) + x + 1] = sum[y * (w + 1) + x + 1].wrapping_add(row);
        }
    }
    let mean = |x: usize, y: usize, r: usize| {
        let (x0, x1) = (x.saturating_sub(r), (x + r + 1).min(w));
        let (y0, y1) = (y.saturating_sub(r), (y + r + 1).min(h));
        let s = sum[y1 * (w + 1) + x1]
            .wrapping_sub(sum[y0 * (w + 1) + x1])
            .wrapping_sub(sum[y1 * (w + 1) + x0])
            .wrapping_add(sum[y0 * (w + 1) + x0]);
        s as f32 / ((x1 - x0) * (y1 - y0)) as f32
    };
    let r = (w.max(h) / 80).max(4);
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            out.push((mean(x, y, r) - mean(x, y, 1)).round() as i16);
        }
    }
    out
}

/// True if the counts repeat with a period of 7 to 70 px: normalised autocorrelation with a
/// clear maximum at a lag and again at twice the lag.
fn periodic(profile: &[f32]) -> bool {
    let n = profile.len();
    let mean = profile.iter().sum::<f32>() / n.max(1) as f32;
    let v: Vec<f32> = profile.iter().map(|p| p - mean).collect();
    let power: f32 = v.iter().map(|x| x * x).sum::<f32>() / n.max(1) as f32;
    if power < 1.0 {
        return false;
    }
    let ac = |lag: usize| {
        if lag >= n {
            return 0.0;
        }
        let s: f32 = v[..n - lag].iter().zip(&v[lag..]).map(|(a, b)| a * b).sum();
        s / (n - lag) as f32 / power
    };
    let near = |lag: usize| (lag - 1..=lag + 1).map(ac).fold(f32::MIN, f32::max);
    (7..=70usize.min(n / 3)).any(|lag| {
        let a = ac(lag);
        a > 0.45
            && a >= ac(lag - 1)
            && a >= ac(lag + 1)
            && near(2 * lag) > 0.35
            && ac(lag / 2) < 0.5 * a
    })
}

/// Fraction of the tiles of the page (10 × 10) that show a printed pattern: ink counts per
/// column or per row that repeat. Tiles are small, so a tilted photo does not smear the lines.
fn pattern_share(m: &Mask) -> f64 {
    const N: usize = 10;
    let (tw, th) = (m.w / N, m.h / N);
    if tw < 30 || th < 30 {
        return 0.0;
    }
    // At least three periods must fit: tiles of up to 210 px, overlapping where needed.
    let (sw, sh) = ((tw * 2).min(210).min(m.w), (th * 2).min(210).min(m.h));
    let mut hits = 0;
    for ty in 0..N {
        for tx in 0..N {
            let (x0, y0) = ((tx * tw).min(m.w - sw), (ty * th).min(m.h - sh));
            let mut cols = vec![0f32; sw];
            let mut rows = vec![0f32; sh];
            for y in 0..sh {
                for x in 0..sw {
                    if m.px[(y0 + y) * m.w + x0 + x] {
                        cols[x] += 1.0;
                        rows[y] += 1.0;
                    }
                }
            }
            if periodic(&cols) || periodic(&rows) {
                hits += 1;
            }
        }
    }
    f64::from(hits) / (N * N) as f64
}

/// Share of tiles from which the paper counts as printed.
const PATTERN_SHARE: f64 = 0.3;

/// Separates the ink. The threshold starts above the noise of the paper; if the mask then shows
/// a printed pattern, it rises until the pattern is gone. Paler places right beside clear ink
/// belong to it.
pub(crate) fn find(img: &GrayImage) -> Ink {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let dark = darkness(img);
    // Noise of the paper: median absolute darkness (most pixels are paper).
    let mut hist = [0usize; 256];
    for d in &dark {
        hist[usize::from(d.unsigned_abs().min(255))] += 1;
    }
    let mut seen = 0;
    let noise = hist
        .iter()
        .position(|c| {
            seen += c;
            2 * seen >= dark.len()
        })
        .unwrap_or(0) as i16;
    let start = (6 * noise).clamp(10, 30);
    let mask = |t: i16| Mask {
        w,
        h,
        px: dark.iter().map(|d| *d > t).collect(),
    };
    let first = mask(start);
    if pattern_share(&first) < PATTERN_SHARE {
        // Pale places of the strokes: below the threshold, but right beside clear ink.
        let mut clear = first;
        let steps = (1.8 * clear.stroke_width()).round() as usize;
        clear.regrow(&mask((start * 6 / 10).max(8)), steps);
        return Ink {
            mask: clear,
            pattern: false,
            pattern_left: false,
        };
    }
    let mut t = start;
    while t < 110 {
        t += (t / 6).max(2);
        let m = mask(t);
        if m.fraction() < 0.002 {
            break;
        }
        // Lower limit than for the detection: single squares left over still join wires.
        if pattern_share(&m) < 0.05 {
            // Pale places of the strokes come back where the first mask has ink right beside the
            // stroke.
            let mut strong = mask(t);
            let steps = (1.8 * strong.stroke_width()).round() as usize;
            strong.regrow(&first, steps);
            return Ink {
                mask: strong,
                pattern: true,
                pattern_left: false,
            };
        }
    }
    Ink {
        mask: first,
        pattern: true,
        pattern_left: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> GrayImage {
        let px = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| f(x, y))
            .collect();
        GrayImage::new(w, h, px).unwrap()
    }

    #[test]
    fn a_shadow_is_not_ink() {
        // Brightness falls from 230 to 90 across the page, one dark stroke.
        let i = page(400, 300, |x, y| {
            let paper = 230 - (x * 140 / 400) as u8;
            if (100..103).contains(&y) && x > 20 && x < 380 {
                paper / 3
            } else {
                paper
            }
        });
        let ink = find(&i);
        assert!(!ink.pattern);
        assert!(ink.mask.at(200, 101) && !ink.mask.at(200, 60) && !ink.mask.at(390, 200));
        assert!((2.0..=5.0).contains(&ink.mask.stroke_width()));
    }

    #[test]
    fn squared_paper_is_removed() {
        let i = page(800, 600, |x, y| {
            if (300..304).contains(&y) && (50..750).contains(&x) {
                30
            } else if x % 40 == 0 || y % 40 == 0 {
                175
            } else {
                230
            }
        });
        let ink = find(&i);
        assert!(ink.pattern && !ink.pattern_left);
        assert!(ink.mask.at(410, 302) && !ink.mask.at(410, 360) && !ink.mask.at(440, 410));
    }

    #[test]
    fn closing_fills_small_gaps_only() {
        let mut m = Mask::new(40, 9);
        for x in 5..35 {
            m.px[4 * 40 + x] = !(18..=19).contains(&x) && !(26..=30).contains(&x);
        }
        let c = m.closed(1);
        assert!(c.at(18, 4) && c.at(19, 4) && !c.at(28, 4) && !c.at(4, 4) && !c.at(10, 3));
    }
}
