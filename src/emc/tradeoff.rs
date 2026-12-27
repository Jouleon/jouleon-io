//! Disturbance against switching losses: the EMC analysis over gate resistance and switching
//! frequency.
//!
//! Slow edges lower the disturbance and raise the switching losses. Every point is a full
//! [`analyse_emission`] with real edges; there is no shortcut with ideal switches or interpolation
//! between the points, so a point is what the EMC analysis gives for the same values.

use jouleon_core::circuit::{Control, ElementKind, Progress, Waveform};
use jouleon_core::emc::Margin;
use serde::{Deserialize, Serialize};

use super::{
    analyse_emission, context_of, own_circuit, settings, Detector, EmcSettings, EmissionAnalysis,
    EmissionContext,
};
use crate::circuit::CircuitRunError;
use crate::parallel::{map_points, threads};
use crate::schematic::{Schematic, SymbolData};
use crate::{CircuitAnalysis, Project, Study};

/// Most points of one [`trade_off`] (count).
pub const MAX_TRADE_OFF_POINTS: usize = 100;

/// Values to calculate, every gate resistance with every frequency.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeOffSettings {
    /// Turn-on gate resistances outside the device in Ω (finite, > 0). The turn-off resistance
    /// keeps its ratio to the turn-on resistance; if that is 0 Ω now, it follows the turn-on
    /// resistance. Empty: the present values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub r_g_on: Vec<f64>,
    /// Switching frequencies in Hz (finite, > 0) of the fastest gate; the others keep their ratio
    /// to it. Dead times stay. Empty: the present one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub f_sw: Vec<f64>,
}

/// One point of a [`trade_off`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeOffPoint {
    /// Turn-on gate resistance in Ω.
    pub r_g_on: f64,
    /// Turn-off gate resistance in Ω.
    pub r_g_off: f64,
    /// Switching frequency of the fastest gate in Hz.
    pub f_sw: f64,
    /// Its values; `None` if the calculation failed.
    pub result: Option<TradeOffResult>,
    /// Why the calculation failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// True if no other point has both a larger margin and a smaller loss.
    pub pareto: bool,
}

/// Values of a [`TradeOffPoint`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeOffResult {
    /// The spectral line with the smallest margin to a limit: frequency, level and margin.
    pub worst: Margin,
    /// Name of this limit.
    pub limit: String,
    /// Its detector.
    pub detector: Detector,
    /// Mean loss of all devices in W: conduction, switching and recovery.
    pub p_devices: f64,
    /// Highest junction temperature in °C. It follows from the losses only with
    /// [`super::EmissionEdges::r_th`].
    pub t_j_max: f64,
}

/// `emc` and `schematic` with the values of a point.
fn with_values(
    schematic: &Schematic,
    emc: &EmcSettings,
    r_g_on: Option<f64>,
    f_sw: Option<f64>,
) -> Result<(Schematic, EmcSettings), CircuitRunError> {
    let mut s = schematic.clone();
    let mut emc = emc.clone();
    let edges = emc.edges.as_mut().ok_or_else(|| {
        settings("the comparison with the switching losses needs real edges in the EMC settings")
    })?;
    if let Some(r) = r_g_on {
        let d = &mut edges.drive;
        d.r_g_off = if d.r_g_on > 0.0 {
            d.r_g_off * (r / d.r_g_on)
        } else {
            r
        };
        d.r_g_on = r;
    }
    if let Some(f) = f_sw {
        let ratio = f / highest_frequency(schematic)?;
        for y in &mut s.symbols {
            match &mut y.data {
                SymbolData::Switch { gate, .. }
                | SymbolData::Mosfet { gate, .. }
                | SymbolData::Igbt { gate, .. } => gate.f_sw *= ratio,
                _ => {}
            }
        }
    }
    Ok((s, emc))
}

/// Frequency in Hz of the fastest gate.
fn highest_frequency(schematic: &Schematic) -> Result<f64, CircuitRunError> {
    let f = schematic
        .symbols
        .iter()
        .filter_map(|y| match &y.data {
            SymbolData::Switch { gate, .. }
            | SymbolData::Mosfet { gate, .. }
            | SymbolData::Igbt { gate, .. } => Some(gate.f_sw),
            _ => None,
        })
        .fold(0.0, f64::max);
    if f > 0.0 {
        Ok(f)
    } else {
        Err(settings("nothing in the circuit has a gate"))
    }
}

