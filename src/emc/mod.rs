//! EMC analysis of an own circuit: conducted emission (disturbance voltage) from 150 kHz to
//! 30 MHz at the artificial network (LISN) in the schematic.
//!
//! [`analyse_emission`] builds the circuit of a [`Schematic`] with one
//! [`SymbolData::Lisn`] and the [`Parasitics`](crate::schematic::Parasitics) of its parts, calls
//! [`jouleon_core::emc::conducted_emission`] and compares the result with the limits of
//! `jouleon-library`. [`read_measurement`] reads a measured curve from a CSV file, and
//! [`emission_netlist`] writes the circuit as a SPICE netlist.
//!
//! This module maps data; the calculation is in `jouleon-core`. The result carries [`EmissionNote`]s
//! about what it does not contain. It never says that a limit is met: that is for a measurement.

mod insert;
mod measurement;

use jouleon_core::circuit::detailed::GateDrive;
use jouleon_core::circuit::{Circuit, Control, Element, ElementKind, Progress, Waveform};
use jouleon_core::emc::{
    conducted_emission, Disturbance, EdgeModel, EmissionOptions, Margin, MeasuringPorts, RealEdges,
    StrayInductance,
};
use jouleon_library::{find_emission_limit, DetailedMosfet, EmissionLimit};
use serde::{Deserialize, Serialize};

pub use insert::insert_network;
pub use measurement::{limit_from_csv, read_measurement, MeasuredCurve, Measurement};

use crate::circuit::CircuitRunError;
use crate::detail::{window_devices, DeviceChoice};
use crate::schematic::{lisn_line, write_spice, Schematic, Symbol, SymbolData, SymbolKind};

/// Number of spectral lines with the smallest margins in a [`LimitResult`].
pub const WORST_LINES: usize = 10;

/// Fundamental frequency in Hz below which [`EmissionNote::NeighbourLines`] is given.
const F_NEIGHBOUR: f64 = 20e3;

/// Change between two periods in dB above which [`EmissionNote::NotSettled`] is given.
const SETTLED: f64 = 0.5;

/// Relative tolerance of the integration with real edges.
const REAL_REL_TOL: f64 = 1e-4;

fn default_t_j() -> f64 {
    25.0
}

fn default_settle() -> usize {
    2
}

/// Real switching edges of the EMC analysis. The values mean the same as in
/// [`crate::detail::DetailSettings`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmissionEdges {
    /// Extra delay of every turn-on in s (≥ 0), for a bridge drawn without dead time.
    #[serde(default)]
    pub t_dead: f64,
    /// Junction temperature of all devices in °C.
    #[serde(default = "default_t_j")]
    pub t_j: f64,
    /// Stray inductance in the drain lead of every MOSFET in H (≥ 0).
    #[serde(default)]
    pub l_stray: f64,
    /// Gate drive of every MOSFET.
    pub drive: GateDrive,
    /// Datasheet values of every MOSFET that `devices` does not name.
    pub device: DetailedMosfet,
    /// MOSFETs with values of their own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceChoice>,
}

/// Settings of the EMC analysis (`study.analysis.emc`, since project format version 16).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmcSettings {
    /// Ids of built-in limits to compare with (`jouleon_library::builtin_emission_limits`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<String>,
    /// Limits that the user entered, e.g. of a vehicle standard.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub own_limits: Vec<EmissionLimit>,
    /// Real switching edges; `None`: ideal switches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edges: Option<EmissionEdges>,
    /// Periods calculated before the evaluated one (count, 1 to [`Self::MAX_SETTLE_PERIODS`]).
    #[serde(default = "default_settle")]
    pub settle_periods: usize,
}

impl Default for EmcSettings {
    /// Ideal switches, no limit, 2 settling periods.
    fn default() -> Self {
        Self {
            limits: Vec::new(),
            own_limits: Vec::new(),
            edges: None,
            settle_periods: default_settle(),
        }
    }
}

impl EmcSettings {
    /// Largest number of settling periods (count).
    pub const MAX_SETTLE_PERIODS: usize = 50;

