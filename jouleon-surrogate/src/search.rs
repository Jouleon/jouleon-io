//! The surrogate-assisted minimisation loop.

use std::cell::RefCell;

use jouleon_core::optimize::{
    latin_hypercube, minimize, pareto_front, ConstraintMode, Control, Evaluation, EvaluationRecord,
    OptimizeOptions, Parameter, ParameterKind, ScalarMethod,
};
use jouleon_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::rng::derive_seed;
use crate::{
    InputScaling, MlpEnsemble, MlpOptions, ModelKind, OutputScaling, RbfModel, SurrogateModel,
};

/// Batch oracle of [`surrogate_minimize`]: kernel results for parameter vectors, in order.
pub type BatchOracle<'a> = dyn FnMut(&[Vec<f64>]) -> Vec<Result<Evaluation>> + 'a;

/// Per point: mean and std in the caller's units, objective std in standardised units.
type Predicted = (Vec<f64>, Vec<f64>, f64);

/// Largest number of parameters [`surrogate_minimize`] accepts (count).
pub const MAX_PARAMETERS: usize = 6;

/// With a cheap model: points of the first start sample per parameter (count, at least
/// [`SurrogateOptions::min_samples`] in total). The full sample follows when the cheap model does not help.
const CHEAP_SAMPLES_PER_PARAMETER: usize = 5;
/// With a cheap model in use: most candidates per round, because each one runs the cheap model (count).
const CHEAP_CANDIDATES: usize = 1000;
/// With a cheap model in use: most kernel checks of the best and of the most uncertain points per round (count).
const CHEAP_CHECKS: (usize, usize) = (4, 2);
/// With a cheap model in use: position tolerance of the local refinement (normalised units).
const CHEAP_REFINE_X_TOL: f64 = 1e-3;

/// Position tolerance of the local refinement on the surrogate (normalised units).
const REFINE_X_TOL: f64 = 1e-6;
/// Evaluation budget of one local refinement call on the surrogate (count).
const REFINE_BUDGET: usize = 2000;
/// Smallest distance between two local start points (normalised units, max norm).
const START_SEPARATION: f64 = 0.1;
/// Floor of the stop tolerance as a fraction of the observed objective range, for objectives
/// whose optimum is near zero (dimensionless).
const RANGE_FLOOR: f64 = 1e-3;

/// Options of [`surrogate_minimize`]. The defaults follow the v2.13.0 plan
/// (docs/surrogate.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurrogateOptions {
    /// Surrogate model (default [`ModelKind::Rbf`]).
    pub model: ModelKind,
    /// Options of the MLP ensemble (used with [`ModelKind::Mlp`]).
    pub mlp: MlpOptions,
    /// Index into [`Evaluation::objectives`] that is minimised (default 0).
    pub objective: usize,
    /// Constraint handling, as in `jouleon_core::optimize::minimize` (default reject): on the
    /// surrogate the predicted g_i decide, at the kernel the evaluated ones.
    pub constraint_mode: ConstraintMode,
    /// Start-sample points per parameter (count, 1 to 1000, default 20).
    pub samples_per_parameter: usize,
    /// Smallest start sample (count, 1 to 10 000, default 10).
    pub min_samples: usize,
    /// Candidate points per round on which the surrogate is evaluated (count, 1 to 1 000 000,
    /// default 20 000; a Latin hypercube).
    pub candidates: usize,
    /// Local refinements on the surrogate per round, started from the best candidates (count,
    /// ≤ 20, default 3); the best kernel point is always one more start.
    pub local_starts: usize,
    /// Distinct best surrogate points checked with the kernel per round (count, 1 to 1000,
    /// default 10).
    pub check_best: usize,
    /// Most uncertain candidates checked with the kernel per round (count, ≤ 1000, default 5).
    pub check_uncertain: usize,
    /// Points of the predicted Pareto front of objectives 0 and 1 checked per round when the
    /// kernel returns at least two objectives (count, ≤ 1000, default 5).
    pub check_pareto: usize,
    /// Stop tolerance (dimensionless, in (0, 1], default 0.01): the loop stops when the kernel
    /// value at the surrogate's best point is within rel_tol·max(|f|, 1e-3·range) of the
    /// prediction and the best kernel merit improved by no more than that in the round
    /// (range: spread of the kernel objective values so far, objective unit).
    pub rel_tol: f64,
    /// Rounds of fit, search and kernel check (count, 1 to 100, default 5).
    pub max_rounds: usize,
    /// Smallest distance of a new kernel point to every evaluated or selected point
    /// (normalised units, max norm over the coordinates in [−1, 1]; in (0, 0.5], default
    /// 1e-3, i.e. 0.05 % of each range).
    pub min_separation: f64,
    /// Seed of the start sample and the candidate sets (any value; default 1).
    pub seed: u64,
}

impl Default for SurrogateOptions {
    fn default() -> Self {
        SurrogateOptions {
            model: ModelKind::Rbf,
            mlp: MlpOptions::default(),
            objective: 0,
            constraint_mode: ConstraintMode::Reject,
            samples_per_parameter: 20,
            min_samples: 10,
            candidates: 20_000,
            local_starts: 3,
            check_best: 10,
            check_uncertain: 5,
            check_pareto: 5,
            rel_tol: 0.01,
            max_rounds: 5,
            min_separation: 1e-3,
            seed: 1,
        }
    }
}

