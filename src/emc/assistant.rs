//! Filter assistant: proposes an EMC filter for a schematic, draws it in and calculates the
//! disturbance voltage again.
//!
//! The start values come from [`jouleon_core::emc::design_filter`]. They know neither the
//! parasitics of the parts nor how the converter changes the filter, so the circuit with the filter
//! is calculated with the same settings as before, and what is still missing goes into the next
//! design. [`FilterProposal::after`] is the calculation of the drawn circuit, not a prediction.

use jouleon_core::circuit::{Control, Progress};
use jouleon_core::emc::{
    damping_branch, design_filter, required_attenuation, y_capacitance_limit, AttenuationPoint,
    CommonModeChoke, DampingBranch, FilterTargets, FilterValues, Trace,
};
use jouleon_library::find_choke_material;
use serde::{Deserialize, Serialize};

use super::chain::{draw_filter, Link, NewPart};
use super::{
    analyse_emission, analyse_filter, context_of, network, settings, Detector, EmcSettings,
    EmissionAnalysis, EmissionContext, FilterAnalysis, FilterSettings, SupplyPower,
    STABILITY_RESERVE,
};
use crate::circuit::CircuitRunError;
use crate::schematic::{ChokeData, Parasitics, Schematic, SymbolData};
use crate::{Project, Study};

/// Most designs per number of stages (count).
const ROUNDS: usize = 4;

/// Gain of the margin in dB from one design to the next below which more of the same does not help:
/// then the parasitics of the parts decide, not their main values.
const PROGRESS: f64 = 3.0;

/// Ratios C_d/C of the damping branch that are tried, the smallest first (dimensionless).
const DAMPING: [f64; 5] = [0.5, 1.0, 2.0, 4.0, 8.0];

/// What limits the capacitors to the reference.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YLimit {
    /// Leakage current at the mains.
    Leakage {
        /// Largest leakage current in A (RMS, finite, > 0).
        i: f64,
        /// Mains voltage from line to earth in V (RMS, finite, > 0).
        v: f64,
        /// Mains frequency in Hz (finite, > 0).
        f: f64,
    },
    /// Largest capacitance from one line to the reference in F (finite, > 0), all stages together and
    /// with the capacitors that are already drawn at the lines.
    Capacitance(f64),
}

/// Input of the filter assistant. The parasitics are assumptions for parts that nobody has chosen
/// yet; replace them by the values of the real parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantSettings {
    /// Distance to keep from the limits in dB (finite, ≥ 0).
    #[serde(default = "d_reserve")]
    pub reserve: f64,
    /// LC stages, 1 or 2 (count); `None`: one, and two if one is not enough.
    #[serde(default)]
    pub stages: Option<u32>,
    /// Limit of the capacitors to the reference.
    pub y_limit: YLimit,
    /// Capacitance between the lines of each stage in F (finite, > 0).
    #[serde(default = "d_c_x")]
    pub c_x: f64,
    /// Stray inductance of the choke as a part of its inductance (0 to 1).
    #[serde(default = "d_leakage")]
    pub leakage_ratio: f64,
    /// Id of the core material of the choke (`jouleon_library::builtin_choke_materials`).
    #[serde(default = "d_material")]
    pub material: String,
    /// Assumed resistance of each winding of the choke in Ω (finite, ≥ 0).
    #[serde(default = "d_r")]
    pub r_choke: f64,
    /// Assumed winding capacitance of the choke and the inductors in F (finite, ≥ 0).
    #[serde(default = "d_c_par")]
    pub c_par: f64,
    /// Assumed quality factor of the inductors at the resonance with `c_par` (finite, > 0): their
    /// parallel resistance is `q_self`·√(L/`c_par`). Without this loss the calculation shows
    /// resonances far above those of real parts.
    #[serde(default = "d_q_self")]
    pub q_self: f64,
    /// Assumed series resistance of the capacitors between the lines in Ω (finite, ≥ 0).
    #[serde(default = "d_esr")]
    pub esr_x: f64,
    /// Assumed series inductance of the capacitors between the lines in H (finite, ≥ 0).
    #[serde(default = "d_esl_x")]
    pub esl_x: f64,
    /// Assumed series resistance of the capacitors to the reference in Ω (finite, ≥ 0).
    #[serde(default = "d_esr_y")]
    pub esr_y: f64,
    /// Assumed series inductance of the capacitors to the reference in H (finite, ≥ 0).
    #[serde(default = "d_esl_y")]
    pub esl_y: f64,
    /// Add a damping branch if the filter could make the control of the converter oscillate
    /// ([`STABILITY_RESERVE`]).
    #[serde(default = "d_damping")]
    pub damping: bool,
}