    /// Checks the settings: number of settling periods, own limits
    /// ([`EmissionLimit::validate`]), finite numbers of the edges. An unknown built-in id is an
    /// error of the analysis only, so that a project from a newer version still opens.
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=Self::MAX_SETTLE_PERIODS).contains(&self.settle_periods) {
            return Err(format!(
                "emc.settle_periods = {} must be 1 to {}",
                self.settle_periods,
                Self::MAX_SETTLE_PERIODS
            ));
        }
        for l in &self.own_limits {
            l.validate().map_err(|e| format!("emc.own_limits: {e}"))?;
        }
        if let Some(e) = &self.edges {
            for (name, x) in [("t_dead", e.t_dead), ("l_stray", e.l_stray)] {
                if !(x.is_finite() && x >= 0.0) {
                    return Err(format!("emc.edges.{name} = {x} must be finite and >= 0"));
                }
            }
            if !e.t_j.is_finite() {
                return Err(format!("emc.edges.t_j = {} °C must be finite", e.t_j));
            }
        }
        Ok(())
    }

    /// The limits to compare with: the built-in ones, then the own ones.
    fn all_limits(&self) -> Result<Vec<EmissionLimit>, String> {
        let mut out = Vec::with_capacity(self.limits.len() + self.own_limits.len());
        for id in &self.limits {
            out.push(find_emission_limit(id).ok_or_else(|| format!("unknown limit \"{id}\""))?);
        }
        out.extend(self.own_limits.iter().cloned());
        Ok(out)
    }
}

/// Detector of a limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Detector {
    /// Quasi-peak.
    QuasiPeak,
    /// Average.
    Average,
}

/// Comparison with one limit line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LimitResult {
    /// Id of the [`EmissionLimit`].
    pub limit: String,
    /// Its name.
    pub name: String,
    /// Detector of the line.
    pub detector: Detector,
    /// The spectral lines with the smallest margins, at most [`WORST_LINES`], ascending. Empty if
    /// the limit covers no line of the spectrum.
    pub worst: Vec<Margin>,
}

/// What to know about a result: what is missing in it and where it is weak.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EmissionNote {
    /// Ideal switches: no edge duration, no ringing, no ESL. From some MHz on the levels can be far
    /// too high or far too low.
    IdealEdges,
    /// No switch, diode, MOSFET or IGBT has a capacitance to the heat sink. It is usually the
    /// main path of the common mode.
    NoCaseCapacitance,
    /// Inductors without a winding capacitance: a filter looks better than it is.
    NoWindingCapacitance {
        /// Names of the parts.
        parts: Vec<String>,
    },
    /// Capacitors without a series inductance: a filter looks better than it is.
    NoSeriesInductance {
        /// Names of the parts.
        parts: Vec<String>,
    },
    /// The series inductances of these capacitors do not act with ideal switches.
    SeriesInductanceIgnored {
        /// Names of the parts.
        parts: Vec<String>,
    },
    /// Real edges without a stray inductance of the commutation loop: too little ringing.
    NoLoopInductance,
    /// Drawn diodes have neither a capacitance nor a reverse recovery with real edges.
    IdealDiodes {
        /// Names of the parts.
        parts: Vec<String>,
    },
    /// Neighbouring spectral lines are close to the bandwidth of a receiver (9 kHz): its reading
    /// may be about 1 dB higher for lines of equal level, more next to a stronger line.
    NeighbourLines {
        /// Fundamental frequency in Hz.
        f_0: f64,
    },
    /// This limit is measured with another artificial network than the one in the schematic.
    OtherNetwork {
        /// Name of the limit.
        limit: String,
        /// Inductance of its network in H.
        l: f64,
    },
    /// The spectrum still changes from period to period.
    NotSettled {
        /// Largest change in dB.
        change: f64,
    },
    /// The controller of the project is not used: the gates follow the drawn duty cycles.
    ControllerIgnored,
}