impl SurrogateOptions {
    /// Range checks of every option (and of the MLP options when the MLP is selected).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidParameter`] naming the option out of range.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::InvalidParameter(m));
        let ranges: [(&str, usize, usize, usize); 8] = [
            ("samples_per_parameter", self.samples_per_parameter, 1, 1000),
            ("min_samples", self.min_samples, 1, 10_000),
            ("candidates", self.candidates, 1, 1_000_000),
            ("local_starts", self.local_starts, 0, 20),
            ("check_best", self.check_best, 1, 1000),
            ("check_uncertain", self.check_uncertain, 0, 1000),
            ("check_pareto", self.check_pareto, 0, 1000),
            ("max_rounds", self.max_rounds, 1, 100),
        ];
        for (name, v, lo, hi) in ranges {
            if !(lo..=hi).contains(&v) {
                return bad(format!("{name} = {v} must be in {lo}..={hi}"));
            }
        }
        if !(self.rel_tol > 0.0 && self.rel_tol <= 1.0) {
            return bad(format!("rel_tol = {} must be in (0, 1]", self.rel_tol));
        }
        if !(self.min_separation > 0.0 && self.min_separation <= 0.5) {
            return bad(format!(
                "min_separation = {} must be in (0, 0.5]",
                self.min_separation
            ));
        }
        if let ConstraintMode::Penalty { weight } = self.constraint_mode {
            if !(weight.is_finite() && weight > 0.0) {
                return bad(format!("penalty weight = {weight} must be finite and > 0"));
            }
        }
        if self.model == ModelKind::Mlp {
            self.mlp.validate()?;
        }
        Ok(())
    }
}

/// What [`surrogate_minimize`] is doing when it reports progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurrogatePhase {
    /// Kernel runs of the start sample.
    Sampling,
    /// Fitting the surrogate model.
    Fitting,
    /// Searching on the surrogate (candidates and local refinement).
    Searching,
    /// Kernel runs of the checked points of a round.
    Checking,
}

/// Progress of [`surrogate_minimize`], passed to the observer at every phase change and
/// before and after every kernel batch.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SurrogateProgress {
    /// Current phase.
    pub phase: SurrogatePhase,
    /// Current round (count; 0 during the start sample).
    pub round: usize,
    /// Largest number of rounds (count).
    pub max_rounds: usize,
    /// Kernel runs finished so far, including failed ones (count).
    pub kernel_runs: usize,
    /// Failed kernel runs so far (count).
    pub failed: usize,
    /// Best kernel merit so far in the objective's unit (`None` before the first usable
    /// point).
    pub best_merit: Option<f64>,
    /// Finished points of the current kernel batch (count; 0 outside a batch).
    pub batch_done: usize,
    /// Points of the current kernel batch (count; 0 outside a batch).
    pub batch_size: usize,
}

impl SurrogateProgress {
    /// The same progress with `done` points (count) of the current batch finished;
    /// `kernel_runs` moves with it. For oracles that report their own batch progress (the
    /// parallel kernel runs of `jouleon-io`).
    pub fn with_batch_done(self, done: usize) -> Self {
        SurrogateProgress {
            kernel_runs: self.kernel_runs - self.batch_done + done,
            batch_done: done,
            ..self
        }
    }
}

/// Why a point was evaluated by the kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckRole {
    /// Latin hypercube start sample.
    Initial,
    /// One of the best distinct points of the surrogate.
    Best,
    /// One of the most uncertain candidates.
    Uncertain,
    /// A point of the predicted Pareto front of objectives 0 and 1.
    Pareto,
}

/// Surrogate estimate at a kernel-checked point, in the caller's units. An estimate only:
/// the kernel value of the same point is in [`SurrogateRecord::record`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurrogateEstimate {
    /// Predicted objective values (objectives' units).
    pub objectives: Vec<f64>,
    /// Uncertainty of the objectives (objectives' units, ≥ 0; see the model).
    pub objectives_std: Vec<f64>,
    /// Predicted constraint values g_i (constraints' units).
    pub constraints: Vec<f64>,
    /// Uncertainty of the constraints (constraints' units, ≥ 0).
    pub constraints_std: Vec<f64>,
}

/// One kernel evaluation of [`surrogate_minimize`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurrogateRecord {
    /// The kernel's result at the point (parameters' units; the only numbers that count).
    pub record: EvaluationRecord,
    /// Round in which it was evaluated (0 = start sample).
    pub round: usize,
    /// Why it was evaluated.
    pub role: CheckRole,
    /// The surrogate's estimate before the kernel run (`None` for the start sample).
    pub estimate: Option<SurrogateEstimate>,
}

/// Result of [`surrogate_minimize`]. Every number in it except the estimates comes from the
/// kernel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurrogateResult {
    /// Every kernel evaluation in call order.
    pub history: Vec<SurrogateRecord>,
    /// Index of the best kernel point in `history`.
    pub best: usize,
    /// Best kernel parameter vector (parameters' units and order).
    pub x: Vec<f64>,
    /// The kernel's evaluation at `x`.
    pub evaluation: Evaluation,
    /// Merit at `x` in the objective's unit (objective, plus the penalty with
    /// [`ConstraintMode::Penalty`]).
    pub merit: f64,
    /// True when all constraints hold at `x` (always with [`ConstraintMode::Reject`]).
    pub feasible: bool,
    /// Kernel runs (count), including failed ones.
    pub kernel_runs: usize,
    /// Failed kernel runs (count).
    pub failed_runs: usize,
    /// Rounds of fit and check done (count).
    pub rounds: usize,
    /// True when the stop criterion of [`SurrogateOptions::rel_tol`] was met within
    /// `max_rounds`.
    pub converged: bool,
    /// The model used.
    pub model: ModelKind,
    /// True when the last fit of the objective learned the deviation from the cheap model
    /// ([`surrogate_minimize_with_cheap_model`]).
    pub cheap_model_used: bool,
}

impl SurrogateResult {
    /// The kernel records in call order.
    pub fn records(&self) -> Vec<EvaluationRecord> {
        self.history.iter().map(|r| r.record.clone()).collect()
    }
}

/// Max-norm distance (normalised units).
fn cheb(a: &[f64], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f64::max)
}

/// Ranking key of a predicted point: feasible points (every point with the penalty) by
/// merit first, then infeasible ones by their squared violation Σ max(0, g_i)².
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rank {
    infeasible: bool,
    value: f64,
}

impl Rank {
    fn cmp(&self, other: &Rank) -> std::cmp::Ordering {
        self.infeasible
            .cmp(&other.infeasible)
            .then(self.value.total_cmp(&other.value))
    }
}