fn d_reserve() -> f64 {
    6.0
}
fn d_c_x() -> f64 {
    1e-6
}
fn d_leakage() -> f64 {
    0.01
}
fn d_material() -> String {
    "example-mnzn-5000".into()
}
fn d_r() -> f64 {
    5e-3
}
fn d_c_par() -> f64 {
    20e-12
}
fn d_q_self() -> f64 {
    10.0
}
fn d_esr_y() -> f64 {
    50e-3
}
fn d_esr() -> f64 {
    10e-3
}
fn d_esl_x() -> f64 {
    15e-9
}
fn d_esl_y() -> f64 {
    8e-9
}
fn d_damping() -> bool {
    true
}

impl AssistantSettings {
    /// The defaults with the limit `y_limit`: 6 dB reserve, as few stages as possible, 1 µF between the lines, a
    /// choke of the material `example-mnzn-5000` with 1 % stray inductance.
    pub fn new(y_limit: YLimit) -> Self {
        Self {
            reserve: d_reserve(),
            stages: None,
            y_limit,
            c_x: d_c_x(),
            leakage_ratio: d_leakage(),
            material: d_material(),
            r_choke: d_r(),
            c_par: d_c_par(),
            q_self: d_q_self(),
            esr_x: d_esr(),
            esr_y: d_esr_y(),
            esl_x: d_esl_x(),
            esl_y: d_esl_y(),
            damping: d_damping(),
        }
    }

    /// Checks the assumptions; `jouleon-core` checks the rest.
    fn validate(&self) -> Result<(), String> {
        for (name, x) in [
            ("reserve", self.reserve),
            ("r_choke", self.r_choke),
            ("c_par", self.c_par),
            ("esr_x", self.esr_x),
            ("esl_x", self.esl_x),
            ("esr_y", self.esr_y),
            ("esl_y", self.esl_y),
        ] {
            if !(x.is_finite() && x >= 0.0) {
                return Err(format!("{name} = {x} must be finite and >= 0"));
            }
        }
        if self.stages.is_some_and(|n| !(1..=2).contains(&n)) {
            return Err("stages must be 1 or 2".into());
        }
        if !(self.q_self.is_finite() && self.q_self > 0.0) {
            return Err(format!("q_self = {} must be finite and > 0", self.q_self));
        }
        Ok(())
    }
}

/// Needed attenuation of both modes at the frequencies where the limits are exceeded.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NeededAttenuation {
    /// Common mode.
    pub common_mode: Vec<AttenuationPoint>,
    /// Differential mode.
    pub differential_mode: Vec<AttenuationPoint>,
}

