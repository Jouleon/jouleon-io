//! The network: plain convolutions, computed here. Layers and their order are those of
//! `training/model.py`, with the batch normalisation folded into the weights by
//! `training/export.py`.

/// A stack of `c` pictures of `w` × `h` values, one after the other.
#[derive(Debug, Clone)]
pub(crate) struct Map {
    pub c: usize,
    pub w: usize,
    pub h: usize,
    pub v: Vec<f32>,
}

impl Map {
    fn new(c: usize, w: usize, h: usize) -> Self {
        let v = vec![0.0; c * w * h];
        Self { c, w, h, v }
    }

    fn row(&self, c: usize, y: usize) -> &[f32] {
        let a = (c * self.h + y) * self.w;
        &self.v[a..a + self.w]
    }

    /// Value of picture `c` at (`x`, `y`).
    pub fn at(&self, c: usize, x: usize, y: usize) -> f32 {
        self.v[(c * self.h + y) * self.w + x]
    }

    fn relu(mut self) -> Self {
        self.v.iter_mut().for_each(|v| *v = v.max(0.0));
        self
    }

    fn plus(mut self, o: &Map) -> Self {
        self.v.iter_mut().zip(&o.v).for_each(|(a, b)| *a += b);
        self
    }

    /// Twice the size, every value four times.
    fn doubled(&self) -> Self {
        let mut out = Map::new(self.c, 2 * self.w, 2 * self.h);
        for (row, two) in self
            .v
            .chunks_exact(self.w)
            .zip(out.v.chunks_exact_mut(4 * self.w))
        {
            let (a, b) = two.split_at_mut(2 * self.w);
            for (v, pair) in row.iter().zip(a.as_chunks_mut::<2>().0) {
                *pair = [*v; 2];
            }
            b.copy_from_slice(a);
        }
        out
    }
}

/// A convolution with k × k weights (k = 1 or 3), zeros around the picture, and an offset.
#[derive(Debug, Clone)]
struct Conv {
    from: usize,
    to: usize,
    k: usize,
    step: usize,
    /// to · from · k · k values.
    weights: Vec<f32>,
    offsets: Vec<f32>,
}

impl Conv {
    fn run(&self, x: &Map) -> Map {
        debug_assert_eq!(x.c, self.from);
        if self.k == 1 {
            self.points(x)
        } else {
            self.squares(x)
        }
    }

    fn points(&self, x: &Map) -> Map {
        let mut out = Map::new(self.to, x.w, x.h);
        let n = x.w * x.h;
        for (o, dst) in out.v.chunks_exact_mut(n).enumerate() {
            dst.fill(self.offsets[o]);
            let w = &self.weights[o * self.from..(o + 1) * self.from];
            for (w, src) in w.iter().zip(x.v.chunks_exact(n)) {
                dst.iter_mut().zip(src).for_each(|(d, s)| *d += w * s);
            }
        }
        out
    }

    fn squares(&self, x: &Map) -> Map {
        // Sizes are even wherever the step is 2 (see `Net::run`).
        let (w, h) = (x.w.div_ceil(self.step), x.h.div_ceil(self.step));
        let mut out = Map::new(self.to, w, h);
        // The three rows of every input picture around y, each with a zero at both ends, and for
        // step 2 the picture's columns split into the ones under the left, middle and right weight.
        let wide = x.w + 2;
        let mut rows = vec![0.0f32; self.from * 3 * wide];
        let mut lanes = vec![0.0f32; if self.step == 1 { 0 } else { self.from * 9 * w }];
        for y in 0..h {
            let mid = y * self.step;
            for c in 0..self.from {
                for (j, dst) in rows[c * 3 * wide..(c + 1) * 3 * wide]
                    .chunks_exact_mut(wide)
                    .enumerate()
                {
                    match (mid + j).checked_sub(1).filter(|r| *r < x.h) {
                        Some(r) => dst[1..=x.w].copy_from_slice(x.row(c, r)),
                        None => dst.fill(0.0),
                    }
                }
            }
            if self.step == 2 {
                for (lane, row) in lanes.chunks_exact_mut(3 * w).zip(rows.chunks_exact(wide)) {
                    for (i, lane) in lane.chunks_exact_mut(w).enumerate() {
                        let every = row[i..].iter().step_by(2);
                        lane.iter_mut().zip(every).for_each(|(d, s)| *d = *s);
                    }
                }
            }
            for o in 0..self.to {
                let a = (o * h + y) * w;
                let dst = &mut out.v[a..a + w];
                dst.fill(self.offsets[o]);
                let k = &self.weights[o * self.from * 9..(o + 1) * self.from * 9];
                for (c, k) in k.as_chunks::<9>().0.iter().enumerate() {
                    if self.step == 1 {
                        let r = &rows[c * 3 * wide..(c + 1) * 3 * wide];
                        let (r0, r) = r.split_at(wide);
                        let (r1, r2) = r.split_at(wide);
                        add9(
                            dst,
                            k,
                            [
                                r0,
                                &r0[1..],
                                &r0[2..],
                                r1,
                                &r1[1..],
                                &r1[2..],
                                r2,
                                &r2[1..],
                                &r2[2..],
                            ],
                        );
                    } else {
                        let l = &lanes[c * 9 * w..(c + 1) * 9 * w];
                        add9(dst, k, std::array::from_fn(|i| &l[i * w..]));
                    }
                }
            }
        }
        out
    }
}