/// State of one call of [`surrogate_minimize`].
struct Loop<'a> {
    parameters: &'a [Parameter],
    opts: &'a SurrogateOptions,
    scaling: InputScaling,
    history: Vec<SurrogateRecord>,
    /// Normalised coordinates of every evaluated point (also failed ones).
    z: Vec<Vec<f64>>,
    /// Kernel merit of every evaluated point (+∞ for failed or rejected).
    merits: Vec<f64>,
    failed: usize,
    /// Objective and constraint counts, fixed by the first successful kernel point.
    n_obj: Option<usize>,
    n_con: usize,
    oracle: &'a mut BatchOracle<'a>,
    /// Cheap model with the outputs of the kernel, `None` without one.
    cheap: Option<RefCell<&'a mut BatchOracle<'a>>>,
    /// Outputs of the cheap model at every evaluated point (objectives, then constraints), `None` where it
    /// failed; empty without a cheap model.
    cheap_values: Vec<Option<Vec<f64>>>,
    observer: &'a mut dyn FnMut(SurrogateProgress) -> Control,
}

impl Loop<'_> {
    /// Merit as in `jouleon_core::optimize::minimize` (objective unit; +∞ when rejected).
    fn merit(&self, f: f64, g: &[f64]) -> f64 {
        let m = match self.opts.constraint_mode {
            ConstraintMode::Reject if g.iter().all(|&v| v <= 0.0) => f,
            ConstraintMode::Reject => f64::INFINITY,
            ConstraintMode::Penalty { weight } => {
                f + weight * g.iter().map(|v| v.max(0.0).powi(2)).sum::<f64>()
            }
        };
        if m.is_finite() {
            m
        } else {
            f64::INFINITY
        }
    }

    fn rank(&self, f: f64, g: &[f64]) -> Rank {
        let m = self.merit(f, g);
        if m.is_finite() {
            Rank {
                infeasible: false,
                value: m,
            }
        } else {
            Rank {
                infeasible: true,
                value: g.iter().map(|v| v.max(0.0).powi(2)).sum(),
            }
        }
    }

    /// Best kernel point (index, merit); ties keep the earliest.
    fn best(&self) -> Option<(usize, f64)> {
        let mut best: Option<(usize, f64)> = None;
        for (i, &m) in self.merits.iter().enumerate() {
            if m.is_finite() && best.is_none_or(|(_, b)| m < b) {
                best = Some((i, m));
            }
        }
        best
    }

    /// Outputs of the cheap model at the normalised points `zs`; `None` where it fails.
    fn cheap_at(&self, zs: &[Vec<f64>]) -> Vec<Option<Vec<f64>>> {
        let Some(cheap) = &self.cheap else {
            return vec![None; zs.len()];
        };
        let xs: Vec<Vec<f64>> = zs.iter().map(|z| self.scaling.from_unit(z)).collect();
        let mut out: Vec<Option<Vec<f64>>> = (cheap.borrow_mut())(&xs)
            .into_iter()
            .map(|r| {
                let ev = r.ok()?;
                let y = [ev.objectives, ev.constraints].concat();
                y.iter().all(|v| v.is_finite()).then_some(y)
            })
            .collect();
        out.resize(zs.len(), None);
        out
    }

    fn progress(&self, phase: SurrogatePhase, round: usize) -> SurrogateProgress {
        SurrogateProgress {
            phase,
            round,
            max_rounds: self.opts.max_rounds,
            kernel_runs: self.history.len(),
            failed: self.failed,
            best_merit: self.best().map(|(_, m)| m),
            batch_done: 0,
            batch_size: 0,
        }
    }

    fn report(&mut self, p: SurrogateProgress) -> Result<()> {
        if (self.observer)(p) == Control::Stop {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    /// True when `z` keeps `min_separation` to every evaluated point and to `others`.
    fn is_new(&self, z: &[f64], others: &[Vec<f64>]) -> bool {
        let sep = self.opts.min_separation;
        self.z.iter().chain(others).all(|q| cheb(z, q) >= sep)
    }

    /// Checks one kernel evaluation; `Err` holds the failure message.
    fn check(&mut self, ev: &Evaluation) -> std::result::Result<(), String> {
        if ev.objectives.len() <= self.opts.objective {
            return Err(format!(
                "kernel returned {} objective value(s), needs at least {}",
                ev.objectives.len(),
                self.opts.objective + 1
            ));
        }
        if let Some(v) = ev
            .objectives
            .iter()
            .chain(&ev.constraints)
            .find(|v| !v.is_finite())
        {
            return Err(format!("non-finite kernel value {v}"));
        }
        match self.n_obj {
            None => {
                self.n_obj = Some(ev.objectives.len());
                self.n_con = ev.constraints.len();
            }
            Some(n) if n != ev.objectives.len() || self.n_con != ev.constraints.len() => {
                return Err(format!(
                    "kernel returned {} objectives and {} constraints, earlier points {n} and {}",
                    ev.objectives.len(),
                    ev.constraints.len(),
                    self.n_con
                ));
            }
            Some(_) => {}
        }
        Ok(())
    }

    /// Runs the kernel at the normalised points `zs` and appends the records.
    fn evaluate(
        &mut self,
        zs: Vec<Vec<f64>>,
        round: usize,
        roles: Vec<CheckRole>,
        estimates: Vec<Option<SurrogateEstimate>>,
    ) -> Result<()> {
        let phase = if round == 0 {
            SurrogatePhase::Sampling
        } else {
            SurrogatePhase::Checking
        };
        let size = zs.len();
        let xs: Vec<Vec<f64>> = zs.iter().map(|z| self.scaling.from_unit(z)).collect();
        let mut p = self.progress(phase, round);
        p.batch_size = size;
        self.report(p)?;
        let results = (self.oracle)(&xs);
        if results.len() != size {
            return Err(Error::InvalidParameter(format!(
                "oracle returned {} results for {size} points",
                results.len()
            )));
        }
        if results.iter().any(|r| matches!(r, Err(Error::Cancelled))) {
            return Err(Error::Cancelled);
        }
        for ((((x, z), r), role), estimate) in xs
            .into_iter()
            .zip(zs)
            .zip(results)
            .zip(roles)
            .zip(estimates)
        {
            let checked = r
                .map_err(|e| e.to_string())
                .and_then(|ev| self.check(&ev).map(|()| ev));
            let (record, merit) = match checked {
                Err(msg) => (
                    EvaluationRecord {
                        x,
                        evaluation: None,
                        error: Some(msg),
                        feasible: false,
                    },
                    f64::INFINITY,
                ),
                Ok(ev) => {
                    let m = self.merit(ev.objectives[self.opts.objective], &ev.constraints);
                    let feasible = ev.is_feasible();
                    (
                        EvaluationRecord {
                            x,
                            evaluation: Some(ev),
                            error: None,
                            feasible,
                        },
                        m,
                    )
                }
            };
            if record.evaluation.is_none() {
                self.failed += 1;
            }
            self.history.push(SurrogateRecord {
                record,
                round,
                role,
                estimate,
            });
            self.z.push(z);
            self.merits.push(merit);
        }
        if self.cheap.is_some() {
            let more = self.cheap_at(&self.z[self.cheap_values.len()..]);
            self.cheap_values.extend(more);
        }
        let mut p = self.progress(phase, round);
        p.batch_size = size;
        p.batch_done = size;
        self.report(p)
    }
}

/// What the model learns of an output y with the value c of the cheap model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Learned {
    /// y itself.
    Value,
    /// y − c.
    Difference,
    /// y/c, for c > 0.
    Ratio,
}