/// Result of [`propose_filter`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterProposal {
    /// Attenuation that the circuit without the filter needs.
    pub needed: NeededAttenuation,
    /// Largest capacitance from one line to the reference in F, by the leakage current or as given.
    pub c_y_max: f64,
    /// Part of it in F that the capacitors of the circuit without the filter already take: the sum
    /// at the line with more of them. Shunts up to 1 Ω continue a line.
    pub c_y_drawn: f64,
    /// Parts with a capacitance to the reference that `c_y_drawn` does not count because they are not
    /// at a line, e.g. at a midpoint, behind a switch or from a semiconductor to the heat sink. They
    /// can add to the leakage current: the user has to check that.
    pub c_y_elsewhere: Vec<String>,
    /// Values of each stage of the drawn filter.
    pub values: FilterValues,
    /// Capacitance between the lines on the converter side in F, placed because nothing else gives
    /// the converter a source of low impedance there; `None`: not needed.
    pub c_converter: Option<f64>,
    /// Damping branch between the lines on the converter side; `None`: not needed or not wanted.
    pub damping: Option<DampingBranch>,
    /// Names of the new parts.
    pub parts: Vec<String>,
    /// The schematic with the filter.
    pub schematic: Schematic,
    /// The settings of its filter, for `study.analysis.emc.filter`.
    pub filter: FilterSettings,
    /// Insertion loss and output impedance of the filter.
    pub response: FilterAnalysis,
    /// The calculation without the filter.
    pub before: EmissionAnalysis,
    /// The calculation of `schematic` with the same settings.
    pub after: EmissionAnalysis,
    /// Number of designs that were calculated (count).
    pub rounds: usize,
}

impl FilterProposal {
    /// True if the calculated levels keep the distance `reserve` in dB from the limits. That is a
    /// statement about the calculation, not about a measurement.
    pub fn keeps(&self, reserve: f64) -> bool {
        self.after.smallest_margin().is_some_and(|m| m >= reserve)
    }

    /// Puts the schematic and the settings of the filter into the own circuit of `project`; the
    /// EMC settings `emc` of the calculation as well.
    ///
    /// Errors: [`CircuitRunError::Settings`] for a project without an own circuit.
    pub fn apply(&self, project: &mut Project, emc: &EmcSettings) -> Result<(), CircuitRunError> {
        let Study::Circuit {
            schematic,
            analysis,
            ..
        } = &mut project.study
        else {
            return Err(settings("the project has no own circuit"));
        };
        *schematic = self.schematic.clone();
        analysis.emc = Some(EmcSettings {
            filter: Some(self.filter.clone()),
            ..emc.clone()
        });
        Ok(())
    }
}

/// Needed attenuation of `r` for all its limits.
fn needed(r: &EmissionAnalysis, reserve: f64) -> Result<NeededAttenuation, CircuitRunError> {
    let mut out = NeededAttenuation::default();
    let readings = [Detector::QuasiPeak, Detector::Average].map(|d| r.reading(d));
    let lines = r.limits.iter().flat_map(|l| {
        let [quasi_peak, average] = &readings;
        [(&l.quasi_peak, quasi_peak), (&l.average, average)]
    });
    for (line, reading) in lines {
        let Some(line) = line else { continue };
        for (trace, all) in [
            (Trace::Common, &mut out.common_mode),
            (Trace::Differential, &mut out.differential_mode),
        ] {
            let new = required_attenuation(reading, trace, line, reserve)
                .map_err(CircuitRunError::Solver)?;
            merge(all, &new, f64::max);
        }
    }
    Ok(out)
}

/// Adds the points `new` to `all`; `join` for two values at one frequency.
fn merge(
    all: &mut Vec<AttenuationPoint>,
    new: &[AttenuationPoint],
    join: impl Fn(f64, f64) -> f64,
) {
    for p in new {
        match all.iter_mut().find(|q| (q.f - p.f).abs() < 1e-6 * p.f) {
            Some(q) => q.a = join(q.a, p.a),
            None => all.push(*p),
        }
    }
    all.sort_by(|a, b| a.f.total_cmp(&b.f));
}

/// Operating point of the lines, for the start values of the new parts: a loss calculation then
/// starts near its steady state instead of with an inrush current.
#[derive(Clone, Copy, Default)]
struct Lines {
    /// Voltage of both lines against the reference in V.
    v: [f64; 2],
    /// Current of line 1 to the converter in A.
    i: f64,
}

