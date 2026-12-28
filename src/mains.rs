//! Mains current of a calculated circuit: harmonics, distortion, power factor, and the comparison with
//! the limits of IEC 61000-3-2 and IEC 61000-3-12.
//!
//! [`analyse_mains`] takes voltage and current of every phase from a run and maps them to
//! [`jouleon_core::power`] and [`jouleon_core::mains`]; the limits come from `jouleon-library`. The
//! result carries [`MainsNote`]s about what it does not contain. It never says that a limit is met.

use jouleon_core::circuit::{Circuit, Element, ElementKind, Waveform};
use jouleon_core::mains::{HarmonicComparison, MainsOperation};
use jouleon_core::power::{
    power_figures, signal_spectrum, total_power, PowerFigures, SignalSpectrum, TotalPower,
    MAINS_ORDERS,
};
use jouleon_core::{Error, Result};
use jouleon_library::HarmonicLimit;
use serde::{Deserialize, Serialize};

/// Change of the current between the evaluated periods above which [`MainsNote::NotSettled`] is given (1).
const SETTLED: f64 = 0.01;

/// Voltage distortion THD_F above which [`MainsNote::DistortedSupply`] is given (1).
const DISTORTED: f64 = 0.02;

/// Voltage and current of one phase at the times of a run.
#[derive(Debug, Clone, Copy)]
pub struct MainsPhase<'a> {
    /// Voltage from line to neutral in V.
    pub v: &'a [f64],
    /// Current into the device in A.
    pub i: &'a [f64],
}

/// Settings of [`analyse_mains`].
#[derive(Debug, Clone, PartialEq)]
pub struct MainsSettings {
    /// Times in s between which whole periods are evaluated.
    pub range: [f64; 2],
    /// Fundamental frequency in Hz ([`fundamental_frequency`]); `None`: the range is one period.
    pub f_1: Option<f64>,
    /// Limits to compare with; `None`: no comparison.
    pub limit: Option<HarmonicLimit>,
    /// Short-circuit ratio R_sce of the point of connection for limits that depend on it; `None`: the
    /// lowest one of the table.
    pub r_sce: Option<f64>,
}

/// Harmonics and power of one phase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MainsPhaseResult {
    /// Harmonics of the voltage.
    pub voltage: SignalSpectrum,
    /// Harmonics of the current.
    pub current: SignalSpectrum,
    /// Active, apparent and reactive power, displacement and power factor.
    pub power: PowerFigures,
    /// Currents of the orders 2 to 40, limits and margins; `None` without a limit or a current.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<HarmonicComparison>,
}

/// What to know about a result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum MainsNote {
    /// The limits are for another range of the input current.
    OtherCurrentRange {
        /// Largest input current of a phase in A (RMS).
        i: f64,
        /// Range of the limits in A.
        range: [f64; 2],
    },
    /// No short-circuit ratio was given: the row of the table with the lowest one, and the lowest limits.
    LowestRatio {
        /// Its short-circuit ratio.
        r_sce: f64,
    },
    /// The current is not the same in the evaluated periods, e.g. the range holds the start of the run.
    NotSettled {
        /// Largest change of its RMS value from the first or the last but one of these periods to the
        /// last one, relative to the last one (1).
        change: f64,
    },
    /// The voltage is distorted, and its harmonics draw a part of the harmonic currents.
    DistortedSupply {
        /// Its THD_F (1).
        thd: f64,
    },
}

impl std::fmt::Display for MainsNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OtherCurrentRange { i, range } => write!(
                f,
                "the limits are for an input current from {} A to {} A per phase, the calculated one \
                 is {i:.3} A",
                range[0], range[1]
            ),
            Self::LowestRatio { r_sce } => write!(
                f,
                "no short-circuit ratio was given: the limits are those for R_sce = {r_sce}, the \
                 lowest ones of the table"
            ),
            Self::NotSettled { change } => write!(
                f,
                "the current has not settled: its RMS value changes by {:.1} % within the evaluated \
                 range, take a later range or calculate more periods",
                change * 100.0
            ),
            Self::DistortedSupply { thd } => write!(
                f,
                "the supply voltage has a distortion of {:.1} %: its harmonics cause a part of the \
                 harmonic currents",
                thd * 100.0
            ),
        }
    }
}

/// Result of [`analyse_mains`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MainsAnalysis {
    /// One result per phase.
    pub phases: Vec<MainsPhaseResult>,
    /// Power of all phases together.
    pub total: TotalPower,
    /// The limits that were compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<HarmonicLimit>,
    /// What to know about the result.
    pub notes: Vec<MainsNote>,
}