impl std::fmt::Display for EmissionNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IdealEdges => write!(
                f,
                "ideal switches: no edge duration, no ringing, and series inductances (ESL) do not \
                 act; from some MHz on the levels can be far too high or far too low, and the \
                 differential mode is usually too low: use real edges there"
            ),
            Self::NoCaseCapacitance => write!(
                f,
                "no part has a capacitance to the heat sink, usually the main path of the common \
                 mode: the common mode is too low"
            ),
            Self::NoWindingCapacitance { parts } => write!(
                f,
                "without winding capacitance: {}; the real level at high frequencies is higher",
                parts.join(", ")
            ),
            Self::NoSeriesInductance { parts } => write!(
                f,
                "without series inductance (ESL): {}; the real level at high frequencies is higher",
                parts.join(", ")
            ),
            Self::SeriesInductanceIgnored { parts } => write!(
                f,
                "the series inductance (ESL) of {} acts with real edges only: the differential mode \
                 is too low at high frequencies",
                parts.join(", ")
            ),
            Self::NoLoopInductance => write!(
                f,
                "no stray inductance of the commutation loop is given: overshoot and ringing come \
                 from the packages alone"
            ),
            Self::IdealDiodes { parts } => write!(
                f,
                "{}: a drawn diode has no capacitance and no reverse recovery",
                parts.join(", ")
            ),
            Self::NeighbourLines { f_0 } => write!(
                f,
                "the spectral lines are only {f_0:.0} Hz apart, close to the receiver bandwidth of \
                 9 kHz: a receiver may read about 1 dB more, next to a stronger line even more"
            ),
            Self::OtherNetwork { limit, l } => write!(
                f,
                "{limit} is for an artificial network of {:.0} µH; the schematic has another one",
                l * 1e6
            ),
            Self::NotSettled { change } => write!(
                f,
                "the spectrum still changes by {change:.1} dB from period to period: calculate \
                 more settling periods"
            ),
            Self::ControllerIgnored => write!(
                f,
                "the controller is not used: the gates follow the drawn duty cycles"
            ),
        }
    }
}

/// Result of [`analyse_emission`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmissionAnalysis {
    /// Spectra of the disturbance voltage: line 1, line 2, common mode, differential mode.
    pub disturbance: Disturbance,
    /// Limits that were compared, with both detectors in one record.
    pub limits: Vec<EmissionLimit>,
    /// Smallest margins, one entry per limit line.
    pub margins: Vec<LimitResult>,
    /// What to know about the result.
    pub notes: Vec<EmissionNote>,
    /// Largest change of a level from the period before in dB
    /// ([`jouleon_core::emc::EmissionRun::repeat_change`]).
    pub repeat_change: f64,
    /// Accepted time steps of the evaluated run (count).
    pub steps: usize,
}

/// Circuit of the EMC analysis ([`emission_circuit`]).
#[derive(Debug, Clone, PartialEq)]
pub struct EmissionCircuit {
    /// The circuit of the schematic with the parasitics. A series inductance (ESL) is a 0 V
    /// source `{name}.esl`.
    pub circuit: Circuit,
    /// Measuring ports of the artificial network.
    pub ports: MeasuringPorts,
    /// The series inductances, which act with real edges only.
    pub stray: Vec<StrayInductance>,
}

fn settings(m: impl Into<String>) -> CircuitRunError {
    CircuitRunError::Settings(m.into())
}

/// The artificial network of `schematic`; an error for none or several.
fn network(schematic: &Schematic) -> Result<(usize, &Symbol), CircuitRunError> {
    let mut all = schematic
        .symbols
        .iter()
        .enumerate()
        .filter(|(_, s)| matches!(s.data, SymbolData::Lisn(_)));
    match (all.next(), all.next()) {
        (Some(one), None) => Ok(one),
        (None, _) => Err(settings(
            "the schematic has no artificial network (LISN): place one between the supply and \
             the converter",
        )),
        (Some((_, a)), Some((_, b))) => Err(settings(format!(
            "the schematic has several artificial networks ({}, {}): the EMC analysis needs one",
            a.label(),
            b.label()
        ))),
    }
}

