//! Surrogate models of an expensive kernel and surrogate-assisted minimisation.
//!
//! The kernel (a Jouleon project run in `jouleon-io`) is expensive; a surrogate model learns
//! its objective and constraint values from a few kernel evaluations and proposes where the
//! kernel should look next. No physics lives here: the kernel is a caller-supplied batch
//! oracle, and only kernel-evaluated points are ever reported as results. Surrogate values are
//! estimates for ranking candidates and for showing "estimate vs kernel".
//!
//! - [`InputScaling`] / [`OutputScaling`]: parameters to [−1, 1] (log-scaled over more than
//!   one decade), outputs standardised.
//! - [`SurrogateModel`]: `fit` / `predict` (mean and std per output) in normalised units, with
//!   [`RbfModel`] (cubic RBF, dependency-free baseline) and [`MlpEnsemble`] (5 Burn MLPs).
//! - [`surrogate_minimize`]: Latin hypercube start sample, fit, search on the surrogate, kernel
//!   check of the best and the most uncertain candidates, repeat until kernel and prediction
//!   agree (docs/surrogate.md).
//! - [`surrogate_minimize_with_cheap_model`]: the same with a cheap, less exact model of the kernel; the
//!   surrogate then learns the deviation from it and needs fewer kernel runs.
//!
//! No I/O, no threads, no global state; builds for aarch64-linux-android and wasm32.

mod linalg;
mod mlp;
mod rbf;
mod rng;
mod scaling;
mod search;

use jouleon_core::{Error, Result};
use serde::{Deserialize, Serialize};

pub use mlp::{MlpEnsemble, MlpOptions};
pub use rbf::{RbfModel, RBF_RIDGE};
pub use scaling::{AxisScaling, InputScaling, OutputScaling};
pub use search::{
    surrogate_minimize, surrogate_minimize_with_cheap_model, BatchOracle, CheckRole,
    SurrogateEstimate, SurrogateOptions, SurrogatePhase, SurrogateProgress, SurrogateRecord,
    SurrogateResult, MAX_PARAMETERS,
};

/// Prediction of a surrogate model at one point, in the units the model was fitted in
/// (standardised outputs inside [`surrogate_minimize`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prediction {
    /// Predicted value per output.
    pub mean: Vec<f64>,
    /// Uncertainty per output (≥ 0, same unit as `mean`); see the model for its meaning.
    pub std: Vec<f64>,
}

/// A surrogate model: fitted on normalised inputs z ∈ [−1, 1]^d (dimensionless) and outputs
/// y (n rows of k values, usually standardised), predicts mean and uncertainty per output.
///
/// The surrogate loop only talks to this trait, so a new model (or a Burn update) touches its
/// own module only.
pub trait SurrogateModel {
    /// Fits the model to the rows `z` (n points of d coordinates) and `y` (n rows of k
    /// outputs), replacing an earlier fit.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidParameter`] for empty or inconsistent data or too few points;
    /// [`Error::NoConvergence`] when the fit breaks down numerically.
    fn fit(&mut self, z: &[Vec<f64>], y: &[Vec<f64>]) -> Result<()>;

    /// Predictions at the points `z` (each of d coordinates), in input order.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidParameter`] before a fit or for a point of the wrong length.
    fn predict(&self, z: &[Vec<f64>]) -> Result<Vec<Prediction>>;
}

/// Which surrogate model [`surrogate_minimize`] fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    /// Cubic RBF interpolation with linear tail ([`RbfModel`]).
    #[default]
    Rbf,
    /// Ensemble of Burn MLPs ([`MlpEnsemble`]).
    Mlp,
}

/// Checks training data: at least one row, equal lengths, finite values. Returns (n, d, k).
pub(crate) fn check_data(z: &[Vec<f64>], y: &[Vec<f64>]) -> Result<(usize, usize, usize)> {
    let n = z.len();
    if n == 0 || y.len() != n {
        return Err(Error::InvalidParameter(format!(
            "surrogate fit needs equal, non-zero numbers of input and output rows ({n}, {})",
            y.len()
        )));
    }
    let (d, k) = (z[0].len(), y[0].len());
    if d == 0 || k == 0 {
        return Err(Error::InvalidParameter(
            "surrogate fit needs at least one input and one output".into(),
        ));
    }
    let bad = z
        .iter()
        .any(|r| r.len() != d || r.iter().any(|v| !v.is_finite()))
        || y.iter()
            .any(|r| r.len() != k || r.iter().any(|v| !v.is_finite()));
    if bad {
        return Err(Error::InvalidParameter(
            "surrogate fit: rows of unequal length or non-finite values".into(),
        ));
    }
    Ok((n, d, k))
}