impl Learned {
    fn forward(self, y: f64, c: f64) -> f64 {
        match self {
            Learned::Value => y,
            Learned::Difference => y - c,
            Learned::Ratio => y / c,
        }
    }

    fn inverse(self, v: f64, c: f64) -> f64 {
        match self {
            Learned::Value => v,
            Learned::Difference => v + c,
            Learned::Ratio => v * c,
        }
    }

    /// Change of y per change of the learned value.
    fn slope(self, c: f64) -> f64 {
        match self {
            Learned::Ratio => c.abs(),
            _ => 1.0,
        }
    }
}

/// A fitted surrogate with its output scaling.
struct Fitted {
    model: Box<dyn SurrogateModel>,
    out: OutputScaling,
    n_obj: usize,
    /// Per output: what the model has learned.
    learned: Vec<Learned>,
}

impl Fitted {
    /// True when the search needs the cheap model.
    fn needs_cheap(&self) -> bool {
        self.learned.iter().any(|l| *l != Learned::Value)
    }

    /// Per point: means and stds in the caller's units, and the objective's std in
    /// standardised units (for ranking uncertainty).
    fn predict(&self, lp: &Loop<'_>, zs: &[Vec<f64>], obj: usize) -> Result<Vec<Predicted>> {
        let k = self.learned.len();
        let cheap = if self.needs_cheap() {
            lp.cheap_at(zs)
        } else {
            vec![Some(vec![0.0; k]); zs.len()]
        };
        Ok(self
            .model
            .predict(zs)?
            .into_iter()
            .zip(cheap)
            .map(|(p, c)| {
                // No estimate where the cheap model fails: the last choice, and not uncertain.
                let Some(c) = c.filter(|c| c.len() == k) else {
                    return (vec![f64::INFINITY; k], vec![0.0; k], 0.0);
                };
                let s_obj = p.std[obj];
                let (mut mean, mut std) = (self.out.inverse(&p.mean), self.out.inverse_std(&p.std));
                for (j, l) in self.learned.iter().enumerate() {
                    mean[j] = l.inverse(mean[j], c[j]);
                    std[j] *= l.slope(c[j]);
                }
                (mean, std, s_obj)
            })
            .collect())
    }

    fn estimate(&self, mean: &[f64], std: &[f64]) -> SurrogateEstimate {
        SurrogateEstimate {
            objectives: mean[..self.n_obj].to_vec(),
            objectives_std: std[..self.n_obj].to_vec(),
            constraints: mean[self.n_obj..].to_vec(),
            constraints_std: std[self.n_obj..].to_vec(),
        }
    }
}

/// Minimises objective [`SurrogateOptions::objective`] of an expensive kernel over the box of
/// `parameters` (1 to [`MAX_PARAMETERS`], continuous or integer) with a surrogate model.
///
/// `oracle(xs)` evaluates the kernel at every parameter vector of `xs` (parameters' units and
/// order; integer parameters already rounded) and returns one result per point in the same
/// order; the caller may run them in parallel. A failed point (`Err`, too few or non-finite
/// values) is recorded and excluded from the fit; an `Err(Error::Cancelled)` ends the call.
///
/// Steps (docs/surrogate.md):
/// 1. Latin hypercube start sample ([`latin_hypercube`]) of max(`min_samples`,
///    `samples_per_parameter`·d) points in the normalised cube ([`InputScaling`]), integer
///    parameters rounded, duplicates dropped; the kernel evaluates them.
/// 2. Each round: fit the model ([`ModelKind`]) to every successful kernel point (all
///    objectives and constraints; values far above the median clipped, see
///    `clip_large_values`; standardised with [`OutputScaling`]).
/// 3. Search on the surrogate mean: a Latin hypercube of `candidates` points plus local
///    refinement with `jouleon_core::optimize::minimize` (continuous coordinates, integer
///    ones fixed; more than 4 continuous coordinates in blocks of at most 4, two cycles) from
///    the best `local_starts` candidates and the best kernel point. Constraints use the
///    predicted g_i with `constraint_mode`.
/// 4. The kernel checks the `check_best` best distinct points, the `check_uncertain`
///    candidates with the largest predicted objective uncertainty and, with two or more
///    objectives, `check_pareto` points spread over the predicted Pareto front of objectives
///    0 and 1. New points keep `min_separation` to all evaluated points.
/// 5. Stop when the kernel value at the surrogate's best point agrees with its prediction to
///    `rel_tol` and the best kernel merit improved by no more than that tolerance; else
///    repeat from 2, at most `max_rounds` rounds.
///
/// The result is the best kernel point; surrogate values appear only as estimates next to
/// kernel records. `observer` is called at every phase and before and after every kernel
/// batch; [`Control::Stop`] ends the call with [`Error::Cancelled`]. Deterministic: the same
/// oracle and options give the same points.
///
/// Errors: [`Error::InvalidParameter`] for invalid parameters or options, no or more than
/// [`MAX_PARAMETERS`] parameters, or an oracle that returns the wrong number of results;
/// [`Error::NoConvergence`] (`iterations` = kernel runs) when no kernel point had a finite
/// merit or fewer than d + 2 succeeded (too few to fit); the model's fit errors;
/// [`Error::Cancelled`].
pub fn surrogate_minimize(
    parameters: &[Parameter],
    options: &SurrogateOptions,
    oracle: &mut BatchOracle<'_>,
    observer: &mut dyn FnMut(SurrogateProgress) -> Control,
) -> Result<SurrogateResult> {
    minimize_with(parameters, options, oracle, None, observer)
}