/// The lines of `schematic` for the calculated `supply`. A supply without a grounded line counts as
/// symmetrical to the reference.
fn lines(schematic: &Schematic, supply: Option<SupplyPower>) -> Result<Lines, CircuitRunError> {
    let Some(s) = supply.filter(|s| s.v != 0.0) else {
        return Ok(Lines::default());
    };
    let (lisn, _) = network(schematic)?;
    let n = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let node = &n.symbol_nodes[lisn];
    let v = if node[1] == node[4] {
        [s.v, 0.0]
    } else if node[0] == node[4] {
        [0.0, -s.v]
    } else {
        [0.5 * s.v, -0.5 * s.v]
    };
    Ok(Lines { v, i: s.p / s.v })
}

/// The parts of the filter from the network to the converter.
fn links(
    v: &FilterValues,
    c_converter: Option<f64>,
    damping: Option<DampingBranch>,
    x: &AssistantSettings,
    at: Lines,
) -> Result<Vec<Link>, CircuitRunError> {
    let across = at.v[0] - at.v[1];
    let given = |x: f64| (x > 0.0).then_some(x);
    let capacitor = |c: f64, v0: f64, esr: f64, esl: f64| NewPart {
        prefix: "C",
        data: SymbolData::Capacitor { c, v0 },
        parasitics: Parasitics {
            esr: given(esr),
            esl: given(esl),
            ..Parasitics::default()
        },
    };
    let winding = || Parasitics {
        c_par: given(x.c_par),
        ..Parasitics::default()
    };
    let mut out = Vec::new();
    for _ in 0..v.stages {
        if v.c_x > 0.0 {
            out.push(Link::Across(capacitor(v.c_x, across, x.esr_x, x.esl_x)));
        }
        if v.l_dm_line > 0.0 {
            let l = |i0: f64| NewPart {
                prefix: "L",
                data: SymbolData::Inductor { l: v.l_dm_line, i0 },
                parasitics: Parasitics {
                    r_par: given(x.c_par).map(|c| x.q_self * (v.l_dm_line / c).sqrt()),
                    ..winding()
                },
            };
            out.push(Link::InLines([l(at.i), l(-at.i)]));
        }
        if v.l_cm > 0.0 {
            let material = find_choke_material(&x.material)
                .ok_or_else(|| settings(format!("unknown choke material \"{}\"", x.material)))?;
            let c = CommonModeChoke::from_data_sheet(v.l_cm, v.l_dm_choke, x.r_choke)
                .map_err(CircuitRunError::Solver)?;
            out.push(Link::Choke(NewPart {
                prefix: "L",
                data: SymbolData::CmChoke(ChokeData {
                    l_m: c.l_m,
                    l_leak: c.l_leak,
                    r: c.r,
                    permeability: material.permeability,
                    core: None,
                }),
                parasitics: winding(),
            }));
        }
        if v.c_y > 0.0 {
            out.push(Link::ToReference(
                at.v.map(|v0| capacitor(v.c_y, v0, x.esr_y, x.esl_y)),
            ));
        }
    }
    if let Some(c) = c_converter {
        out.push(Link::Across(capacitor(c, across, x.esr_x, x.esl_x)));
    }
    if let Some(d) = damping {
        let r = NewPart {
            prefix: "R",
            data: SymbolData::Resistor { r: d.r_d },
            parasitics: Parasitics::default(),
        };
        out.push(Link::AcrossInSeries([
            r,
            capacitor(d.c_d, across, 0.0, x.esl_x),
        ]));
    }
    Ok(out)
}

/// Largest resistance in Ω that counts as part of a line (choice): shunts and contacts, not a load.
const LINE_R: f64 = 1.0;

/// Largest resistance in Ω in series with a capacitor to the reference that still counts as a
/// connection (choice): at 50 Hz, 100 nF have 32 kΩ.
const REFERENCE_R: f64 = 1e3;

/// All nodes that `pairs` connects to `from`, with `from`, but none of `stop`.
fn connected<N: PartialEq + Copy>(from: N, stop: &[N], pairs: &[(N, N)]) -> Vec<N> {
    let mut out = vec![from];
    let mut at = 0;
    while let Some(&node) = out.get(at) {
        for &(a, b) in pairs {
            for (a, b) in [(a, b), (b, a)] {
                if a == node && !stop.contains(&b) && !out.contains(&b) {
                    out.push(b);
                }
            }
        }
        at += 1;
    }
    out
}

