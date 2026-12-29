//! Radial-basis-function interpolation: the dependency-free comparison model.

use jouleon_core::{Error, Result};

use crate::linalg::Lu;
use crate::{Prediction, SurrogateModel};

/// Ridge term added to the kernel diagonal (dimensionless, standardised outputs). Keeps the
/// system solvable for nearly coincident points and smooths the kernel's own rounding noise
/// (the solver tolerance of a coupled electro-thermal run, about 1e-9 relative) instead of
/// interpolating it.
pub const RBF_RIDGE: f64 = 1e-8;

/// Cubic RBF interpolant with a linear polynomial tail, one per output, with a leave-one-out
/// uncertainty estimate.
///
/// Model (Buhmann, Radial Basis Functions, Cambridge 2003, §2; Gutmann, J. Global Optim. 19
/// (2001) 201–227 for its use in global optimisation):
///
/// ```text
/// s(z) = Σ_i c_i·φ(‖z − z_i‖) + a_0 + Σ_j a_j·z_j,   φ(r) = r³
/// [Φ + λI  P] [c]   [y]
/// [Pᵀ      0] [a] = [0],   Φ_ij = φ(‖z_i − z_j‖), P_i = (1, z_iᵀ), λ = RBF_RIDGE
/// ```
///
/// The cubic kernel is conditionally positive definite of order 2, so the linear tail makes
/// the system uniquely solvable when the points are not all on one hyperplane (needs at least
/// d + 2 distinct points).
///
/// Uncertainty: the leave-one-out residual of every training point from Rippa's formula
/// e_i = c_i / (M⁻¹)_ii (Rippa, Adv. Comput. Math. 11 (1999) 193–210), spread by inverse
/// squared distance weights (Shepard 1968) and scaled with the distance to the nearest
/// training point relative to the mean nearest-neighbour spacing h of the training set:
///
/// ```text
/// σ(z) = sqrt(Σ_i w_i(z)·e_i²) · d_nn(z)/h,   w_i ∝ ‖z − z_i‖⁻²
/// ```
///
/// It is zero at the training points (the interpolant reproduces them), grows linearly away
/// from them and is larger where the interpolant generalises badly. It is a heuristic spread,
/// not a calibrated standard deviation; the loop only uses it to rank candidates.
#[derive(Debug, Clone, Default)]
pub struct RbfModel {
    z: Vec<Vec<f64>>,
    /// Per output: RBF coefficients c (n) followed by the tail a (d + 1).
    coef: Vec<Vec<f64>>,
    /// Per output: leave-one-out residuals (standardised units).
    loo: Vec<Vec<f64>>,
    /// Mean nearest-neighbour distance of the training points (normalised units).
    h: f64,
}

fn dist(a: &[f64], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        .sqrt()
}

impl RbfModel {
    /// Untrained model.
    pub fn new() -> Self {
        RbfModel::default()
    }

    /// Leave-one-out residuals of output `output` at the training points (unit of the fitted outputs), see
    /// the uncertainty above; empty before a fit.
    pub fn leave_one_out(&self, output: usize) -> &[f64] {
        self.loo.get(output).map_or(&[], Vec::as_slice)
    }
}

impl SurrogateModel for RbfModel {
    fn fit(&mut self, z: &[Vec<f64>], y: &[Vec<f64>]) -> Result<()> {
        let (n, d, k) = crate::check_data(z, y)?;
        if n < d + 2 {
            return Err(Error::InvalidParameter(format!(
                "RBF fit needs at least {} points for {d} parameters, got {n}",
                d + 2
            )));
        }
        let m = n + d + 1;
        let mut a = vec![0.0; m * m];
        for i in 0..n {
            for j in 0..n {
                a[i * m + j] = dist(&z[i], &z[j]).powi(3);
            }
            a[i * m + i] += RBF_RIDGE;
            a[i * m + n] = 1.0;
            a[n * m + i] = 1.0;
            for (q, &zq) in z[i].iter().enumerate() {
                a[i * m + n + 1 + q] = zq;
                a[(n + 1 + q) * m + i] = zq;
            }
        }
        let lu = Lu::new(a, m).map_err(|_| {
            Error::InvalidParameter(
                "RBF system is singular (points on one hyperplane or coincident)".into(),
            )
        })?;
        let inv_diag = lu.inverse_diagonal();
        let mut coef = Vec::with_capacity(k);
        let mut loo = Vec::with_capacity(k);
        for out in 0..k {
            let mut rhs: Vec<f64> = y.iter().map(|row| row[out]).collect();
            rhs.resize(m, 0.0);
            let c = lu.solve(&rhs);
            if c.iter().any(|v| !v.is_finite()) {
                return Err(Error::NoConvergence { iterations: 0 });
            }
            loo.push(
                (0..n)
                    .map(|i| {
                        let e = c[i] / inv_diag[i];
                        if e.is_finite() {
                            e
                        } else {
                            0.0
                        }
                    })
                    .collect(),
            );
            coef.push(c);
        }
        let h = (0..n)
            .map(|i| {
                (0..n)
                    .filter(|&j| j != i)
                    .map(|j| dist(&z[i], &z[j]))
                    .fold(f64::INFINITY, f64::min)
            })
            .sum::<f64>()
            / n as f64;
        self.z = z.to_vec();
        self.coef = coef;
        self.loo = loo;
        self.h = if h.is_finite() && h > 0.0 { h } else { 1.0 };
        Ok(())
    }