/// Calculates the disturbance voltage, the losses and the junction temperatures of `schematic` for
/// all values of `x` and marks the points that no other point beats in both margin and loss.
///
/// The points run in parallel ([`crate::parallel::threads`]). `done(finished, total)` is called
/// after each; it and `observer` can stop the calculation. A point that fails keeps its error, the
/// others go on.
///
/// Errors: [`CircuitRunError::Settings`] without real edges, a limit or a gate, for more than
/// [`MAX_TRADE_OFF_POINTS`] points or invalid values, and for a source with a period of its own if
/// the frequency changes; [`CircuitRunError::Solver`] with `Cancelled` if it was stopped.
pub fn trade_off(
    schematic: &Schematic,
    emc: &EmcSettings,
    context: &EmissionContext,
    x: &TradeOffSettings,
    observer: &mut dyn FnMut(Progress) -> Control,
    done: &mut dyn FnMut(usize, usize) -> Control,
) -> Result<Vec<TradeOffPoint>, CircuitRunError> {
    let invalid = |v: &&f64| !(v.is_finite() && **v > 0.0);
    if let Some(v) = x.r_g_on.iter().chain(&x.f_sw).find(invalid) {
        return Err(settings(format!("{v} must be finite and > 0")));
    }
    if emc.limits.is_empty() && emc.own_limits.is_empty() {
        return Err(settings(
            "the comparison with the switching losses needs a limit",
        ));
    }
    let c = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let own_period = |e: &jouleon_core::circuit::Element| {
        matches!(&e.kind,
            ElementKind::VoltageSource(w) | ElementKind::CurrentSource(w)
                if !matches!(w, Waveform::Dc { .. }))
    };
    if !x.f_sw.is_empty() {
        if let Some(e) = c.circuit.elements.iter().find(|e| own_period(e)) {
            return Err(settings(format!(
                "{}: the switching frequency cannot change next to a source with a period of its own",
                e.name
            )));
        }
    }
    let or_present = |v: &[f64]| -> Vec<Option<f64>> {
        if v.is_empty() {
            vec![None]
        } else {
            v.iter().copied().map(Some).collect()
        }
    };
    let mut points = Vec::new();
    for f in or_present(&x.f_sw) {
        for r in or_present(&x.r_g_on) {
            points.push(with_values(schematic, emc, r, f)?);
        }
    }
    if points.len() > MAX_TRADE_OFF_POINTS {
        return Err(settings(format!(
            "{} points, at most {MAX_TRADE_OFF_POINTS}",
            points.len()
        )));
    }
    let cancelled = |r: &Result<EmissionAnalysis, CircuitRunError>| {
        matches!(
            r,
            Err(CircuitRunError::Solver(jouleon_core::Error::Cancelled))
        )
    };
    let results = map_points(
        &points,
        threads(),
        |(s, emc), observer| analyse_emission(s, emc, context, observer),
        &cancelled,
        observer,
        &mut |finished, total, _| done(finished, total),
    )
    .ok_or(CircuitRunError::Solver(jouleon_core::Error::Cancelled))?;
    let mut out = Vec::with_capacity(points.len());
    for ((s, emc), r) in points.iter().zip(results) {
        let drive = emc.edges.as_ref().map(|e| e.drive);
        let r = r.and_then(|r| {
            smallest(&r).ok_or_else(|| settings("the limits cover no line of the spectrum"))
        });
        let (result, error) = match r {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e.to_string())),
        };
        out.push(TradeOffPoint {
            r_g_on: drive.map_or(0.0, |d| d.r_g_on),
            r_g_off: drive.map_or(0.0, |d| d.r_g_off),
            f_sw: highest_frequency(s)?,
            result,
            error,
            pareto: false,
        });
    }
    mark_front(&mut out);
    Ok(out)
}

/// The values of a point from its EMC analysis.
fn smallest(r: &EmissionAnalysis) -> Option<TradeOffResult> {
    let (m, worst) = r
        .margins
        .iter()
        .filter_map(|m| Some((m, *m.worst.first()?)))
        .min_by(|a, b| a.1.margin.total_cmp(&b.1.margin))?;
    Some(TradeOffResult {
        worst,
        limit: m.name.clone(),
        detector: m.detector,
        p_devices: r.device_loss(),
        t_j_max: r.devices.iter().map(|d| d.t_j).fold(f64::MIN, f64::max),
    })
}