/// The circuit of `schematic` with its [`Parasitics`](crate::schematic::Parasitics):
///
/// - a capacitor `C1` with ESR or ESL becomes `C1`, `C1.esr`, `C1.esl` in series, with the inner
///   nodes `C1.r`, `C1.l`;
/// - the winding capacitance of an inductor `L1` is the capacitor `L1.c_par` across it;
/// - the capacitance of a switch, diode, MOSFET or IGBT `Q1` to the heat sink is the capacitor
///   `Q1.c_case` from its cooled terminal to the reference of the artificial network. With real
///   edges it sits outside the stray and package inductance of the drain lead, not at the chip.
///
/// Errors: [`CircuitRunError::Schematic`] for an invalid schematic,
/// [`CircuitRunError::Settings`] for none or several artificial networks or a name that is taken.
pub fn emission_circuit(schematic: &Schematic) -> Result<EmissionCircuit, CircuitRunError> {
    let (lisn, an) = network(schematic)?;
    let n = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let mut c = n.circuit;
    let port = |k: usize| {
        let name = format!("{}.m", lisn_line(&an.name, k));
        c.node(&name)
            .ok_or_else(|| settings(format!("{name}: the measuring node is missing")))
    };
    // The validation of the schematic makes sure that every pin of a part has a node.
    let pin = |symbol: usize, pin: usize| {
        n.symbol_nodes[symbol]
            .get(pin)
            .copied()
            .flatten()
            .ok_or_else(|| {
                settings(format!(
                    "{}: pin {} is not connected",
                    schematic.symbols[symbol].label(),
                    pin + 1
                ))
            })
    };
    let ports = MeasuringPorts {
        line_1: port(0)?,
        line_2: port(1)?,
        reference: pin(lisn, 4)?,
    };
    let mut stray = Vec::new();
    for (k, s) in schematic.symbols.iter().enumerate() {
        let p = &s.parasitics;
        let name = |suffix: &str| format!("{}.{suffix}", s.name);
        let add = |c: &mut Circuit, suffix: &str, a, b, kind| {
            if c.elements.iter().any(|e| e.name == name(suffix)) {
                return Err(settings(format!("the name {} is taken", name(suffix))));
            }
            c.elements.push(Element {
                name: name(suffix),
                a,
                b,
                kind,
            });
            Ok(())
        };
        if p.esr.is_some() || p.esl.is_some() {
            let j = c.elements.iter().position(|e| e.name == s.name);
            let j = j.ok_or_else(|| settings(format!("{} is not in the circuit", s.name)))?;
            let end = c.elements[j].b;
            // The parts in series after the capacitor.
            let mut parts = Vec::new();
            if let Some(r) = p.esr {
                parts.push(("esr", "r", ElementKind::Resistor { r }));
            }
            if let Some(l) = p.esl {
                parts.push((
                    "esl",
                    "l",
                    ElementKind::VoltageSource(Waveform::Dc { value: 0.0 }),
                ));
                stray.push(StrayInductance {
                    element: name("esl"),
                    l,
                });
            }
            let mut nodes = Vec::new();
            for (_, node, _) in &parts {
                if c.node(&name(node)).is_some() {
                    return Err(settings(format!("the net name {} is taken", name(node))));
                }
                nodes.push(c.add_node(&name(node)));
            }
            c.elements[j].b = nodes[0];
            nodes.push(end);
            for (i, (suffix, _, kind)) in parts.into_iter().enumerate() {
                add(&mut c, suffix, nodes[i], nodes[i + 1], kind)?;
            }
        }
        if let Some(farad) = p.c_par {
            let kind = ElementKind::Capacitor { c: farad, v0: 0.0 };
            add(&mut c, "c_par", pin(k, 0)?, pin(k, 1)?, kind)?;
        }
        if let Some(farad) = p.c_case {
            let cooled = pin(k, usize::from(s.kind() == SymbolKind::Diode))?;
            if cooled != ports.reference {
                let kind = ElementKind::Capacitor { c: farad, v0: 0.0 };
                add(&mut c, "c_case", cooled, ports.reference, kind)?;
            }
        }
    }
    Ok(EmissionCircuit {
        circuit: c,
        ports,
        stray,
    })
}

