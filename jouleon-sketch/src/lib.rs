//! # jouleon-sketch
//!
//! Finds the wires in the photo of a hand-drawn circuit (plan `docs/roadmap/hand-drawn-schematics.md`
//! in the umbrella repo jouleon/jouleon). Somebody else says where the parts are: the user by
//! tapping, a language model, or later a detector on the device. This crate only follows the pen
//! strokes between the part boxes ([`trace`]):
//!
//! 1. local threshold (shadows do no harm); the pattern of squared or lined paper is removed;
//! 2. the ink inside the part boxes and labels is left out;
//! 3. thinning to a skeleton and its graph of strokes and branches;
//! 4. T-joints connect; two wires that cross connect only with a dot;
//! 5. contacts of the wires with the part boxes.
//!
//! Nothing is corrected silently: crossings and gaps are reported for the user to decide
//! ([`Trace::crossings`], [`Trace::gaps`]). The crate knows no part kinds and no values
//! (`jouleon_io::sketch` does), has no I/O, no threads and no dependencies besides `serde`, and
//! never panics on any picture.

mod graph;
mod image;
mod ink;
mod trace;

pub use image::{GrayImage, ImageError, Point, Rect, MAX_PIXELS};
pub use trace::{
    trace, Contact, Crossing, CrossingChoice, Gap, GapTo, Net, Trace, TraceOptions, SMALL_SIDE,
    WORKING_SIDE,
};