/// Marks the points that no other point beats: none is at least as good in margin and loss and
/// better in one of them.
fn mark_front(points: &mut [TradeOffPoint]) {
    let values: Vec<Option<(f64, f64)>> = points
        .iter()
        .map(|p| p.result.as_ref().map(|r| (r.worst.margin, r.p_devices)))
        .collect();
    for (p, v) in points.iter_mut().zip(&values) {
        let Some((margin, loss)) = *v else { continue };
        p.pareto = !values
            .iter()
            .flatten()
            .any(|&(m, l)| m >= margin && l <= loss && (m > margin || l < loss));
    }
}

/// [`trade_off`] for the own circuit of `project` with its EMC settings, or `emc` if given.
///
/// Errors: [`CircuitRunError::Settings`] for a project without an own circuit, and those of
/// [`trade_off`].
pub fn trade_off_project(
    project: &Project,
    emc: Option<&EmcSettings>,
    x: &TradeOffSettings,
    observer: &mut dyn FnMut(Progress) -> Control,
    done: &mut dyn FnMut(usize, usize) -> Control,
) -> Result<Vec<TradeOffPoint>, CircuitRunError> {
    let (schematic, emc) = own_circuit(project, emc)?;
    trade_off(schematic, &emc, &context_of(project), x, observer, done)
}

/// Puts the gate resistances and the switching frequency of `point` into `project`: the gates of the
/// schematic, the times of its analysis, which scale with the period, and the EMC settings `emc`
/// (default: those of the project).
///
/// Errors: [`CircuitRunError::Settings`] for a project without an own circuit, real edges or gate.
pub fn apply_trade_off(
    project: &mut Project,
    emc: Option<&EmcSettings>,
    point: &TradeOffPoint,
) -> Result<(), CircuitRunError> {
    let (_, emc) = own_circuit(project, emc)?;
    if let Study::Circuit {
        schematic,
        analysis,
        ..
    } = &mut project.study
    {
        apply_trade_off_to_circuit(schematic, analysis, &emc, point)?;
    }
    Ok(())
}

/// [`apply_trade_off`] for a circuit without a project: `emc` with the gate resistances of `point`
/// goes into `analysis`.
///
/// Errors: [`CircuitRunError::Settings`] without real edges or a gate; nothing changes then.
pub fn apply_trade_off_to_circuit(
    schematic: &mut Schematic,
    analysis: &mut CircuitAnalysis,
    emc: &EmcSettings,
    point: &TradeOffPoint,
) -> Result<(), CircuitRunError> {
    let ratio = highest_frequency(schematic)? / point.f_sw;
    let same = (ratio - 1.0).abs() < 1e-12;
    let (s, mut new) = with_values(schematic, emc, None, (!same).then_some(point.f_sw))?;
    if let Some(e) = &mut new.edges {
        e.drive.r_g_on = point.r_g_on;
        e.drive.r_g_off = point.r_g_off;
    }
    *schematic = s;
    analysis.emc = Some(new);
    if !same {
        analysis.t_stop *= ratio;
        analysis.h_max *= ratio;
        analysis.period = analysis.period.map(|t| t * ratio);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jouleon_core::emc::Trace;

    /// Margin and loss: (−10 dB, 5 W) and (0 dB, 8 W) are on the front, (−5 dB, 9 W) loses against
    /// the second, a failed point is never on it.
    #[test]
    fn the_front_by_hand() {
        let point = |v: Option<(f64, f64)>| TradeOffPoint {
            r_g_on: 1.0,
            r_g_off: 1.0,
            f_sw: 1e5,
            result: v.map(|(margin, p_devices)| TradeOffResult {
                worst: Margin {
                    f: 1e6,
                    trace: Trace::Line1,
                    level: 60.0 - margin,
                    limit: 60.0,
                    margin,
                },
                limit: "x".into(),
                detector: Detector::Average,
                p_devices,
                t_j_max: 25.0,
            }),
            error: None,
            pareto: false,
        };
        let mut p = [
            point(Some((-10.0, 5.0))),
            point(Some((0.0, 8.0))),
            point(Some((-5.0, 9.0))),
            point(None),
        ];
        mark_front(&mut p);
        assert_eq!(p.map(|p| p.pareto), [true, true, false, false]);
    }
}
