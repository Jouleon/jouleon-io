//! Normalisation of parameters to [−1, 1] and standardisation of outputs.

use jouleon_core::optimize::{Parameter, ParameterKind};
use jouleon_core::{Error, Result};
use serde::{Deserialize, Serialize};

/// Mapping of one parameter between its own unit and the normalised coordinate z ∈ [−1, 1].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AxisScaling {
    /// Lower end of the mapped interval in the parameter's unit (for an integer parameter
    /// ⌈lower⌉ − ½, so that every integer owns a cell of equal width).
    pub lower: f64,
    /// Upper end of the mapped interval in the parameter's unit (integer: ⌊upper⌋ + ½).
    pub upper: f64,
    /// Logarithmic mapping z = 2·ln(x/lower)/ln(upper/lower) − 1 (continuous parameters with
    /// lower > 0 that span more than one decade, upper/lower > 10); else linear.
    pub log: bool,
    /// Integer parameter: [`InputScaling::from_unit`] rounds to the nearest integer in
    /// [⌈lower⌉, ⌊upper⌋].
    pub integer: bool,
    /// Smallest admissible value in the parameter's unit (the parameter's lower bound, or
    /// ⌈lower⌉ for an integer parameter).
    pub min: f64,
    /// Largest admissible value in the parameter's unit (upper bound, or ⌊upper⌋).
    pub max: f64,
}

/// Normalisation of a parameter vector to the cube [−1, 1]^d (dimensionless) and back.
///
/// Continuous parameters map linearly, or logarithmically when they span more than one decade
/// with a positive lower bound (equal ratios get equal steps, as an engineer spaces f_sw).
/// Integer parameters map linearly with one cell of width 2/(count) per integer, and map back
/// by rounding. A parameter with lower = upper maps to z = 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputScaling {
    /// One mapping per parameter, in the parameters' order.
    pub axes: Vec<AxisScaling>,
}

impl InputScaling {
    /// Scaling of `parameters` (each validated with [`Parameter::validate`]).
    ///
    /// # Errors
    ///
    /// The errors of [`Parameter::validate`].
    pub fn new(parameters: &[Parameter]) -> Result<Self> {
        let mut axes = Vec::with_capacity(parameters.len());
        for p in parameters {
            p.validate()?;
            let axis = match p.kind {
                ParameterKind::Integer => {
                    let (min, max) = (p.lower.ceil(), p.upper.floor());
                    AxisScaling {
                        lower: min - 0.5,
                        upper: max + 0.5,
                        log: false,
                        integer: true,
                        min,
                        max,
                    }
                }
                ParameterKind::Continuous => AxisScaling {
                    lower: p.lower,
                    upper: p.upper,
                    log: p.lower > 0.0 && p.upper / p.lower > 10.0,
                    integer: false,
                    min: p.lower,
                    max: p.upper,
                },
            };
            axes.push(axis);
        }
        Ok(InputScaling { axes })
    }

    /// Number of parameters (count).
    pub fn dims(&self) -> usize {
        self.axes.len()
    }

    /// Normalised coordinates z ∈ [−1, 1] (dimensionless) of `x` (parameters' units; values
    /// outside the bounds are clamped).
    pub fn to_unit(&self, x: &[f64]) -> Vec<f64> {
        self.axes
            .iter()
            .zip(x)
            .map(|(a, &v)| {
                if a.upper <= a.lower {
                    return 0.0;
                }
                let v = v.clamp(a.min, a.max);
                let t = if a.log {
                    (v / a.lower).ln() / (a.upper / a.lower).ln()
                } else {
                    (v - a.lower) / (a.upper - a.lower)
                };
                (2.0 * t - 1.0).clamp(-1.0, 1.0)
            })
            .collect()
    }

    /// Parameter values (parameters' units) of the normalised point `z` (dimensionless,
    /// clamped to [−1, 1]); integer parameters are rounded to the nearest admissible integer.
    pub fn from_unit(&self, z: &[f64]) -> Vec<f64> {
        self.axes
            .iter()
            .zip(z)
            .map(|(a, &zi)| {
                let t = 0.5 * (zi.clamp(-1.0, 1.0) + 1.0);
                let v = if a.upper <= a.lower {
                    a.lower
                } else if a.log {
                    a.lower * (a.upper / a.lower).powf(t)
                } else {
                    a.lower + t * (a.upper - a.lower)
                };
                let v = if a.integer { v.round() } else { v };
                v.clamp(a.min, a.max)
            })
            .collect()
    }

    /// `z` moved to the normalised coordinates of the parameter vector it maps to (integer
    /// coordinates snap to the centre of their cell; dimensionless).
    pub fn snap(&self, z: &[f64]) -> Vec<f64> {
        self.to_unit(&self.from_unit(z))
    }
}