/// [`surrogate_minimize`] with a cheap model of the kernel, such as closed-form losses for a simulated
/// converter: `cheap(xs)` returns the same objectives and constraints in the same units, less exact, in
/// well below a thousandth of the time of all kernel runs together (it runs a few thousand times). It may fail
/// at single points.
///
/// The RBF then learns, per output, the ratio or the difference to the cheap model instead of the value, if
/// that is better in the leave-one-out test on the kernel points (multi-fidelity surrogate with a
/// multiplicative or additive correction: M. C. Kennedy, A. O'Hagan, Biometrika 87 (2000) 1; A. I. J.
/// Forrester, A. Sóbester, A. J. Keane, Proc. R. Soc. A 463 (2007) 3251). The deviation is smoother than the
/// value, so a quarter of the start sample and fewer checks per round are enough. If the cheap model does not
/// help for the objective, the rest of the start sample follows and the call goes on as
/// [`surrogate_minimize`]. [`ModelKind::Mlp`] does not use the cheap model.
///
/// Where the cheap model fails there is no estimate: such kernel points do not enter the fit of a deviation, and
/// the search proposes no points there. An optimum in such a region is found only if the start sample hits it.
///
/// Errors: those of [`surrogate_minimize`].
pub fn surrogate_minimize_with_cheap_model(
    parameters: &[Parameter],
    options: &SurrogateOptions,
    oracle: &mut BatchOracle<'_>,
    cheap: &mut BatchOracle<'_>,
    observer: &mut dyn FnMut(SurrogateProgress) -> Control,
) -> Result<SurrogateResult> {
    let cheap = (options.model == ModelKind::Rbf).then_some(cheap);
    minimize_with(parameters, options, oracle, cheap, observer)
}

/// Points of a Latin hypercube with `n` points that are new and distinct.
fn start_sample(lp: &Loop<'_>, n: usize, seed: u64) -> Vec<Vec<f64>> {
    let mut start: Vec<Vec<f64>> = Vec::with_capacity(n);
    for u in latin_hypercube(n, lp.parameters.len(), seed) {
        let z: Vec<f64> = u.iter().map(|v| 2.0 * v - 1.0).collect();
        let z = lp.scaling.snap(&z);
        if lp.is_new(&z, &start) {
            start.push(z);
        }
    }
    start
}

/// Orders points so that every first part of them is spread out: each point is the one farthest from all
/// earlier ones (greedy maximin, T. F. Gonzalez, Theor. Comput. Sci. 38 (1985) 293), beginning at the centre.
fn spread_first(points: &mut [Vec<f64>]) {
    let Some(first) = points.first() else {
        return;
    };
    let centre = vec![0.0; first.len()];
    let mut nearest: Vec<f64> = points.iter().map(|p| -cheb(p, &centre)).collect();
    for k in 0..points.len() {
        let next = (k..points.len())
            .max_by(|&a, &b| nearest[a].total_cmp(&nearest[b]).then(b.cmp(&a)))
            .unwrap_or(k);
        points.swap(k, next);
        nearest.swap(k, next);
        for i in k + 1..points.len() {
            let d = cheb(&points[i], &points[k]);
            nearest[i] = if k == 0 { d } else { nearest[i].min(d) };
        }
    }
}