/// SPICE netlist of the circuit of the EMC analysis with the series inductances as inductors.
/// The disturbance voltage of line k is the voltage of the node `<lisn>.<k>.m` against the
/// reference. A drawn dead time becomes a later and shorter pulse of the gate; the extra delay
/// [`EmissionEdges::t_dead`] and the real devices are not part of it.
///
/// The switches in it are ideal. Replace them by device models before a comparison above some MHz:
/// an ideal switch that interrupts the current of a series inductance gives voltage peaks that
/// depend on the time step.
///
/// Errors: those of [`emission_circuit`] and [`write_spice`].
pub fn emission_netlist(schematic: &Schematic) -> Result<String, CircuitRunError> {
    let e = emission_circuit(schematic)?;
    let mut c = e.circuit;
    for s in &e.stray {
        if let Some(x) = c.elements.iter_mut().find(|x| x.name == s.element) {
            x.kind = ElementKind::Inductor { l: s.l, i0: 0.0 };
        }
    }
    for x in &mut c.elements {
        if let ElementKind::Switch { gate: g, .. } | ElementKind::Igbt { gate: g, .. } = &mut x.kind
        {
            let dead = g.t_dead * g.f_sw;
            g.t_dead = 0.0;
            if g.complementary {
                // Off during the pulse of the other switch and the dead time after it. Written as
                // the pulse of its own on-time, which does not wrap when the off-time does.
                g.duty += dead;
                if g.phase + g.duty > 1.0 {
                    g.phase += g.duty - 1.0;
                    g.duty = 1.0 - g.duty;
                    g.complementary = false;
                }
            } else {
                g.phase += dead;
                g.duty -= dead;
            }
        }
    }
    write_spice(&c, &schematic.title, None).map_err(CircuitRunError::Schematic)
}

/// Frequency in Hz with which all gates and sources of `c` repeat: their greatest common divisor.
fn fundamental(c: &Circuit) -> Result<f64, CircuitRunError> {
    let mut all: Vec<f64> = Vec::new();
    for e in &c.elements {
        if let Some(g) = e.gate() {
            if g.sine.is_some() {
                return Err(CircuitRunError::Solver(jouleon_core::Error::Unsupported(
                    format!(
                        "{}: the EMC analysis of a gate with sine PWM; its spectrum needs a model \
                         of the measuring receiver",
                        e.name
                    ),
                )));
            }
            all.push(g.f_sw);
        }
        if let ElementKind::VoltageSource(w) | ElementKind::CurrentSource(w) = &e.kind {
            match w {
                Waveform::Dc { .. } => {}
                Waveform::Sine { f, .. } => all.push(*f),
                Waveform::Pulse { period, .. } if period.is_finite() => all.push(1.0 / period),
                _ => {
                    return Err(settings(format!(
                        "{}: the EMC analysis needs sources that repeat (DC, sine or pulse)",
                        e.name
                    )))
                }
            }
        }
    }
    all.retain(|f| *f > 0.0);
    let Some(&first) = all.first() else {
        return Err(settings(
            "nothing in the circuit switches: the EMC analysis needs a gate signal or a periodic \
             source",
        ));
    };
    Ok(all[1..].iter().fold(first, |a, &b| {
        // Euclid's algorithm; a rest below 1e-6 of the larger frequency is rounding.
        let (mut a, mut b, end) = (a.max(b), a.min(b), 1e-6 * a.max(b));
        while b > end {
            let rest = a % b;
            // Also a rest just below b is a rest of zero.
            (a, b) = (b, rest.min(b - rest));
        }
        a
    }))
}

/// Names of the symbols of `kinds` in `schematic` without a value of `given`.
fn without(
    schematic: &Schematic,
    kinds: &[SymbolKind],
    given: impl Fn(&Symbol) -> bool,
) -> Vec<String> {
    schematic
        .symbols
        .iter()
        .filter(|s| kinds.contains(&s.kind()) && !given(s))
        .map(|s| s.name.clone())
        .collect()
}

