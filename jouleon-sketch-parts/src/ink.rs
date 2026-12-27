//! The picture the network sees: ink on paper, without shadow and paper colour. The same steps as
//! `ink()` in `training/ink.py`; the network was trained on them.

use jouleon_sketch::GrayImage;

/// Largest value of every window of `k` (odd) pixels along a row, cut at the ends.
fn row_max(src: &[u8], k: usize, dst: &mut [u8], scratch: &mut Vec<u8>) {
    let n = src.len();
    let r = k / 2;
    // van Herk: running maxima of blocks of k, from the left and from the right.
    scratch.clear();
    scratch.resize(2 * n, 0);
    let (left, right) = scratch.split_at_mut(n);
    for (i, v) in src.iter().enumerate() {
        left[i] = if i % k == 0 { *v } else { left[i - 1].max(*v) };
    }
    for i in (0..n).rev() {
        right[i] = if i + 1 == n || (i + 1) % k == 0 {
            src[i]
        } else {
            right[i + 1].max(src[i])
        };
    }
    for (i, d) in dst.iter_mut().enumerate() {
        let (a, b) = (i.saturating_sub(r), (i + r).min(n - 1));
        // A cut window can lie inside one block, where only one of the two runs fits.
        *d = if b - a + 1 == k {
            right[a].max(left[b])
        } else if a == 0 && b < k {
            left[b]
        } else {
            src[a..=b].iter().copied().max().unwrap_or(0)
        };
    }
}

/// Rows to columns.
fn transposed(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0; src.len()];
    for (y, row) in src.chunks_exact(w).enumerate() {
        for (x, v) in row.iter().enumerate() {
            out[x * h + y] = *v;
        }
    }
    out
}

/// `f` on every row, then on every column.
fn both(
    src: &[u8],
    w: usize,
    h: usize,
    mut f: impl FnMut(&[u8], &mut [u8], &mut Vec<u8>),
) -> Vec<u8> {
    let mut scratch = Vec::new();
    let mut pass = |src: &[u8], w: usize| {
        let mut out = vec![0; src.len()];
        for (a, b) in src.chunks_exact(w).zip(out.chunks_exact_mut(w)) {
            f(a, b, &mut scratch);
        }
        out
    };
    let a = transposed(&pass(src, w), w, h);
    transposed(&pass(&a, h), h, w)
}

/// Mean of k × k pixels; the edge pixels are repeated outside.
fn mean(src: &[u8], w: usize, h: usize, k: usize) -> Vec<u8> {
    let r = k / 2;
    let sums = |src: &[u32], w: usize| -> Vec<u32> {
        let mut out = Vec::with_capacity(src.len());
        for row in src.chunks_exact(w) {
            let at = |i: usize| row[i.saturating_sub(r).min(w - 1)];
            let mut s: u32 = (0..k).map(at).sum();
            for x in 0..w {
                out.push(s);
                s = s + at(x + k) - at(x);
            }
        }
        out
    };
    let turn = |src: &[u32], w: usize, h: usize| -> Vec<u32> {
        let mut out = vec![0; src.len()];
        for (y, row) in src.chunks_exact(w).enumerate() {
            for (x, v) in row.iter().enumerate() {
                out[x * h + y] = *v;
            }
        }
        out
    };
    let first: Vec<u32> = src.iter().map(|v| u32::from(*v)).collect();
    let rows = turn(&sums(&first, w), w, h);
    let all = turn(&sums(&rows, h), h, w);
    let n = (k * k) as u32;
    all.iter().map(|s| ((s + n / 2) / n) as u8).collect()
}