fn minimize_with<'a>(
    parameters: &'a [Parameter],
    options: &'a SurrogateOptions,
    oracle: &'a mut BatchOracle<'_>,
    cheap: Option<&'a mut BatchOracle<'_>>,
    observer: &'a mut dyn FnMut(SurrogateProgress) -> Control,
) -> Result<SurrogateResult> {
    options.validate()?;
    if parameters.is_empty() || parameters.len() > MAX_PARAMETERS {
        return Err(Error::InvalidParameter(format!(
            "surrogate optimisation needs 1 to {MAX_PARAMETERS} parameters, got {}",
            parameters.len()
        )));
    }
    let scaling = InputScaling::new(parameters)?;
    let d = parameters.len();
    let mut lp = Loop {
        parameters,
        opts: options,
        scaling,
        history: Vec::new(),
        z: Vec::new(),
        merits: Vec::new(),
        failed: 0,
        n_obj: None,
        n_con: 0,
        oracle,
        cheap: cheap.map(|c| RefCell::new(c as &mut BatchOracle<'_>)),
        cheap_values: Vec::new(),
        observer,
    };

    // 1. Start sample.
    let n0 = options
        .min_samples
        .max(options.samples_per_parameter.saturating_mul(d));
    let few = (options.min_samples.max(CHEAP_SAMPLES_PER_PARAMETER * d)).min(n0);
    let mut start = start_sample(&lp, n0, options.seed);
    // Points of the start sample that are left for the case that the cheap model does not help.
    let mut left = if lp.cheap.is_some() && few < start.len() {
        spread_first(&mut start);
        start.split_off(few)
    } else {
        Vec::new()
    };
    let n = start.len();
    lp.evaluate(start, 0, vec![CheckRole::Initial; n], vec![None; n])?;

    let mut converged = false;
    let mut cheap_model_used = false;
    let mut rounds = 0;
    for round in 1..=options.max_rounds {
        let Some((_, best_before)) = lp.best() else {
            break;
        };
        let n_obj = lp.n_obj.unwrap_or(1);
        // 2. Fit.
        let p = lp.progress(SurrogatePhase::Fitting, round);
        lp.report(p)?;
        let mut fitted = fit(&lp, n_obj);
        let helps = |f: &Fitted| f.learned[options.objective] != Learned::Value;
        if fitted.as_ref().is_ok_and(helps) {
            left.clear();
        } else if !left.is_empty() {
            let more = std::mem::take(&mut left);
            let n = more.len();
            lp.evaluate(more, 0, vec![CheckRole::Initial; n], vec![None; n])?;
            fitted = fit(&lp, n_obj);
        }
        let fitted = fitted?;
        cheap_model_used = helps(&fitted);
        // 3. Search.
        let p = lp.progress(SurrogatePhase::Searching, round);
        lp.report(p)?;
        let plan = search(&lp, &fitted, round)?;
        rounds = round;
        let n_new = plan.points.len();
        let first_new = lp.history.len();
        if n_new > 0 {
            lp.evaluate(plan.points, round, plan.roles, plan.estimates)?;
        }
        // 4./5. Stop test at the kernel point that stands for the surrogate's best point.
        let star = plan.star_existing.unwrap_or(first_new);
        let best_after = lp.best().map_or(f64::INFINITY, |(_, m)| m);
        let tol = tolerance(&lp, star);
        let agree =
            match (lp.history.get(star), tol) {
                (Some(r), Some(tol)) => r.record.evaluation.as_ref().is_some_and(|ev| {
                    (ev.objectives[options.objective] - plan.star_pred).abs() <= tol
                }),
                _ => false,
            };
        let stable = tol.is_some_and(|t| best_before - best_after <= t);
        if agree && stable {
            converged = true;
            break;
        }
        if n_new == 0 {
            break;
        }
    }

    let kernel_runs = lp.history.len();
    let Some((best, merit)) = lp.best() else {
        return Err(Error::NoConvergence {
            iterations: kernel_runs,
        });
    };
    let record = lp.history[best].record.clone();
    let Some(evaluation) = record.evaluation else {
        return Err(Error::NoConvergence {
            iterations: kernel_runs,
        });
    };
    Ok(SurrogateResult {
        best,
        x: record.x,
        evaluation,
        merit,
        feasible: record.feasible,
        kernel_runs,
        failed_runs: lp.failed,
        rounds,
        converged,
        model: options.model,
        cheap_model_used,
        history: lp.history,
    })
}

/// Stop tolerance at the kernel point `star` (objective unit); `None` when that point failed.
fn tolerance(lp: &Loop<'_>, star: usize) -> Option<f64> {
    let obj = lp.opts.objective;
    let f = lp.history.get(star)?.record.evaluation.as_ref()?.objectives[obj];
    let (lo, hi) = lp
        .history
        .iter()
        .filter_map(|r| r.record.evaluation.as_ref().map(|e| e.objectives[obj]))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
            (a.min(v), b.max(v))
        });
    Some(lp.opts.rel_tol * f.abs().max(RANGE_FLOOR * (hi - lo)))
}

/// Fits the selected model to every successful kernel point.
fn fit(lp: &Loop<'_>, n_obj: usize) -> Result<Fitted> {
    let d = lp.parameters.len();
    let mut zs = Vec::new();
    let mut ys = Vec::new();
    let mut cs = Vec::new();
    for (i, (r, z)) in lp.history.iter().zip(&lp.z).enumerate() {
        if let Some(ev) = &r.record.evaluation {
            zs.push(z.clone());
            ys.push([ev.objectives.as_slice(), &ev.constraints].concat());
            cs.push(lp.cheap_values.get(i).cloned().flatten());
        }
    }
    if zs.len() < d + 2 {
        return Err(Error::NoConvergence {
            iterations: lp.history.len(),
        });
    }
    let k = ys[0].len();
    let mut learned = vec![Learned::Value; k];
    if cs.iter().flatten().all(|c| c.len() == k) && cs.iter().flatten().count() >= d + 2 {
        let with: Vec<usize> = (0..cs.len()).filter(|&i| cs[i].is_some()).collect();
        let z: Vec<Vec<f64>> = with.iter().map(|&i| zs[i].clone()).collect();
        let y: Vec<Vec<f64>> = with.iter().map(|&i| ys[i].clone()).collect();
        let c: Vec<Vec<f64>> = cs.iter().flatten().cloned().collect();
        learned = choose_learned(&z, &y, &c, n_obj)?;
        if learned.iter().any(|l| *l != Learned::Value) {
            (zs, ys) = (z, y);
            cs = c.into_iter().map(Some).collect();
        }
    }
    transform(&mut ys, &cs, &learned, n_obj);
    let out = OutputScaling::fit(&ys)?;
    let ys: Vec<Vec<f64>> = ys.iter().map(|y| out.forward(y)).collect();
    let mut model: Box<dyn SurrogateModel> = match lp.opts.model {
        ModelKind::Rbf => Box::new(RbfModel::new()),
        ModelKind::Mlp => Box::new(MlpEnsemble::new(lp.opts.mlp.clone())),
    };
    model.fit(&zs, &ys)?;
    Ok(Fitted {
        model,
        out,
        n_obj,
        learned,
    })
}

/// Replaces the outputs `ys` by what the model learns of them. Outputs that are learned themselves are
/// clipped ([`clip_large_values`]); a deviation has no large values where the cheap model follows.
fn transform(ys: &mut [Vec<f64>], cs: &[Option<Vec<f64>>], learned: &[Learned], n_obj: usize) {
    let mut clipped = ys.to_vec();
    clip_large_values(&mut clipped, n_obj);
    for ((y, clipped), c) in ys.iter_mut().zip(clipped).zip(cs) {
        for (j, l) in learned.iter().enumerate() {
            y[j] = match (l, c) {
                (Learned::Value, _) | (_, None) => clipped[j],
                (l, Some(c)) => l.forward(y[j], c[j]),
            };
        }
    }
}