/// Capacitance to the reference that is already drawn.
struct DrawnY {
    /// Sum in F at the line with more of it: capacitors between a net that belongs to the line and
    /// one that belongs to the reference. Inductors, chokes and resistors up to [`LINE_R`] continue
    /// a line, resistors up to [`REFERENCE_R`] the reference.
    per_line: f64,
    /// Parts with a capacitance to the reference elsewhere in the part of the circuit that no
    /// transformer separates from the lines, e.g. at a midpoint or behind a switch.
    elsewhere: Vec<String>,
}

fn drawn_c_y(schematic: &Schematic) -> Result<DrawnY, CircuitRunError> {
    let (lisn, _) = network(schematic)?;
    let n = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let nodes = &n.symbol_nodes;
    let symbols = || schematic.symbols.iter().enumerate();
    let (mut line, mut earth, mut any) = (Vec::new(), Vec::new(), Vec::new());
    for (k, s) in symbols() {
        let pins = &nodes[k];
        match s.data {
            SymbolData::Inductor { .. } => line.push((pins[0], pins[1])),
            SymbolData::CmChoke(_) => line.extend([(pins[0], pins[1]), (pins[2], pins[3])]),
            SymbolData::Resistor { r } => {
                if r <= LINE_R {
                    line.push((pins[0], pins[1]));
                }
                if r <= REFERENCE_R {
                    earth.push((pins[0], pins[1]));
                }
            }
            _ => {}
        }
        match s.data {
            // The supply side of the network is not part of the converter.
            SymbolData::Lisn(_) => {}
            SymbolData::Transformer { .. } | SymbolData::CmChoke(_) => {
                any.extend(pins.as_chunks().0.iter().map(|[a, b]| (*a, *b)));
            }
            _ if s.kind().is_element() => any.extend(pins.windows(2).map(|w| (w[0], w[1]))),
            _ => {}
        }
    }
    let reference = nodes[lisn][4];
    let outputs = [nodes[lisn][2], nodes[lisn][3]].into_iter();
    let outputs: Vec<_> = outputs.filter(|l| *l != reference).collect();
    let lines = (outputs.iter()).map(|l| connected(*l, &[reference], &line));
    let lines: Vec<_> = lines.collect();
    let earth = connected(reference, &lines.concat(), &earth);
    let converter = (outputs.iter()).map(|l| connected(*l, &earth, &any));
    let converter = converter.collect::<Vec<_>>().concat();

    let mut sums = vec![0.0f64; lines.len()];
    let mut elsewhere = Vec::new();
    for (k, s) in symbols() {
        let (c, end) = match s.data {
            SymbolData::Capacitor { c, .. } => {
                let (a, b) = (nodes[k][0], nodes[k][1]);
                match (earth.contains(&a), earth.contains(&b)) {
                    (true, false) => (c, b),
                    (false, true) => (c, a),
                    _ => continue,
                }
            }
            _ => match s.parasitics.c_case {
                Some(c) => (c, nodes[k][super::cooled_pin(s.kind())]),
                None => continue,
            },
        };
        let mut counted = false;
        for (sum, line) in sums.iter_mut().zip(&lines) {
            if line.contains(&end) {
                *sum += c;
                counted = true;
            }
        }
        // A capacitance to a node that is not in `converter` lies behind a transformer, or the node
        // belongs to the reference.
        if !counted && converter.contains(&end) {
            elsewhere.push(s.name.clone());
        }
    }
    Ok(DrawnY {
        per_line: sums.into_iter().fold(0.0, f64::max),
        elsewhere,
    })
}

/// Capacitance in F of the parts `names` of `s`.
fn capacitance(s: &Schematic, names: &[String]) -> f64 {
    s.symbols
        .iter()
        .filter(|y| names.contains(&y.name))
        .filter_map(|y| match y.data {
            SymbolData::Capacitor { c, .. } => Some(c),
            _ => None,
        })
        .sum()
}