/// `dst[x] += Σ k[i] · s[i][x]`, nine lanes at once so that the compiler can use vector
/// instructions.
#[inline]
fn add9(dst: &mut [f32], k: &[f32; 9], s: [&[f32]; 9]) {
    let n = dst.len();
    let s: [&[f32]; 9] = s.map(|s| &s[..n]);
    for x in 0..n {
        dst[x] += k[0] * s[0][x]
            + k[1] * s[1][x]
            + k[2] * s[2][x]
            + k[3] * s[3][x]
            + k[4] * s[4][x]
            + k[5] * s[5][x]
            + k[6] * s[6][x]
            + k[7] * s[7][x]
            + k[8] * s[8][x];
    }
}

/// Channels of the five stages; every stage halves the size.
const STAGES: [(usize, usize); 5] = [(16, 0), (32, 1), (64, 2), (128, 3), (192, 2)];
/// Channels of the part that joins the stages again.
const JOINED: usize = 96;
/// Values per output cell: 16 classes, 4 box edges, 4 sides.
pub(crate) const OUTPUTS: usize = crate::CLASSES + 8;
/// Pixels per output cell.
pub(crate) const CELL: usize = 8;
/// Width and height of the input are multiples of this.
pub(crate) const MULTIPLE: usize = 32;

/// (from, to, k, step) of all convolutions in the order of the weight file.
fn plan() -> Vec<(usize, usize, usize, usize)> {
    let mut p = Vec::new();
    let mut from = 1;
    for (c, blocks) in STAGES {
        p.push((from, c, 3, 2));
        p.extend(std::iter::repeat_n((c, c, 3, 1), 2 * blocks));
        from = c;
    }
    for i in [4, 3, 2] {
        p.push((STAGES[i].0, JOINED, 1, 1));
    }
    p.extend(std::iter::repeat_n((JOINED, JOINED, 3, 1), 6));
    p.push((JOINED, OUTPUTS, 1, 1));
    p
}

/// The network with its weights.
#[derive(Debug, Clone)]
pub(crate) struct Net {
    layers: Vec<Conv>,
}

/// First bytes of a weight file.
const MAGIC: &[u8; 8] = b"JSKPART1";