/// Per output, what predicts the kernel best from the cheap model in the leave-one-out test of the RBF
/// ([`RbfModel::leave_one_out`]). Only points with an output up to the median count: large values are clipped in the
/// fit of the value itself, and the minimum lies among the small ones.
fn choose_learned(
    z: &[Vec<f64>],
    y: &[Vec<f64>],
    c: &[Vec<f64>],
    n_obj: usize,
) -> Result<Vec<Learned>> {
    let k = y[0].len();
    let positive = |rows: &[Vec<f64>], j: usize| rows.iter().all(|r| r[j] > 0.0);
    let mut best = vec![(f64::INFINITY, Learned::Value); k];
    let cs: Vec<Option<Vec<f64>>> = c.iter().cloned().map(Some).collect();
    for kind in [Learned::Value, Learned::Difference, Learned::Ratio] {
        let learned: Vec<Learned> = (0..k)
            .map(|j| match kind {
                Learned::Ratio if !(positive(y, j) && positive(c, j)) => Learned::Difference,
                _ => kind,
            })
            .collect();
        let mut t = y.to_vec();
        transform(&mut t, &cs, &learned, n_obj);
        let out = OutputScaling::fit(&t)?;
        let t: Vec<Vec<f64>> = t.iter().map(|r| out.forward(r)).collect();
        let mut model = RbfModel::new();
        model.fit(z, &t)?;
        for (j, b) in best.iter_mut().enumerate() {
            let mut col: Vec<f64> = y.iter().map(|r| r[j]).collect();
            col.sort_by(f64::total_cmp);
            let median = col[(col.len() - 1) / 2];
            let error: f64 = (model.leave_one_out(j).iter().zip(y).zip(c))
                .filter(|((_, y), _)| y[j] <= median)
                .map(|((e, _), c)| (e * out.scale[j] * learned[j].slope(c[j])).powi(2))
                .sum();
            if error < b.0 {
                *b = (error, learned[j]);
            }
        }
    }
    Ok(best.into_iter().map(|(_, l)| l).collect())
}

/// Clips large output values before the fit (Regis & Shoemaker, INFORMS J. Comput. 19 (2007)
/// 497–509, §4: "replace large function values by the median"). Kernel outputs of power
/// electronics span orders of magnitude (a few W at the optimum, kW in thermal runaway), and
/// an interpolant through them oscillates far below the true minimum. Only the shape near the
/// minimum matters, so:
/// - objective columns: values above the column median are set to the median;
/// - constraint columns: values above c = max(median, 0) + (median − min) are set to c, which
///   is > 0 whenever a clipped value was infeasible, so feasibility is kept.
///
/// The clipped values only shape the surrogate; kernel records keep the true values, and the
/// estimates in the clipped region are low by design.
fn clip_large_values(ys: &mut [Vec<f64>], n_obj: usize) {
    let Some(k) = ys.first().map(Vec::len) else {
        return;
    };
    for j in 0..k {
        let mut col: Vec<f64> = ys.iter().map(|y| y[j]).collect();
        col.sort_by(f64::total_cmp);
        let n = col.len();
        let median = if n % 2 == 1 {
            col[n / 2]
        } else {
            0.5 * (col[n / 2 - 1] + col[n / 2])
        };
        let cap = if j < n_obj {
            median
        } else {
            median.max(0.0) + (median - col[0])
        };
        for y in ys.iter_mut() {
            y[j] = y[j].min(cap);
        }
    }
}

/// Points the kernel checks in one round.
struct Plan {
    points: Vec<Vec<f64>>,
    roles: Vec<CheckRole>,
    estimates: Vec<Option<SurrogateEstimate>>,
    /// Predicted objective at the surrogate's best point (objective unit).
    star_pred: f64,
    /// Index of the evaluated point that stands for the surrogate's best point when that is
    /// closer than `min_separation` to it; `None` when it is the first new point.
    star_existing: Option<usize>,
}

/// Local refinement on the surrogate mean from `start` (normalised point); returns the
/// refined point (continuous coordinates moved, integer ones fixed).
fn refine(lp: &Loop<'_>, fitted: &Fitted, start: &[f64]) -> Vec<f64> {
    let continuous: Vec<usize> = (0..lp.parameters.len())
        .filter(|&i| {
            lp.parameters[i].kind == ParameterKind::Continuous
                && lp.scaling.axes[i].upper > lp.scaling.axes[i].lower
        })
        .collect();
    let mut cur = start.to_vec();
    if continuous.is_empty() {
        return cur;
    }
    let n_blocks = continuous.len().div_ceil(4);
    let size = continuous.len().div_ceil(n_blocks);
    let cycles = if n_blocks == 1 { 1 } else { 2 };
    let options = OptimizeOptions {
        objective: 0,
        constraint_mode: lp.opts.constraint_mode,
        scalar_method: ScalarMethod::Brent,
        x_tol: if fitted.needs_cheap() {
            CHEAP_REFINE_X_TOL
        } else {
            REFINE_X_TOL
        },
        max_evaluations: REFINE_BUDGET,
    };
    let obj = lp.opts.objective;
    let n_obj = fitted.n_obj;
    for _ in 0..cycles {
        for block in continuous.chunks(size) {
            let params: Vec<Parameter> = block
                .iter()
                .map(|&i| Parameter {
                    name: format!("z{i}"),
                    lower: -1.0,
                    upper: 1.0,
                    kind: ParameterKind::Continuous,
                    initial: Some(cur[i]),
                })
                .collect();
            let base = cur.clone();
            let mut f = |y: &[f64]| -> Result<Evaluation> {
                let mut z = base.clone();
                for (k, &i) in block.iter().enumerate() {
                    z[i] = y[k];
                }
                let p = fitted.predict(lp, &[z], obj)?;
                let mean = &p[0].0;
                Ok(Evaluation {
                    objectives: vec![mean[obj]],
                    constraints: mean[n_obj..].to_vec(),
                })
            };
            // A refinement that finds no feasible point on the surrogate keeps the start.
            if let Ok(r) = minimize(&params, &mut f, &options, &mut |_| Control::Continue) {
                for (k, &i) in block.iter().enumerate() {
                    cur[i] = r.x[k];
                }
            }
        }
    }
    lp.scaling.snap(&cur)
}

