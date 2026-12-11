//! Ensemble of small multilayer perceptrons trained with Burn (Flex CPU backend). Every use of
//! Burn is in this file, so a Burn update touches only this module.

use burn::prelude::*;
use burn::tensor::activation::tanh;
use jouleon_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::rng::{derive_seed, SplitMix64};
use crate::{Prediction, SurrogateModel};

/// Options of [`MlpEnsemble`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MlpOptions {
    /// Ensemble members (count, 2 to 20, default 5); each has its own initial weights.
    pub members: usize,
    /// Neurons per hidden layer (count, 1 to 256, default 32); two hidden layers, tanh.
    pub hidden: usize,
    /// Full-batch Adam steps per member (count, 1 to 100 000, default 1500).
    pub iterations: usize,
    /// Peak Adam step size (dimensionless, in (0, 1], default 0.03); decays by a cosine
    /// schedule to a tenth of it over the iterations. Tuned on the closed-form test functions
    /// of `tests/closed_form.rs`: 0.01 underfits Branin within 1500 steps (best kernel point
    /// 7 % above the minimum against 0.3 % with 0.03).
    pub learning_rate: f64,
    /// L2 weight decay added to the loss (dimensionless, ≥ 0, default 0): λ·Σw² over the
    /// weights (not the biases), standardised outputs. The kernel is deterministic, so the
    /// fit has no noise to smooth; a decay of 1e-5 made the fits measurably coarser.
    pub weight_decay: f64,
    /// Base seed of the members' initial weights (member m uses a seed derived from it).
    pub seed: u64,
}

impl Default for MlpOptions {
    fn default() -> Self {
        MlpOptions {
            members: 5,
            hidden: 32,
            iterations: 1500,
            learning_rate: 0.03,
            weight_decay: 0.0,
            seed: 0x4A6F_756C_656F_6E00,
        }
    }
}

impl MlpOptions {
    /// Range checks of every field.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidParameter`] naming the field out of range.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::InvalidParameter(format!("mlp.{m}")));
        if !(2..=20).contains(&self.members) {
            return bad(format!("members = {} must be in 2..=20", self.members));
        }
        if !(1..=256).contains(&self.hidden) {
            return bad(format!("hidden = {} must be in 1..=256", self.hidden));
        }
        if !(1..=100_000).contains(&self.iterations) {
            return bad(format!(
                "iterations = {} must be in 1..=100000",
                self.iterations
            ));
        }
        if !(self.learning_rate > 0.0 && self.learning_rate <= 1.0) {
            return bad(format!(
                "learning_rate = {} must be in (0, 1]",
                self.learning_rate
            ));
        }
        if !(self.weight_decay >= 0.0 && self.weight_decay.is_finite()) {
            return bad(format!(
                "weight_decay = {} must be finite and >= 0",
                self.weight_decay
            ));
        }
        Ok(())
    }
}

/// Weights of one trained network: per layer (row-major [in, out] matrix, bias [out]).
#[derive(Debug, Clone, PartialEq)]
struct Net {
    layers: Vec<(Vec<f32>, Vec<f32>, usize, usize)>,
}

impl Net {
    /// Forward pass in f64 with the trained f32 weights (same function as in training).
    fn forward(&self, z: &[f64]) -> Vec<f64> {
        let mut h: Vec<f64> = z.to_vec();
        let last = self.layers.len() - 1;
        for (l, (w, b, n_in, n_out)) in self.layers.iter().enumerate() {
            let mut o: Vec<f64> = b.iter().map(|&v| v as f64).collect();
            for i in 0..*n_in {
                let hi = h[i];
                let row = &w[i * n_out..(i + 1) * n_out];
                for (oj, &wij) in o.iter_mut().zip(row) {
                    *oj += hi * wij as f64;
                }
            }
            if l < last {
                for v in &mut o {
                    *v = v.tanh();
                }
            }
            h = o;
        }
        h
    }
}

/// Ensemble of multilayer perceptrons (d → hidden → hidden → k, tanh), mean and spread over
/// the members as the prediction (deep ensembles: Lakshminarayanan, Pritzel & Blundell,
/// NeurIPS 2017; here the members differ only in their initial weights).
///
/// One network per member predicts all k outputs at once (objectives and constraints share
/// the hidden layers; the outputs are standardised so that no output dominates the loss).
/// Training: full-batch Adam (Kingma & Ba, ICLR 2015, Algorithm 1 with β₁ = 0.9, β₂ = 0.999,
/// ε = 1e-8) on the mean squared error plus L2 weight decay, written out here because
/// `burn-optim` needs Burn's `std` feature. Weights start from Glorot-uniform values (Glorot &
/// Bengio, AISTATS 2010) drawn from SplitMix64 with a per-member seed, so training does not
/// use Burn's global generator and the same data and seeds give bit-identical predictions.
///
/// Prediction: mean over the members; std = population standard deviation over the members
/// (standardised units). The spread measures disagreement between the members, which grows
/// away from the data; it is not a calibrated error bar.
#[derive(Debug, Clone)]
pub struct MlpEnsemble {
    /// Options used by [`SurrogateModel::fit`].
    pub options: MlpOptions,
    nets: Vec<Net>,
}

impl MlpEnsemble {
    /// Untrained ensemble with `options`.
    pub fn new(options: MlpOptions) -> Self {
        MlpEnsemble {
            options,
            nets: Vec::new(),
        }
    }