/// Ink of every pixel, 0 (paper) to 1 (pen), row by row.
pub(crate) fn ink(image: &GrayImage) -> Vec<f32> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let src = image.pixels();
    let k = ((w.max(h) as f32 / 40.0).round() as usize).max(3) | 1;
    // The paper: closing removes strokes thinner than k, the mean smooths what is left.
    let smooth = mean(src, w, h, 3);
    let wide = both(&smooth, w, h, |a, b, s| row_max(a, k, b, s));
    let inverse: Vec<u8> = wide.iter().map(|v| 255 - v).collect();
    let closed: Vec<u8> = both(&inverse, w, h, |a, b, s| row_max(a, k, b, s))
        .iter()
        .map(|v| 255 - v)
        .collect();
    let paper = mean(&closed, w, h, k);
    // Darkness relative to the paper: a shadow cancels out.
    let dark: Vec<f32> = src
        .iter()
        .zip(&paper)
        .map(|(g, p)| 1.0 - f32::from(*g) / f32::from((*p).max(8)))
        .collect();
    let mut sorted = dark.clone();
    let mut at = |share: f32| {
        let i = ((sorted.len() - 1) as f32 * share) as usize;
        *sorted.select_nth_unstable_by(i, f32::total_cmp).1
    };
    let low = at(0.5);
    let high = at(0.99).max(low + 0.08);
    dark.iter()
        .map(|d| ((d - low) / (high - low)).clamp(0.0, 1.0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_of_all_sizes_find_the_largest_value() {
        let src: Vec<u8> = (0..37u32).map(|i| (i * 97 % 251) as u8).collect();
        for n in [1, 2, 5, 12, 37] {
            for k in [3, 7, 11, 41] {
                let mut dst = vec![0; n];
                row_max(&src[..n], k, &mut dst, &mut Vec::new());
                for (i, d) in dst.iter().enumerate() {
                    let r = k / 2;
                    let want = src[i.saturating_sub(r)..(i + r + 1).min(n)].iter().max();
                    assert_eq!(Some(d), want, "n {n}, k {k}, i {i}");
                }
            }
        }
    }

    #[test]
    fn the_mean_repeats_the_edge() {
        // 3 × 1: (0+0+90)/3, (0+90+30)/3, (90+30+30)/3, the same in y.
        assert_eq!(mean(&[0, 90, 30], 3, 1, 3), [30, 40, 50]);
    }

    /// The picture the network was trained on (`training/ink.py`, OpenCV) against this one.
    #[test]
    fn the_ink_matches_the_training() {
        let text = include_str!("../tests/data/ink.json");
        let reference: serde_json::Value = serde_json::from_str(text).unwrap();
        let expected: Vec<Vec<f32>> = serde_json::from_value(reference["ink"].clone()).unwrap();
        let (w, h) = (240, 160);
        let grey = |x: u32, y: u32| {
            let paper = 220 - x / 2 - y / 4;
            (if (x + 2 * y) % 61 < 3 {
                paper * 2 / 5
            } else {
                paper
            }) as u8
        };
        let px = (0..h).flat_map(|y| (0..w).map(move |x| grey(x, y)));
        let ink = ink(&GrayImage::new(w, h, px.collect()).unwrap());
        assert_eq!((expected.len(), expected[0].len()), (20, 80));
        for (j, row) in expected.iter().enumerate() {
            for (i, e) in row.iter().enumerate() {
                let v = ink[j * 8 * w as usize + i * 3];
                assert!((v - e / 255.0).abs() < 0.01, "{i} {j}: {v}, {e} / 255");
            }
        }
    }

    #[test]
    fn a_shadow_leaves_no_ink_and_a_stroke_does() {
        // Paper from 220 down to 90 to the right, a dark stroke in the middle row.
        let (w, h) = (200u32, 120u32);
        let px = (0..w * h)
            .map(|i| {
                let paper = 220.0 - 130.0 * (i % w) as f32 / w as f32;
                let pen = i / w == 60 && i % w > 20;
                (if pen { 0.3 * paper } else { paper }) as u8
            })
            .collect();
        let ink = ink(&GrayImage::new(w, h, px).unwrap());
        assert!(ink[(60 * w + 100) as usize] > 0.9);
        assert!(ink[(60 * w + 190) as usize] > 0.9);
        let paper = (0..h).filter(|y| y.abs_diff(60) > 3);
        let most = paper
            .flat_map(|y| (0..w).map(move |x| (y * w + x) as usize))
            .map(|i| ink[i])
            .fold(0.0, f32::max);
        assert!(most < 0.2, "{most}");
    }
}