/// Candidate entry: normalised point, mean and std (caller's units), rank.
type Entry = (Vec<f64>, Vec<f64>, Vec<f64>, Rank);

/// Search on the surrogate and selection of the kernel checks of one round.
fn search(lp: &Loop<'_>, fitted: &Fitted, round: usize) -> Result<Plan> {
    let opts = lp.opts;
    let d = lp.parameters.len();
    let obj = opts.objective;
    let n_obj = fitted.n_obj;
    let (mut candidates, mut check_best, mut check_uncertain) =
        (opts.candidates, opts.check_best, opts.check_uncertain);
    if fitted.needs_cheap() {
        candidates = candidates.min(CHEAP_CANDIDATES);
        check_best = check_best.min(CHEAP_CHECKS.0);
        check_uncertain = check_uncertain.min(CHEAP_CHECKS.1);
    }
    let cz: Vec<Vec<f64>> = latin_hypercube(candidates, d, derive_seed(opts.seed, round as u64))
        .into_iter()
        .map(|u| {
            lp.scaling
                .snap(&u.iter().map(|v| 2.0 * v - 1.0).collect::<Vec<f64>>())
        })
        .collect();
    let cp = fitted.predict(lp, &cz, obj)?;
    let rank = |mean: &[f64]| lp.rank(mean[obj], &mean[n_obj..]);
    let cr: Vec<Rank> = cp.iter().map(|(m, _, _)| rank(m)).collect();
    let mut order: Vec<usize> = (0..cz.len()).collect();
    order.sort_by(|&a, &b| cr[a].cmp(&cr[b]).then(a.cmp(&b)));

    // Local refinement from the best separated feasible candidates and the best kernel point.
    let mut starts: Vec<Vec<f64>> = Vec::new();
    for &i in &order {
        if starts.len() >= opts.local_starts || cr[i].infeasible {
            break;
        }
        if starts.iter().all(|s| cheb(s, &cz[i]) >= START_SEPARATION) {
            starts.push(cz[i].clone());
        }
    }
    if let Some((b, _)) = lp.best() {
        starts.push(lp.z[b].clone());
    }
    let refined: Vec<Vec<f64>> = starts.iter().map(|s| refine(lp, fitted, s)).collect();
    let rp = fitted.predict(lp, &refined, obj)?;

    // Pool of refined points and candidates, best first (stable sort: refined points win
    // ties with candidates).
    let mut pool: Vec<Entry> = refined
        .into_iter()
        .zip(rp)
        .map(|(z, (m, s, _))| {
            let r = rank(&m);
            (z, m, s, r)
        })
        .collect();
    pool.extend(
        order
            .iter()
            .map(|&i| (cz[i].clone(), cp[i].0.clone(), cp[i].1.clone(), cr[i])),
    );
    pool.sort_by(|a, b| a.3.cmp(&b.3));

    let mut points: Vec<Vec<f64>> = Vec::new();
    let mut roles = Vec::new();
    let mut estimates = Vec::new();
    let (star_z, star_pred) = (pool[0].0.clone(), pool[0].1[obj]);
    for (z, m, s, _) in &pool {
        if points.len() >= check_best {
            break;
        }
        if lp.is_new(z, &points) {
            points.push(z.clone());
            roles.push(CheckRole::Best);
            estimates.push(Some(fitted.estimate(m, s)));
        }
    }
    let star_existing = if points.first() == Some(&star_z) {
        None
    } else {
        // The surrogate's best point is too close to an evaluated one: that point stands for
        // it in the stop test.
        (0..lp.z.len()).min_by(|&a, &b| {
            cheb(&lp.z[a], &star_z)
                .total_cmp(&cheb(&lp.z[b], &star_z))
                .then(a.cmp(&b))
        })
    };

    // Most uncertain candidates (objective std, standardised units).
    if check_uncertain > 0 {
        let mut by_std: Vec<usize> = (0..cz.len()).collect();
        by_std.sort_by(|&a, &b| cp[b].2.total_cmp(&cp[a].2).then(a.cmp(&b)));
        let mut taken = 0;
        for i in by_std {
            if taken >= check_uncertain {
                break;
            }
            if lp.is_new(&cz[i], &points) {
                points.push(cz[i].clone());
                roles.push(CheckRole::Uncertain);
                estimates.push(Some(fitted.estimate(&cp[i].0, &cp[i].1)));
                taken += 1;
            }
        }
    }

    // Points spread over the predicted Pareto front of objectives 0 and 1.
    if n_obj >= 2 && opts.check_pareto > 0 {
        let pairs: Vec<(f64, f64)> = cp
            .iter()
            .map(|(m, _, _)| {
                if m[n_obj..].iter().all(|&g| g <= 0.0) {
                    (m[0], m[1])
                } else {
                    (f64::NAN, f64::NAN)
                }
            })
            .collect();
        let mut front = pareto_front(&pairs);
        front.sort_by(|&a, &b| pairs[a].0.total_cmp(&pairs[b].0).then(a.cmp(&b)));
        let want = opts.check_pareto.min(front.len());
        for k in 0..want {
            let pos = if want == 1 {
                0
            } else {
                (k * (front.len() - 1) + (want - 1) / 2) / (want - 1)
            };
            let i = front[pos];
            if lp.is_new(&cz[i], &points) {
                points.push(cz[i].clone());
                roles.push(CheckRole::Pareto);
                estimates.push(Some(fitted.estimate(&cp[i].0, &cp[i].1)));
            }
        }
    }

    Ok(Plan {
        points,
        roles,
        estimates,
        star_pred,
        star_existing,
    })
}