/// Proposes a filter that brings the disturbance voltage of `schematic` below the limits of `emc`
/// with the reserve of `x`, and draws it between the artificial network and the converter.
///
/// 1. The calculation without a filter gives the needed attenuation of both modes.
/// 2. Start values ([`design_filter`]) and, if the output impedance of the filter comes within
///    6 dB of the input resistance of the converter, a damping branch ([`damping_branch`]) with the
///    smallest of a few capacitances that is enough.
/// 3. The circuit with the filter is calculated with the same settings. What is missing is added
///    to the needed attenuation, and steps 2 and 3 repeat, at most 4 times and only as long as the
///    margin grows by 3 dB. Then the same follows with two stages, if their number is open. The design
///    with the largest margin counts.
///
/// The result may still exceed a limit, e.g. where the parasitics of the parts decide; look at
/// [`FilterProposal::after`].
///
/// Errors: [`CircuitRunError::Settings`] without a limit, for invalid settings, or if the circuit
/// needs no filter; and those of [`analyse_emission`].
pub fn propose_filter(
    schematic: &Schematic,
    emc: &EmcSettings,
    context: &EmissionContext,
    x: &AssistantSettings,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<FilterProposal, CircuitRunError> {
    x.validate().map_err(settings)?;
    let solver = CircuitRunError::Solver;
    if emc.limits.is_empty() && emc.own_limits.is_empty() {
        return Err(settings("the filter assistant needs a limit"));
    }
    let c_y_max = match x.y_limit {
        YLimit::Leakage { i, v, f } => y_capacitance_limit(i, v, f).map_err(solver)?,
        YLimit::Capacitance(c) => c,
    };
    if !(c_y_max.is_finite() && c_y_max > 0.0) {
        return Err(settings(format!(
            "c_y_max = {c_y_max} F must be finite and > 0"
        )));
    }
    let DrawnY {
        per_line: c_y_drawn,
        elsewhere: c_y_elsewhere,
    } = drawn_c_y(schematic)?;
    let c_y_free = c_y_max - c_y_drawn;
    if c_y_free <= 0.0 {
        return Err(settings(format!(
            "the drawn capacitors to the reference ({:.3} nF per line) already take the largest \
             allowed capacitance of {:.3} nF",
            c_y_drawn * 1e9,
            c_y_max * 1e9
        )));
    }
    let targets = |t: NeededAttenuation, stages| FilterTargets {
        common_mode: t.common_mode,
        differential_mode: t.differential_mode,
        stages,
        c_y_max: c_y_free,
        c_x: x.c_x,
        leakage_ratio: x.leakage_ratio,
    };
    // A design for any target finds invalid values before the first long calculation.
    let any = vec![AttenuationPoint { f: 1e6, a: 20.0 }];
    let any = NeededAttenuation {
        common_mode: any.clone(),
        differential_mode: any,
    };
    let numbers = x.stages.map_or(vec![1, 2], |n| vec![n]);
    let trial = design_filter(&targets(any, numbers[0])).map_err(solver)?;
    links(&trial, None, None, x, Lines::default())?;
    let before = analyse_emission(schematic, emc, context, observer)?;
    let Some(margin) = before.smallest_margin() else {
        return Err(settings(
            "the limits cover no line of the calculated spectrum",
        ));
    };
    if margin >= x.reserve {
        return Err(settings(format!(
            "the calculated levels already keep {margin:.1} dB from the limits: no filter needed"
        )));
    }
    let at = lines(schematic, before.supply)?;
    let needed_before = needed(&before, x.reserve)?;
    let mut best: Option<FilterProposal> = None;
    let designs = numbers
        .iter()
        .flat_map(|&n| (0..ROUNDS).map(move |k| (n, k)));
    let mut target = needed_before.clone();
    // Margin of the design before, with the same number of stages.
    let mut last = f64::NEG_INFINITY;
    let mut given_up = 0;
    let mut round = 0;
    for (stages, k) in designs {
        if stages == given_up {
            continue;
        }
        round += 1;
        if k == 0 {
            target = needed_before.clone();
            last = f64::NEG_INFINITY;
        }
        let values = design_filter(&targets(target.clone(), stages)).map_err(solver)?;
        let draw = |c_converter, damping| -> Result<_, CircuitRunError> {
            let d = draw_filter(schematic, links(&values, c_converter, damping, x, at)?)?;
            let filter = FilterSettings::new(d.converter.clone());
            let response = analyse_filter(&d.schematic, &filter, before.supply)?;
            Ok((d, filter, response))
        };
        let mut c_converter = None;
        let mut drawn = draw(None, None)?;
        if drawn.2.link.is_empty() {
            c_converter = Some(x.c_x);
            drawn = draw(c_converter, None)?;
        }
        let mut damping = None;
        let unstable =
            |r: &FilterAnalysis| r.stability_margin.is_some_and(|m| m < STABILITY_RESERVE);
        if x.damping && unstable(&drawn.2) {
            let l = f64::from(stages) * (values.l_dm_choke + 2.0 * values.l_dm_line);
            let c = capacitance(&drawn.0.schematic, &drawn.2.link);
            if l > 0.0 && c > 0.0 {
                for n in DAMPING {
                    damping = Some(damping_branch(l, c, n).map_err(solver)?);
                    drawn = draw(c_converter, damping)?;
                    if !unstable(&drawn.2) {
                        break;
                    }
                }
            }
        }
        let (d, filter, response) = drawn;
        let after = analyse_emission(&d.schematic, emc, context, observer)?;
        let missing = needed(&after, x.reserve)?;
        let better = |b: &FilterProposal| after.smallest_margin() > b.after.smallest_margin();
        let margin = after.smallest_margin().unwrap_or(f64::NEG_INFINITY);
        if margin < last + PROGRESS {
            given_up = stages;
        }
        last = margin;
        if best.as_ref().is_none_or(better) {
            best = Some(FilterProposal {
                needed: needed_before.clone(),
                c_y_max,
                c_y_drawn,
                c_y_elsewhere: c_y_elsewhere.clone(),
                values,
                c_converter,
                damping,
                parts: d.parts,
                schematic: d.schematic,
                filter,
                response,
                before: before.clone(),
                after,
                rounds: round,
            });
        }
        if let Some(b) = &mut best {
            b.rounds = round;
        }
        if margin >= x.reserve {
            break;
        }
        merge(&mut target.common_mode, &missing.common_mode, |a, b| a + b);
        merge(
            &mut target.differential_mode,
            &missing.differential_mode,
            |a, b| a + b,
        );
    }
    best.ok_or_else(|| settings("no filter was calculated"))
}

/// [`propose_filter`] for the own circuit of `project` with its EMC settings, or `emc` if given.
/// The project does not change; see [`FilterProposal::apply`].
///
/// Errors: [`CircuitRunError::Settings`] for a project without an own circuit, and those of
/// [`propose_filter`].
pub fn propose_project_filter(
    project: &Project,
    emc: Option<&EmcSettings>,
    x: &AssistantSettings,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<FilterProposal, CircuitRunError> {
    let (schematic, emc) = super::own_circuit(project, emc)?;
    propose_filter(schematic, &emc, &context_of(project), x, observer)
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    /// Artificial network with the outputs `p` and `n`, and `parts` as (name, kind, parameters, nets
    /// of the pins); "0" is the reference.
    fn drawn(parts: &[(&str, &str, Value, &[&str])]) -> Schematic {
        let v = json!({ "waveform": { "Dc": { "value": 400.0 } } });
        let lisn = json!({ "l": 5e-6, "c_supply": 1e-6, "c_couple": 1e-7, "r_measure": 50.0,
                           "r_bleed": 1e6 });
        let mut all: Vec<(&str, &str, Value, &[&str])> = vec![
            ("V1", "voltage_source", v, &["s1", "s2"]),
            ("LISN1", "lisn", lisn, &["s1", "s2", "p", "n", "0"]),
        ];
        all.extend(parts.iter().cloned());
        let mut s = Schematic::default();
        for (k, (name, kind, params, nets)) in all.iter().enumerate() {
            let symbol = json!({ "name": name, "kind": kind, "params": params,
                                 "position": { "x": 20 * k, "y": 0 } });
            let symbol: crate::schematic::Symbol = serde_json::from_value(symbol).unwrap();
            for (p, net) in symbol.pins().iter().zip(*nets) {
                let position = json!({ "x": p.x, "y": p.y });
                let label = match *net {
                    "0" => json!({ "name": "", "kind": "ground", "position": position }),
                    net => json!({ "name": "", "kind": "net_label", "params": { "net": net },
                                   "position": position }),
                };
                s.symbols.push(serde_json::from_value(label).unwrap());
            }
            s.symbols.push(symbol);
        }
        s
    }

    fn c(c: f64) -> Value {
        json!({ "c": c, "v0": 0.0 })
    }

    fn r(r: f64) -> Value {
        json!({ "r": r })
    }

    fn check(parts: &[(&str, &str, Value, &[&str])], per_line: f64, elsewhere: &[&str]) {
        let y = drawn_c_y(&drawn(parts)).unwrap();
        assert!((y.per_line - per_line).abs() < 1e-15, "{}", y.per_line);
        assert_eq!(y.elsewhere, elsewhere);
    }

    /// Sums by hand.
    #[test]
    fn drawn_capacitors_to_the_reference() {
        // The line with more of it counts; a capacitor between the lines does not.
        check(
            &[
                ("C1", "capacitor", c(1e-6), &["p", "n"]),
                ("C2", "capacitor", c(2e-9), &["p", "0"]),
                ("C3", "capacitor", c(1e-9), &["0", "n"]),
                ("C4", "capacitor", c(3e-9), &["n", "0"]),
            ],
            4e-9,
            &[],
        );
        // Behind an inductor and a shunt, and with a resistor to the reference; the load does not
        // join the lines.
        let l = json!({ "l": 1e-5, "i0": 0.0 });
        check(
            &[
                ("L1", "inductor", l, &["p", "a"]),
                ("R1", "resistor", r(0.01), &["a", "b"]),
                ("R2", "resistor", r(10.0), &["b", "n"]),
                ("R3", "resistor", r(10.0), &["pe", "0"]),
                ("C2", "capacitor", c(2e-9), &["b", "pe"]),
                ("C3", "capacitor", c(3e-9), &["n", "0"]),
            ],
            3e-9,
            &[],
        );
    }

    /// A midpoint and a net behind a switch are named, the secondary side of a transformer is not.
    #[test]
    fn capacitance_to_the_reference_elsewhere_is_named() {
        let gate = json!({ "f_sw": 1e5, "duty": 0.5, "phase": 0.0, "t_dead": 0.0, "complementary": false });
        let s = json!({ "r_on": 0.01, "r_off": 1e7, "gate": gate });
        let w = |n: f64| json!({ "turns": n, "l_leak": 1e-6 });
        let t = json!({ "l_m": 1e-3, "windings": [w(2.0), w(1.0)] });
        let mut parts = vec![
            ("C1", "capacitor", c(1e-6), &["p", "m"][..]),
            ("C2", "capacitor", c(1e-6), &["m", "n"]),
            ("C3", "capacitor", c(4e-9), &["m", "0"]),
            ("S1", "switch", s, &["p", "x"]),
            ("C4", "capacitor", c(5e-9), &["x", "0"]),
        ];
        check(&parts, 0.0, &["C3", "C4"]);
        parts.push(("T1", "transformer", t, &["x", "n", "y", "0"]));
        parts.push(("C5", "capacitor", c(1e-6), &["y", "0"]));
        check(&parts, 0.0, &["C3", "C4"]);
    }
}