/// Harmonics and power of the `phases` of a run with the times `t` in s, compared with a limit. Limits
/// per W (class D of IEC 61000-3-2) refer to the active power of all phases.
///
/// Errors: those of [`power_figures`] and
/// [`HarmonicTable::compare`](jouleon_core::mains::HarmonicTable::compare);
/// [`Error::InvalidParameter`] without a phase.
pub fn analyse_mains(
    t: &[f64],
    phases: &[MainsPhase],
    settings: &MainsSettings,
) -> Result<MainsAnalysis> {
    let Some(first) = phases.first() else {
        return Err(Error::InvalidParameter("mains: no phase was given".into()));
    };
    let range = settings.range;
    let spectrum = |y: &[f64], f_1| signal_spectrum(t, y, range, f_1, MAINS_ORDERS);
    // One frequency for all phases.
    let f_1 = match settings.f_1 {
        Some(f) => f,
        None => spectrum(first.v, None)?.f_1,
    };
    let mut notes = Vec::new();
    let mut results = Vec::with_capacity(phases.len());
    let mut change = 0.0f64;
    for p in phases {
        let current = spectrum(p.i, Some(f_1))?;
        change = change.max(change_within(t, p.i, &current)?);
        results.push(MainsPhaseResult {
            voltage: spectrum(p.v, Some(f_1))?,
            power: power_figures(t, p.v, p.i, range, Some(f_1))?,
            current,
            comparison: None,
        });
    }
    if change > SETTLED {
        notes.push(MainsNote::NotSettled { change });
    }
    let thd = results.iter().filter_map(|p| p.voltage.thd_f);
    let thd = thd.fold(0.0, f64::max);
    if thd > DISTORTED {
        notes.push(MainsNote::DistortedSupply { thd });
    }
    let figures: Vec<PowerFigures> = results.iter().map(|p| p.power.clone()).collect();
    let total = total_power(&figures);
    if let Some(limit) = &settings.limit {
        for p in results.iter_mut().filter(|p| p.power.i_1 > 0.0) {
            let operation = MainsOperation {
                i_1: p.power.i_1,
                p: total.p.abs(),
                i_rms: p.power.i_rms,
                r_sce: settings.r_sce,
            };
            p.comparison = Some(limit.table.compare(&p.current.harmonics, &operation)?);
        }
        let i = figures.iter().map(|p| p.i_rms).fold(0.0, f64::max);
        let [from, to] = limit.input_current;
        if i <= from || i > to {
            notes.push(MainsNote::OtherCurrentRange {
                i,
                range: limit.input_current,
            });
        }
        let lowest = limit.table.rows.first().and_then(|r| r.r_sce);
        if let (Some(r_sce), None) = (lowest, settings.r_sce) {
            notes.push(MainsNote::LowestRatio { r_sce });
        }
    }
    Ok(MainsAnalysis {
        phases: results,
        total,
        limit: settings.limit.clone(),
        notes,
    })
}

/// Largest relative change of the RMS value of `i` from the first and from the last but one of the evaluated
/// periods to the last one; 0 for one period.
fn change_within(t: &[f64], i: &[f64], s: &SignalSpectrum) -> Result<f64> {
    if s.periods < 2 || s.rms <= 0.0 {
        return Ok(0.0);
    }
    let period = 1.0 / s.f_1;
    let end = s.start + s.periods as f64 * period;
    let rms = |k: f64| -> Result<f64> {
        // A little more than the period, so that rounding does not lose it.
        let from = (end - (k + 1.0 + 1e-9) * period).max(t[0]);
        Ok(signal_spectrum(t, i, [from, end - k * period], Some(s.f_1), 1)?.rms)
    };
    let last = rms(0.0)?.max(f64::MIN_POSITIVE);
    let change = |k: f64| Ok::<f64, Error>((rms(k)? / last - 1.0).abs());
    Ok(change(1.0)?.max(change(s.periods as f64 - 1.0)?))
}

/// Fundamental frequency in Hz of the slow signals of `c`: the lowest one of its sine sources and of the
/// sine modulation of its gates; `None` if it has neither.
pub fn fundamental_frequency(c: &Circuit) -> Option<f64> {
    let sources = c.elements.iter().filter_map(|e| match &e.kind {
        ElementKind::VoltageSource(Waveform::Sine { f, .. })
        | ElementKind::CurrentSource(Waveform::Sine { f, .. }) => Some(*f),
        _ => None,
    });
    let gates = c.elements.iter().filter_map(Element::gate);
    let modulation = gates.filter_map(|g| g.sine.as_ref().map(|s| s.f_m));
    sources
        .chain(modulation)
        .filter(|f| *f > 0.0)
        .reduce(f64::min)
}