/// Standardisation y_s = (y − mean)/scale per output column (Hastie, Tibshirani & Friedman,
/// The Elements of Statistical Learning, 2nd ed., §3.4: inputs and outputs on a common scale
/// before a fit).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputScaling {
    /// Column means in the outputs' units.
    pub mean: Vec<f64>,
    /// Column scales in the outputs' units: the population standard deviation, or 1 when it
    /// is zero (a constant output).
    pub scale: Vec<f64>,
}

impl OutputScaling {
    /// Scaling of the rows `y` (each of equal length, finite values).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidParameter`] for no rows, rows of unequal length or a non-finite value.
    pub fn fit(y: &[Vec<f64>]) -> Result<Self> {
        let Some(first) = y.first() else {
            return Err(Error::InvalidParameter("no output rows to scale".into()));
        };
        let k = first.len();
        if y.iter()
            .any(|r| r.len() != k || r.iter().any(|v| !v.is_finite()))
        {
            return Err(Error::InvalidParameter(
                "output rows must have equal length and finite values".into(),
            ));
        }
        let n = y.len() as f64;
        let mut mean = vec![0.0; k];
        for r in y {
            for (m, v) in mean.iter_mut().zip(r) {
                *m += v / n;
            }
        }
        let mut var = vec![0.0; k];
        for r in y {
            for ((s, v), m) in var.iter_mut().zip(r).zip(&mean) {
                *s += (v - m).powi(2) / n;
            }
        }
        let scale = var
            .iter()
            .zip(&mean)
            .map(|(&v, m)| {
                let s = v.sqrt();
                // Relative floor: a column that only varies by rounding noise is constant.
                if s > 1e-12 * m.abs().max(f64::MIN_POSITIVE) {
                    s
                } else {
                    1.0
                }
            })
            .collect();
        Ok(OutputScaling { mean, scale })
    }

    /// Standardised row (dimensionless).
    pub fn forward(&self, y: &[f64]) -> Vec<f64> {
        y.iter()
            .zip(self.mean.iter().zip(&self.scale))
            .map(|(v, (m, s))| (v - m) / s)
            .collect()
    }

    /// Row in the outputs' units from a standardised mean.
    pub fn inverse(&self, y: &[f64]) -> Vec<f64> {
        y.iter()
            .zip(self.mean.iter().zip(&self.scale))
            .map(|(v, (m, s))| v * s + m)
            .collect()
    }

    /// Standard deviations in the outputs' units from standardised ones.
    pub fn inverse_std(&self, s: &[f64]) -> Vec<f64> {
        s.iter().zip(&self.scale).map(|(v, sc)| v * sc).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_log_and_integer_axes_round_trip() {
        let params = [
            Parameter::continuous("a", -2.0, 6.0),
            Parameter::continuous("f_sw", 1e4, 1e6),
            Parameter::integer("n", 3, 7),
            Parameter::continuous("b", 2.0, 15.0),
        ];
        let s = InputScaling::new(&params).unwrap();
        // b spans 2..15, less than one decade: linear.
        assert!(!s.axes[0].log && s.axes[1].log && !s.axes[2].log && !s.axes[3].log);
        // Hand values: a = 2 is the middle; f_sw = 1e5 the geometric middle; n = 5 the
        // middle of 3..7; b = 2 is the lower end.
        let z = s.to_unit(&[2.0, 1e5, 5.0, 2.0]);
        assert!(z[0].abs() < 1e-15 && z[1].abs() < 1e-12 && z[2].abs() < 1e-15);
        assert_eq!(z[3], -1.0);
        let x = s.from_unit(&[1.0, 1.0, -1.0, 1.0]);
        assert!((x[0] - 6.0).abs() < 1e-12 && (x[1] - 1e6).abs() < 1e-6);
        assert_eq!(x[2], 3.0);
        // Integer cells: z in (−1, −0.6) rounds to 3 (cell width 2/5).
        assert_eq!(s.from_unit(&[0.0, 0.0, -0.61, 0.0])[2], 3.0);
        assert_eq!(s.from_unit(&[0.0, 0.0, -0.59, 0.0])[2], 4.0);
    }

    #[test]
    fn output_standardisation() {
        let y = vec![vec![1.0, 5.0], vec![3.0, 5.0]];
        let s = OutputScaling::fit(&y).unwrap();
        assert_eq!(s.mean, vec![2.0, 5.0]);
        assert_eq!(s.scale, vec![1.0, 1.0]);
        assert_eq!(s.forward(&[3.0, 5.0]), vec![1.0, 0.0]);
        assert_eq!(s.inverse(&[1.0, 0.0]), vec![3.0, 5.0]);
        assert!(OutputScaling::fit(&[]).is_err());
    }
}
