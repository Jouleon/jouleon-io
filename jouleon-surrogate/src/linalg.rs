//! Dense LU factorisation with partial pivoting (Golub & Van Loan, Matrix Computations, 4th
//! ed., Algorithm 3.4.1) for the RBF systems.

use jouleon_core::{Error, Result};

/// LU factors of a square matrix (row-major, row permutation `perm`).
pub(crate) struct Lu {
    n: usize,
    a: Vec<f64>,
    perm: Vec<usize>,
}

impl Lu {
    /// Factorises the n × n row-major matrix `a`.
    ///
    /// Errors: [`Error::NoConvergence`] when a pivot is zero or not finite (singular matrix).
    pub(crate) fn new(mut a: Vec<f64>, n: usize) -> Result<Self> {
        let mut perm: Vec<usize> = (0..n).collect();
        let max_abs = a.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        // Pivot threshold relative to the largest entry (numerically singular below it).
        let tiny = max_abs * f64::EPSILON * 1e-3;
        for k in 0..n {
            let (p, pv) = (k..n)
                .map(|i| (i, a[i * n + k].abs()))
                .fold((k, -1.0), |b, c| if c.1 > b.1 { c } else { b });
            if !(pv.is_finite() && pv > tiny) {
                return Err(Error::NoConvergence { iterations: k });
            }
            if p != k {
                for j in 0..n {
                    a.swap(k * n + j, p * n + j);
                }
                perm.swap(k, p);
            }
            let piv = a[k * n + k];
            for i in k + 1..n {
                let f = a[i * n + k] / piv;
                a[i * n + k] = f;
                if f != 0.0 {
                    for j in k + 1..n {
                        a[i * n + j] -= f * a[k * n + j];
                    }
                }
            }
        }
        Ok(Lu { n, a, perm })
    }

    /// Solves A·x = b.
    pub(crate) fn solve(&self, b: &[f64]) -> Vec<f64> {
        let n = self.n;
        let mut x: Vec<f64> = self.perm.iter().map(|&p| b[p]).collect();
        for i in 0..n {
            let row = &self.a[i * n..i * n + i];
            let s: f64 = row.iter().zip(&x[..i]).map(|(l, xj)| l * xj).sum();
            x[i] -= s;
        }
        for i in (0..n).rev() {
            let row = &self.a[i * n + i + 1..(i + 1) * n];
            let s: f64 = row.iter().zip(&x[i + 1..]).map(|(u, xj)| u * xj).sum();
            x[i] = (x[i] - s) / self.a[i * n + i];
        }
        x
    }

    /// Diagonal of A⁻¹ (column by column).
    pub(crate) fn inverse_diagonal(&self) -> Vec<f64> {
        let n = self.n;
        let mut e = vec![0.0; n];
        (0..n)
            .map(|i| {
                e[i] = 1.0;
                let col = self.solve(&e);
                e[i] = 0.0;
                col[i]
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solves_a_hand_system_and_inverts() {
        // A = [[0, 2], [1, 1]] needs a row swap; A⁻¹ = [[-0.5, 1], [0.5, 0]].
        let lu = Lu::new(vec![0.0, 2.0, 1.0, 1.0], 2).unwrap();
        let x = lu.solve(&[4.0, 3.0]);
        assert!((x[0] - 1.0).abs() < 1e-15 && (x[1] - 2.0).abs() < 1e-15);
        let d = lu.inverse_diagonal();
        assert!((d[0] + 0.5).abs() < 1e-15 && d[1].abs() < 1e-15);
        assert!(Lu::new(vec![1.0, 2.0, 2.0, 4.0], 2).is_err());
    }
}