/// Notes that follow from the schematic and the settings, before the calculation.
fn notes(schematic: &Schematic, edges: Option<&EmissionEdges>, f_0: f64) -> Vec<EmissionNote> {
    let mut out = Vec::new();
    if edges.is_none() {
        out.push(EmissionNote::IdealEdges);
    }
    let cooled = [
        SymbolKind::Switch,
        SymbolKind::Diode,
        SymbolKind::Mosfet,
        SymbolKind::Igbt,
    ];
    let has_case = |s: &Symbol| s.parasitics.c_case.is_some();
    if !schematic.symbols.iter().any(has_case) {
        out.push(EmissionNote::NoCaseCapacitance);
    }
    let parts = without(schematic, &[SymbolKind::Inductor], |s| {
        s.parasitics.c_par.is_some()
    });
    if !parts.is_empty() {
        out.push(EmissionNote::NoWindingCapacitance { parts });
    }
    let has_esl = |s: &Symbol| s.parasitics.esl.is_some();
    let parts = without(schematic, &[SymbolKind::Capacitor], has_esl);
    if !parts.is_empty() {
        out.push(EmissionNote::NoSeriesInductance { parts });
    }
    match edges {
        None => {
            let parts = without(schematic, &[SymbolKind::Capacitor], |s| !has_esl(s));
            if !parts.is_empty() {
                out.push(EmissionNote::SeriesInductanceIgnored { parts });
            }
        }
        Some(e) => {
            if e.l_stray == 0.0 && !schematic.symbols.iter().any(has_esl) {
                out.push(EmissionNote::NoLoopInductance);
            }
            let parts = without(schematic, &cooled, |s| match &s.data {
                SymbolData::Diode { .. } => false,
                SymbolData::Mosfet {
                    synchronous_rectifier,
                    ..
                } => !synchronous_rectifier,
                _ => true,
            });
            if !parts.is_empty() {
                out.push(EmissionNote::IdealDiodes { parts });
            }
        }
    }
    if f_0 < F_NEIGHBOUR {
        out.push(EmissionNote::NeighbourLines { f_0 });
    }
    out
}