    fn predict(&self, z: &[Vec<f64>]) -> Result<Vec<Prediction>> {
        if self.coef.is_empty() {
            return Err(Error::InvalidParameter("RBF model is not fitted".into()));
        }
        let n = self.z.len();
        let d = self.z[0].len();
        let mut out = Vec::with_capacity(z.len());
        let mut r = vec![0.0; n];
        for p in z {
            if p.len() != d {
                return Err(Error::InvalidParameter(format!(
                    "RBF predict: point has {} coordinates, model {d}",
                    p.len()
                )));
            }
            for (ri, zi) in r.iter_mut().zip(&self.z) {
                *ri = dist(p, zi);
            }
            let d_nn = r.iter().copied().fold(f64::INFINITY, f64::min);
            let mut mean = Vec::with_capacity(self.coef.len());
            let mut std = Vec::with_capacity(self.coef.len());
            for (c, e) in self.coef.iter().zip(&self.loo) {
                let mut s = c[n];
                for q in 0..d {
                    s += c[n + 1 + q] * p[q];
                }
                for i in 0..n {
                    s += c[i] * r[i].powi(3);
                }
                mean.push(s);
                if d_nn <= 0.0 {
                    std.push(0.0);
                    continue;
                }
                let (mut num, mut den) = (0.0, 0.0);
                for i in 0..n {
                    let w = 1.0 / (r[i] * r[i]);
                    num += w * e[i] * e[i];
                    den += w;
                }
                std.push((num / den).sqrt() * d_nn / self.h);
            }
            out.push(Prediction { mean, std });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The interpolant reproduces a linear function exactly (it is in the polynomial tail,
    /// Buhmann 2003 §2) and the training data (interpolation property).
    #[test]
    fn reproduces_linear_functions_and_data() {
        let z: Vec<Vec<f64>> = jouleon_core::optimize::latin_hypercube(15, 2, 3)
            .into_iter()
            .map(|u| u.iter().map(|v| 2.0 * v - 1.0).collect())
            .collect();
        let f = |p: &[f64]| 0.3 + 1.5 * p[0] - 0.7 * p[1];
        let y: Vec<Vec<f64>> = z.iter().map(|p| vec![f(p), p[0] * p[1]]).collect();
        let mut m = RbfModel::new();
        m.fit(&z, &y).unwrap();
        let pts = vec![vec![0.1, -0.4], vec![0.9, 0.9], z[3].clone()];
        let pr = m.predict(&pts).unwrap();
        for (p, q) in pts.iter().zip(&pr) {
            assert!((q.mean[0] - f(p)).abs() < 1e-6, "{} vs {}", q.mean[0], f(p));
        }
        assert!((pr[2].mean[1] - y[3][1]).abs() < 1e-6);
        assert_eq!(pr[2].std, vec![0.0, 0.0]);
        // Linear output: the leave-one-out residuals vanish, so does the spread.
        assert!(pr[0].std[0] < 1e-6);
    }

    /// Rippa's formula equals the residual of an explicit refit without point i.
    #[test]
    fn rippa_loo_matches_explicit_refit() {
        let z: Vec<Vec<f64>> = jouleon_core::optimize::latin_hypercube(12, 2, 9)
            .into_iter()
            .map(|u| u.iter().map(|v| 2.0 * v - 1.0).collect())
            .collect();
        let y: Vec<Vec<f64>> = z
            .iter()
            .map(|p| vec![(2.0 * p[0]).sin() + p[1] * p[1]])
            .collect();
        let mut full = RbfModel::new();
        full.fit(&z, &y).unwrap();
        for i in [0, 5, 11] {
            let zi: Vec<Vec<f64>> = (0..12).filter(|&j| j != i).map(|j| z[j].clone()).collect();
            let yi: Vec<Vec<f64>> = (0..12).filter(|&j| j != i).map(|j| y[j].clone()).collect();
            let mut m = RbfModel::new();
            m.fit(&zi, &yi).unwrap();
            let e = y[i][0] - m.predict(&[z[i].clone()]).unwrap()[0].mean[0];
            assert!((full.loo[0][i] - e).abs() < 1e-6 * (1.0 + e.abs()), "{i}");
        }
    }
}
