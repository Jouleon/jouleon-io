//! Grey images and pixel geometry.

use serde::{Deserialize, Serialize};

/// Largest accepted image, pixels (width · height). A phone photo has 12 to 50 million.
pub const MAX_PIXELS: usize = 100_000_000;

/// A point in the photo, px (x to the right, y downwards, origin at the top left corner).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Point {
    /// x in px.
    pub x: f32,
    /// y in px, downwards.
    pub y: f32,
}

impl Point {
    /// The point (`x`, `y`) in px.
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Distance to `o` in px.
    pub fn distance(self, o: Point) -> f32 {
        (self.x - o.x).hypot(self.y - o.y)
    }
}

/// An axis-parallel rectangle in the photo, px, with `x0` ≤ `x1` and `y0` ≤ `y1` after
/// [`Rect::ordered`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    /// Left edge, px.
    pub x0: f32,
    /// Top edge, px.
    pub y0: f32,
    /// Right edge, px.
    pub x1: f32,
    /// Bottom edge, px.
    pub y1: f32,
}

impl Rect {
    /// The rectangle from its edges, px.
    pub const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    /// The same rectangle with ordered edges; non-finite edges become 0.
    pub fn ordered(self) -> Self {
        let f = |v: f32| if v.is_finite() { v } else { 0.0 };
        let (a, b, c, d) = (f(self.x0), f(self.x1), f(self.y0), f(self.y1));
        Self::new(a.min(b), c.min(d), a.max(b), c.max(d))
    }

    /// Centre, px.
    pub fn center(self) -> Point {
        Point::new(0.5 * (self.x0 + self.x1), 0.5 * (self.y0 + self.y1))
    }

    /// Width in px.
    pub fn width(self) -> f32 {
        self.x1 - self.x0
    }

    /// Height in px.
    pub fn height(self) -> f32 {
        self.y1 - self.y0
    }

    /// True for a point inside or on the edge.
    pub fn contains(self, p: Point) -> bool {
        p.x >= self.x0 && p.x <= self.x1 && p.y >= self.y0 && p.y <= self.y1
    }

    /// Distance of `p` to the rectangle in px, 0 inside.
    pub fn distance(self, p: Point) -> f32 {
        let dx = (self.x0 - p.x).max(p.x - self.x1).max(0.0);
        let dy = (self.y0 - p.y).max(p.y - self.y1).max(0.0);
        dx.hypot(dy)
    }
}

/// Why pixels were refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    /// Width or height is 0, or there are more than [`MAX_PIXELS`] pixels.
    Size {
        /// Width in px.
        width: u32,
        /// Height in px.
        height: u32,
    },
    /// The buffer does not hold width · height pixels.
    Length {
        /// Bytes needed.
        expected: usize,
        /// Bytes given.
        found: usize,
    },
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImageError::Size { width, height } => write!(
                f,
                "image of {width} × {height} px: must have 1 to {MAX_PIXELS} pixels"
            ),
            ImageError::Length { expected, found } => {
                write!(f, "image data has {found} bytes, needs {expected}")
            }
        }
    }
}

impl std::error::Error for ImageError {}

/// A grey image: one byte per pixel, row by row, 0 = black, 255 = white.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

fn checked(width: u32, height: u32) -> Result<usize, ImageError> {
    (width as usize)
        .checked_mul(height as usize)
        .filter(|n| (1..=MAX_PIXELS).contains(n))
        .ok_or(ImageError::Size { width, height })
}

impl GrayImage {
    /// An image from `width` · `height` grey values.
    ///
    /// # Errors
    ///
    /// [`ImageError`] for an empty or too large image or a buffer of the wrong length.
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, ImageError> {
        let expected = checked(width, height)?;
        if pixels.len() != expected {
            return Err(ImageError::Length {
                expected,
                found: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// An image from RGBA bytes (4 per pixel); alpha blends towards white paper. Grey is the
    /// luma of Rec. 601 (0.299 R + 0.587 G + 0.114 B).
    ///
    /// # Errors
    ///
    /// As [`GrayImage::new`].
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Self, ImageError> {
        let n = checked(width, height)?;
        if rgba.len() != 4 * n {
            return Err(ImageError::Length {
                expected: 4 * n,
                found: rgba.len(),
            });
        }
        let pixels = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let y = 299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2]);
                let a = u32::from(p[3]);
                ((y * a / 1000 + 255 * (255 - a)) / 255) as u8
            })
            .collect();
        Self::new(width, height, pixels)
    }

    /// Width in px.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in px.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Grey values, row by row.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The image reduced so that its longer side has at most `side` px (area average), and the
    /// factor from its pixels to those of `self` (≥ 1).
    pub fn reduced(&self, side: u32) -> (GrayImage, f32) {
        let long = self.width.max(self.height);
        if long <= side.max(1) {
            return (self.clone(), 1.0);
        }
        let k = f64::from(long) / f64::from(side.max(1));
        let size = |n: u32| ((f64::from(n) / k).round() as u32).max(1);
        let (w, h) = (size(self.width), size(self.height));
        // Area average with whole source pixels: every target pixel averages the source pixels
        // whose index falls into its cell (at least one, since k ≥ 1).
        let cell = |i: u32, n: u32, src: u32| {
            let a = (u64::from(i) * u64::from(src) / u64::from(n)) as usize;
            let b = (u64::from(i + 1) * u64::from(src) / u64::from(n)) as usize;
            (a, b.max(a + 1).min(src as usize))
        };
        let xs: Vec<(usize, usize)> = (0..w).map(|x| cell(x, w, self.width)).collect();
        let mut pixels = Vec::with_capacity(w as usize * h as usize);
        for y in 0..h {
            let (y0, y1) = cell(y, h, self.height);
            for &(x0, x1) in &xs {
                let mut sum = 0u32;
                for yy in y0..y1 {
                    let row = yy * self.width as usize;
                    sum += self.pixels[row + x0..row + x1]
                        .iter()
                        .map(|&p| u32::from(p))
                        .sum::<u32>();
                }
                pixels.push((sum / ((y1 - y0) * (x1 - x0)) as u32) as u8);
            }
        }
        (
            GrayImage {
                width: w,
                height: h,
                pixels,
            },
            self.width as f32 / w as f32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_wrong_sizes() {
        assert!(GrayImage::new(0, 3, vec![]).is_err());
        assert!(GrayImage::new(u32::MAX, u32::MAX, vec![]).is_err());
        assert!(GrayImage::new(2, 2, vec![0; 3]).is_err());
        assert!(GrayImage::from_rgba(1, 1, &[0; 3]).is_err());
    }

    #[test]
    fn rgba_is_luma_over_white() {
        let i =
            GrayImage::from_rgba(3, 1, &[0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0]).unwrap();
        assert_eq!(i.pixels(), [0, 255, 255]);
    }

    #[test]
    fn reduction_averages() {
        let i = GrayImage::new(4, 2, vec![0, 100, 200, 200, 100, 200, 200, 200]).unwrap();
        let (r, k) = i.reduced(2);
        assert_eq!((r.width(), r.height(), k), (2, 1, 2.0));
        assert_eq!(r.pixels(), [100, 200]);
        assert_eq!(i.reduced(4).1, 1.0);
    }
}