/// Disturbance voltage of `schematic` at its artificial network with the `settings`, compared
/// with their limits. `observer` gets the progress and may stop the calculation.
///
/// The circuit is the drawn one with the parasitics ([`emission_circuit`]); library parts of a
/// project keep the drawn on-state values. The period follows from the gates and sources.
///
/// Errors: those of [`emission_circuit`]; [`CircuitRunError::Settings`] for invalid settings, an
/// unknown limit, or a circuit without a period; [`CircuitRunError::Solver`] with the errors of
/// [`jouleon_core::emc::conducted_emission`], e.g. a spectrum that needs a receiver model.
pub fn analyse_emission(
    schematic: &Schematic,
    emc: &EmcSettings,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<EmissionAnalysis, CircuitRunError> {
    emc.validate().map_err(settings)?;
    let limits = emc.all_limits().map_err(settings)?;
    let e = emission_circuit(schematic)?;
    let f_0 = fundamental(&e.circuit)?;
    let mut notes = notes(schematic, emc.edges.as_ref(), f_0);
    if let SymbolData::Lisn(an) = network(schematic)?.1.data {
        notes.extend(limits.iter().filter_map(|x| {
            let l = x.network_l.filter(|l| (l / an.l - 1.0).abs() > 0.01)?;
            Some(EmissionNote::OtherNetwork {
                limit: x.name.clone(),
                l,
            })
        }));
    }
    let mut opts = EmissionOptions::new(1.0 / f_0);
    opts.settle_periods = emc.settle_periods;
    if let Some(x) = &emc.edges {
        let devices = window_devices(
            &e.circuit, x.t_j, x.l_stray, &x.drive, &x.device, &x.devices,
        )
        .map_err(CircuitRunError::Solver)?;
        opts.edges = EdgeModel::Real(Box::new(RealEdges {
            devices,
            t_dead: x.t_dead,
            stray: e.stray,
            rel_tol: REAL_REL_TOL,
        }));
    }
    let run = conducted_emission(&e.circuit, e.ports, &opts, observer)
        .map_err(CircuitRunError::Solver)?;
    if run.repeat_change > SETTLED {
        notes.push(EmissionNote::NotSettled {
            change: run.repeat_change,
        });
    }
    let mut margins = Vec::new();
    for l in &limits {
        for (detector, line) in [
            (Detector::QuasiPeak, &l.quasi_peak),
            (Detector::Average, &l.average),
        ] {
            let Some(line) = line else { continue };
            let mut worst = run
                .disturbance
                .margins(line)
                .map_err(CircuitRunError::Solver)?;
            worst.truncate(WORST_LINES);
            margins.push(LimitResult {
                limit: l.id.clone(),
                name: l.name.clone(),
                detector,
                worst,
            });
        }
    }
    Ok(EmissionAnalysis {
        disturbance: run.disturbance,
        limits,
        margins,
        notes,
        repeat_change: run.repeat_change,
        steps: run.steps,
    })
}

/// [`analyse_emission`] of the own circuit of `project` with its settings
/// (`study.analysis.emc`), or `emc` if given.
///
/// Errors: [`CircuitRunError::Settings`] for a project without an own circuit, and those of
/// [`analyse_emission`].
pub fn analyse_project_emission(
    project: &crate::Project,
    emc: Option<&EmcSettings>,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<EmissionAnalysis, CircuitRunError> {
    let crate::Study::Circuit {
        schematic,
        analysis,
        ..
    } = &project.study
    else {
        return Err(settings(
            "the EMC analysis needs an own circuit; open the template as a schematic and place an \
             artificial network",
        ));
    };
    let default = EmcSettings::default();
    let emc = emc.or(analysis.emc.as_ref()).unwrap_or(&default);
    let mut r = analyse_emission(schematic, emc, observer)?;
    if analysis.controller.as_ref().is_some_and(|c| c.enabled) {
        r.notes.push(EmissionNote::ControllerIgnored);
    }
    Ok(r)
}

/// True if `schematic` has an artificial network.
pub fn has_network(schematic: &Schematic) -> bool {
    schematic
        .symbols
        .iter()
        .any(|s| matches!(s.data, SymbolData::Lisn(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jouleon_core::circuit::{NodeId, Pwm};

    fn gates(f: &[f64]) -> Circuit {
        let mut c = Circuit::new();
        let a = c.add_node("a");
        for (k, f) in f.iter().enumerate() {
            c.switch(
                &format!("S{k}"),
                a,
                NodeId::GROUND,
                0.1,
                1e6,
                Pwm::new(*f, 0.5),
            );
        }
        c
    }

    #[test]
    fn the_period_is_that_of_all_gates_together() {
        for (f, want) in [
            (&[100e3][..], 100e3),
            (&[100e3, 100e3], 100e3),
            (&[100e3, 200e3, 50e3], 50e3),
            (&[100e3, 150e3], 50e3),
            (&[1.0 / 3e-6, 1.0 / 9e-6], 1.0 / 9e-6),
        ] {
            let got = fundamental(&gates(f)).unwrap();
            assert!((got / want - 1.0).abs() < 1e-9, "{f:?}: {got}");
        }
        assert!(fundamental(&gates(&[])).is_err());
        let mut c = gates(&[100e3]);
        let a = c.node("a").unwrap();
        c.voltage_source("V", a, NodeId::GROUND, Waveform::Dc { value: 1.0 });
        assert!((fundamental(&c).unwrap() - 100e3).abs() < 1e-6);
        c.current_source(
            "I",
            a,
            NodeId::GROUND,
            Waveform::Step {
                v0: 0.0,
                v1: 1.0,
                t0: 0.0,
            },
        );
        assert!(fundamental(&c).is_err());
    }
}