impl Net {
    /// Reads a weight file: [`MAGIC`], then per convolution and output channel the offset (f32),
    /// the scale (f32) and the weights divided by the scale (i8), little endian. `None` if the
    /// length does not fit.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let mut rest = bytes.strip_prefix(MAGIC)?;
        let mut take = |n: usize| {
            let (a, b) = rest.split_at_checked(n)?;
            rest = b;
            Some(a)
        };
        let float = |b: &[u8]| b.try_into().ok().map(f32::from_le_bytes);
        let mut layers = Vec::new();
        for (from, to, k, step) in plan() {
            let n = from * k * k;
            let mut weights = Vec::with_capacity(to * n);
            let mut offsets = Vec::with_capacity(to);
            for _ in 0..to {
                offsets.push(float(take(4)?)?);
                let scale = float(take(4)?)?;
                let w = take(n)?.iter();
                weights.extend(w.map(|b| f32::from(i8::from_le_bytes([*b])) * scale));
            }
            layers.push(Conv {
                from,
                to,
                k,
                step,
                weights,
                offsets,
            });
        }
        rest.is_empty().then_some(Self { layers })
    }

    /// `ink` has `w` × `h` values, both multiples of [`MULTIPLE`]. The result has [`OUTPUTS`]
    /// pictures of `w / 8` × `h / 8` cells.
    pub fn run(&self, ink: Vec<f32>, w: usize, h: usize) -> Map {
        debug_assert!(
            w.is_multiple_of(MULTIPLE) && h.is_multiple_of(MULTIPLE) && ink.len() == w * h
        );
        let mut next = self.layers.iter();
        let mut conv = |x: &Map| match next.next() {
            Some(l) => l.run(x),
            None => x.clone(),
        };
        let mut x = Map { c: 1, w, h, v: ink };
        // The third and the fourth stage are joined again below.
        let mut kept = Vec::new();
        for (i, (_, blocks)) in STAGES.into_iter().enumerate() {
            x = conv(&x).relu();
            for _ in 0..blocks {
                let a = conv(&x).relu();
                x = conv(&a).plus(&x).relu();
            }
            if i == 2 || i == 3 {
                kept.push(x.clone());
            }
        }
        let deep = conv(&x).relu();
        let middle = conv(&kept[1]).relu();
        let fine = conv(&kept[0]).relu();
        let y = conv(&deep.doubled().plus(&middle)).relu();
        let mut y = conv(&y.doubled().plus(&fine)).relu();
        for _ in 0..2 {
            let a = conv(&y).relu();
            y = conv(&a).plus(&y).relu();
        }
        conv(&y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The convolution written as its definition.
    fn slow(c: &Conv, x: &Map) -> Vec<f32> {
        let (w, h) = (x.w.div_ceil(c.step), x.h.div_ceil(c.step));
        let r = (c.k / 2) as isize;
        let mut out = Vec::new();
        for o in 0..c.to {
            for y in 0..h {
                for px in 0..w {
                    let mut s = c.offsets[o];
                    for i in 0..c.from {
                        for a in 0..c.k {
                            for b in 0..c.k {
                                let yy = (y * c.step + a) as isize - r;
                                let xx = (px * c.step + b) as isize - r;
                                if yy < 0 || xx < 0 || yy >= x.h as isize || xx >= x.w as isize {
                                    continue;
                                }
                                s += c.weights[((o * c.from + i) * c.k + a) * c.k + b]
                                    * x.at(i, xx as usize, yy as usize);
                            }
                        }
                    }
                    out.push(s);
                }
            }
        }
        out
    }

    #[test]
    fn convolutions_match_their_definition() {
        let mut seed = 7u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        for (k, step, w, h) in [
            (1, 1, 5, 3),
            (3, 1, 7, 5),
            (3, 1, 1, 1),
            (3, 2, 8, 6),
            (3, 2, 2, 2),
        ] {
            let x = Map {
                c: 3,
                w,
                h,
                v: (0..3 * w * h).map(|_| random()).collect(),
            };
            let c = Conv {
                from: 3,
                to: 2,
                k,
                step,
                weights: (0..6 * k * k).map(|_| random()).collect(),
                offsets: vec![0.5, -0.25],
            };
            for (a, b) in c.run(&x).v.iter().zip(slow(&c, &x)) {
                assert!((a - b).abs() < 1e-5, "k {k}, step {step}: {a} {b}");
            }
        }
    }

    /// The whole network against PyTorch (`training/reference.py`).
    #[test]
    fn the_network_matches_pytorch() {
        let text = include_str!("../tests/data/network.json");
        let reference: serde_json::Value = serde_json::from_str(text).unwrap();
        let expected: Vec<Vec<f32>> = serde_json::from_value(reference["output"].clone()).unwrap();
        let (w, h) = (96, 64);
        let ink = (0..h).flat_map(|y| (0..w).map(move |x| ((7 * x + 13 * y + x * y) % 32) as f32));
        let ink = ink.map(|v| v / 32.0).collect();
        let out = Net::read(crate::WEIGHTS).unwrap().run(ink, w, h);
        assert_eq!((out.c, out.w, out.h), (expected.len(), w / CELL, h / CELL));
        for (i, (a, b)) in out.v.iter().zip(expected.concat()).enumerate() {
            assert!((a - b).abs() < 1e-3, "value {i}: {a}, PyTorch {b}");
        }
    }

    #[test]
    fn a_damaged_file_is_refused() {
        assert!(Net::read(b"").is_none());
        assert!(Net::read(MAGIC).is_none());
        let good = crate::WEIGHTS;
        assert!(Net::read(good).is_some());
        assert!(Net::read(&good[..good.len() - 1]).is_none());
        let longer = [good, &[0]].concat();
        assert!(Net::read(&longer).is_none());
    }
}