    fn train_member(&self, z: &[Vec<f64>], y: &[Vec<f64>], seed: u64) -> Result<Net> {
        let (n, d, k) = (z.len(), z[0].len(), y[0].len());
        let hid = self.options.hidden;
        let dev = Device::flex().autodiff();
        let xs: Vec<f32> = z.iter().flatten().map(|&v| v as f32).collect();
        let ys: Vec<f32> = y.iter().flatten().map(|&v| v as f32).collect();
        let x = Tensor::<2>::from_data(TensorData::new(xs, [n, d]), &dev);
        let t = Tensor::<2>::from_data(TensorData::new(ys, [n, k]), &dev);
        let sizes = [(d, hid), (hid, hid), (hid, k)];
        let mut rng = SplitMix64(seed);
        let mut w: Vec<Tensor<2>> = sizes
            .iter()
            .map(|&(a, b)| {
                let lim = (6.0 / (a + b) as f64).sqrt();
                let v: Vec<f32> = (0..a * b)
                    .map(|_| ((2.0 * rng.next_f64() - 1.0) * lim) as f32)
                    .collect();
                Tensor::<2>::from_data(TensorData::new(v, [a, b]), &dev).require_grad()
            })
            .collect();
        let mut b: Vec<Tensor<2>> = sizes
            .iter()
            .map(|&(_, o)| Tensor::<2>::zeros([1, o], &dev).require_grad())
            .collect();
        let mut m: Vec<Tensor<2>> = w
            .iter()
            .chain(&b)
            .map(|p| p.zeros_like().detach())
            .collect();
        let mut v: Vec<Tensor<2>> = m.clone();
        let (b1, b2, eps) = (0.9f64, 0.999f64, 1e-8f64);
        let iters = self.options.iterations;
        let lr0 = self.options.learning_rate;
        let lambda = self.options.weight_decay;
        for it in 1..=iters {
            let mut h = x.clone();
            for q in 0..3 {
                h = h.matmul(w[q].clone()) + b[q].clone();
                if q < 2 {
                    h = tanh(h);
                }
            }
            let mut loss = (h - t.clone()).powf_scalar(2.0).mean();
            if lambda > 0.0 {
                for wq in &w {
                    loss = loss + wq.clone().powf_scalar(2.0).sum() * lambda;
                }
            }
            let grads = loss.backward();
            // Cosine decay from lr0 to lr0/10 (Loshchilov & Hutter, ICLR 2017, without
            // restarts).
            let progress = (it - 1) as f64 / iters.max(2).saturating_sub(1) as f64;
            let lr = lr0 * (0.1 + 0.9 * 0.5 * (1.0 + (std::f64::consts::PI * progress).cos()));
            let params: Vec<Tensor<2>> = w.iter().chain(&b).cloned().collect();
            let mut next = Vec::with_capacity(params.len());
            for (i, p) in params.into_iter().enumerate() {
                let g = p
                    .grad(&grads)
                    .ok_or(Error::NoConvergence { iterations: it })?;
                let g = Tensor::<2>::from_data(g.into_data(), &dev).detach();
                m[i] = m[i].clone() * b1 + g.clone() * (1.0 - b1);
                v[i] = v[i].clone() * b2 + g.clone() * g * (1.0 - b2);
                let mh = m[i].clone() / (1.0 - b1.powi(it as i32));
                let vh = v[i].clone() / (1.0 - b2.powi(it as i32));
                next.push(
                    (p.detach() - mh * lr / (vh.sqrt() + eps))
                        .detach()
                        .require_grad(),
                );
            }
            b = next.split_off(3);
            w = next;
        }
        let mut layers = Vec::with_capacity(3);
        for (q, &(a, o)) in sizes.iter().enumerate() {
            let wv = w[q]
                .clone()
                .into_data()
                .try_to_vec::<f32>()
                .map_err(|e| Error::InvalidParameter(format!("MLP weights: {e:?}")))?;
            let bv = b[q]
                .clone()
                .into_data()
                .try_to_vec::<f32>()
                .map_err(|e| Error::InvalidParameter(format!("MLP biases: {e:?}")))?;
            if wv.iter().chain(&bv).any(|v| !v.is_finite()) {
                return Err(Error::NoConvergence { iterations: iters });
            }
            layers.push((wv, bv, a, o));
        }
        Ok(Net { layers })
    }
}

impl SurrogateModel for MlpEnsemble {
    fn fit(&mut self, z: &[Vec<f64>], y: &[Vec<f64>]) -> Result<()> {
        self.options.validate()?;
        crate::check_data(z, y)?;
        let mut nets = Vec::with_capacity(self.options.members);
        for member in 0..self.options.members {
            let seed = derive_seed(self.options.seed, member as u64);
            nets.push(self.train_member(z, y, seed)?);
        }
        self.nets = nets;
        Ok(())
    }

    fn predict(&self, z: &[Vec<f64>]) -> Result<Vec<Prediction>> {
        let Some(first) = self.nets.first() else {
            return Err(Error::InvalidParameter("MLP ensemble is not fitted".into()));
        };
        let d = first.layers[0].2;
        let mut out = Vec::with_capacity(z.len());
        let n_m = self.nets.len() as f64;
        for p in z {
            if p.len() != d {
                return Err(Error::InvalidParameter(format!(
                    "MLP predict: point has {} coordinates, model {d}",
                    p.len()
                )));
            }
            let preds: Vec<Vec<f64>> = self.nets.iter().map(|net| net.forward(p)).collect();
            let k = preds[0].len();
            let mut mean = vec![0.0; k];
            for pr in &preds {
                for (m, v) in mean.iter_mut().zip(pr) {
                    *m += v / n_m;
                }
            }
            let std = (0..k)
                .map(|j| {
                    (preds
                        .iter()
                        .map(|pr| (pr[j] - mean[j]).powi(2))
                        .sum::<f64>()
                        / n_m)
                        .sqrt()
                })
                .collect();
            out.push(Prediction { mean, std });
        }
        Ok(out)
    }
}
