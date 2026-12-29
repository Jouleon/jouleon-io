//! EMC analysis of an own circuit: conducted emission (disturbance voltage) from 150 kHz to
//! 30 MHz at the artificial network (LISN) in the schematic.
//!
//! [`analyse_emission`] builds the circuit of a [`Schematic`] with one
//! [`SymbolData::Lisn`] and the [`Parasitics`](crate::schematic::Parasitics) of its parts, calls
//! [`jouleon_core::emc::conducted_emission`] and compares the result with the limits of
//! `jouleon-library`. [`read_measurement`] reads a measured curve from a CSV file, and
//! [`emission_netlist`] writes the circuit as a SPICE netlist.
//!
//! [`analyse_radiated`] estimates the field strength of cables and loops from 30 MHz on, without a schematic.
//!
//! This module maps data; the calculation is in `jouleon-core`. The result carries [`EmissionNote`]s
//! about what it does not contain. It never says that a limit is met: that is for a measurement.

mod assistant;
mod chain;
mod filter;
mod insert;
mod measurement;
mod radiated;
mod tradeoff;

use jouleon_core::circuit::detailed::{GateDrive, WindowDevice, WindowIgbt};
use jouleon_core::circuit::{
    Circuit, Control, Element, ElementKind, PeriodicMode, PeriodicOptions, Progress, Waveform,
};
use jouleon_core::emc::{
    conducted_emission_with, DetectorKind, Disturbance, EdgeModel, EmissionDetail, EmissionExtras,
    EmissionOptions, Margin, MeasuringPorts, RealEdges, ReceiverSpectrum, StrayInductance, F_0_MIN,
};
use jouleon_core::losses::periodic_current_spectrum;
use jouleon_library::{find_emission_limit, DetailedIgbt, DetailedMosfet, EmissionLimit};
use serde::{Deserialize, Serialize};

pub use assistant::{
    propose_filter, propose_project_filter, AssistantSettings, FilterProposal, NeededAttenuation,
    YLimit,
};
pub use filter::{analyse_filter, FilterAnalysis, FilterSettings, STABILITY_RESERVE};
pub use insert::insert_network;
pub use measurement::{
    limit_from_csv, radiated_limit_from_csv, read_current, read_measurement, MeasuredCurve,
    Measurement,
};
pub use radiated::{
    analyse_project_radiated, analyse_radiated, analyse_radiated_circuit, current_from_curve,
    AllowedResult, CalculatedCurrent, CircuitCurrent, CurrentCurve, CurrentDetector,
    RadiatedAnalysis, RadiatedLimitResult, RadiatedNote, RadiatedSettings, RadiatedSource,
    SetupResult, SourceResult, SourceShape, MAX_CURRENT_POINTS, MAX_SETUPS, MAX_SOURCES,
};
pub use tradeoff::{
    apply_trade_off, apply_trade_off_to_circuit, trade_off, trade_off_project, TradeOffPoint,
    TradeOffResult, TradeOffSettings, MAX_TRADE_OFF_POINTS,
};

use crate::circuit::CircuitRunError;
use crate::detail::{window_devices, DeviceChoice};
use crate::passive_loss::{
    needed_currents, passive_losses, PassiveData, PassiveLoss, PassivePart, PeriodCurrents,
};
use crate::schematic::{lisn_line, write_spice, Schematic, Symbol, SymbolData, SymbolKind};

/// Number of spectral lines with the smallest margins in a [`LimitResult`].
pub const WORST_LINES: usize = 10;

/// Relative deviation of the network of a choke from its permeability curve above which
/// [`EmissionNote::PermeabilityFit`] is given (choice: 1 dB).
const FIT_ERROR: f64 = 0.1;

/// Change between two periods in dB above which [`EmissionNote::NotSettled`] is given.
const SETTLED: f64 = 0.5;

/// Relative tolerance of the integration with real edges.
const REAL_REL_TOL: f64 = 1e-4;

/// The same for a period of many switching cycles, e.g. sine PWM. Against 1e-4 the levels of a half
/// bridge of 20 kHz over 1 ms change by 0.005 dB (median) and 0.3 dB (worst, at a dip) and the run takes
/// 0.4 times as long; a period of 20 ms still takes minutes.
const REAL_REL_TOL_LONG: f64 = 1e-3;

/// Change of the junction temperatures in K at which their search ends.
const T_J_TOL: f64 = 0.5;

/// Most calculations of one analysis for the junction temperatures (count).
const T_J_ROUNDS: usize = 6;

/// Junction temperature in °C at which the search stops: no model holds there.
const T_J_LIMIT: f64 = 300.0;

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
    /// Gate drive of every MOSFET and IGBT.
    pub drive: GateDrive,
    /// Datasheet values of every MOSFET that `devices` does not name; needed if there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DetailedMosfet>,
    /// MOSFETs with values of their own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceChoice>,
    /// Datasheet values of every IGBT that `igbts` does not name; needed if there is one (since
    /// format version 17). A drawn antiparallel diode is replaced by that of the record;
    /// without a drawn one the device has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub igbt: Option<DetailedIgbt>,
    /// IGBTs with values of their own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub igbts: Vec<IgbtChoice>,
    /// Thermal resistance from the junction of each device to the ambient in K/W (finite, ≥ 0),
    /// since format version 17. With it the junction temperature of every device follows from its
    /// loss, and `t_j` is only where the search starts. `None`: `t_j` holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r_th: Option<f64>,
}

/// Real device of one IGBT.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IgbtChoice {
    /// Name of the IGBT in the circuit.
    pub element: String,
    /// Its datasheet values.
    pub device: DetailedIgbt,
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
    /// With the default the device losses of the examples are within about 1 % of the settled ones.
    #[serde(default = "default_settle")]
    pub settle_periods: usize,
    /// The filter to evaluate, since format version 17; `None`: no filter was marked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<FilterSettings>,
    /// Estimate of the radiated emission, since format version 18; `None`: not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radiated: Option<RadiatedSettings>,
}

impl Default for EmcSettings {
    /// Ideal switches, no limit, 2 settling periods.
    fn default() -> Self {
        Self {
            limits: Vec::new(),
            own_limits: Vec::new(),
            edges: None,
            settle_periods: default_settle(),
            filter: None,
            radiated: None,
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
            let r_th = e.r_th.unwrap_or(0.0);
            for (name, x) in [("t_dead", e.t_dead), ("l_stray", e.l_stray), ("r_th", r_th)] {
                if !(x.is_finite() && x >= 0.0) {
                    return Err(format!("emc.edges.{name} = {x} must be finite and >= 0"));
                }
            }
            if !e.t_j.is_finite() {
                return Err(format!("emc.edges.t_j = {} °C must be finite", e.t_j));
            }
        }
        if let Some(f) = &self.filter {
            f.validate()?;
        }
        if let Some(r) = &self.radiated {
            r.validate().map_err(|e| format!("emc.radiated: {e}"))?;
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

impl From<Detector> for DetectorKind {
    fn from(d: Detector) -> Self {
        match d {
            Detector::QuasiPeak => Self::QuasiPeak,
            Detector::Average => Self::Average,
        }
    }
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
    /// The spectral lines, or tuned frequencies of the receiver, with the smallest margins, at most [`WORST_LINES`], ascending. Empty if
    /// the limit covers no line of the spectrum.
    pub worst: Vec<Margin>,
}

/// What to know about a result: what is missing in it and where it is weak.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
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
    /// Transformers without a capacitance between the windings. It is usually the main path of the
    /// common mode of an isolated converter.
    NoInterwindingCapacitance {
        /// Names of the parts.
        parts: Vec<String>,
    },
    /// Common-mode chokes with a permeability that does not fall with the frequency: a filter looks
    /// better than it is.
    ConstantPermeability {
        /// Names of the parts.
        parts: Vec<String>,
    },
    /// The permeability curves of these chokes end below the highest calculated frequency (30 MHz).
    /// Above its last point a choke follows the fitted network, which says nothing about the
    /// material.
    PermeabilityRange {
        /// Names of the parts.
        parts: Vec<String>,
    },
    /// The network of a choke in the calculation follows its permeability curve only roughly.
    PermeabilityFit {
        /// Name of the part.
        part: String,
        /// Largest relative deviation (dimensionless).
        error: f64,
    },
    /// Common-mode chokes without core data: nobody checked whether the core saturates.
    SaturationUnknown {
        /// Names of the parts.
        parts: Vec<String>,
    },
    /// Flux density close to the saturation of the core, at least [`crate::NEAR_SATURATION`] of it.
    NearSaturation {
        /// Name of the part.
        part: String,
        /// Largest flux density in T.
        b_max: f64,
        /// Saturation flux density in T.
        b_sat: f64,
    },
    /// Flux density above the saturation of the core: the inductance is lower than calculated.
    Saturation {
        /// Name of the part.
        part: String,
        /// Largest flux density in T.
        b_max: f64,
        /// Saturation flux density in T.
        b_sat: f64,
    },
    /// The junction temperatures did not settle: the values belong to the last calculation.
    TemperatureNotSettled {
        /// Last change in K.
        change: f64,
    },
    /// Saturating inductors and voltage-dependent capacitors act with their value at the mean current or
    /// voltage of the steady state. For a ripple that reaches far into the bend this is too coarse.
    LinearizedParts {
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
            Self::NoInterwindingCapacitance { parts } => write!(
                f,
                "without a capacitance between the windings: {}; it is usually the main path of the \
                 common mode of an isolated converter: the common mode is too low",
                parts.join(", ")
            ),
            Self::ConstantPermeability { parts } => write!(
                f,
                "without a permeability over the frequency: {}; the real choke has less inductance \
                 at high frequencies",
                parts.join(", ")
            ),
            Self::PermeabilityRange { parts } => write!(
                f,
                "the permeability curve ends below 30 MHz: {}; above its last point the \
                 impedance of the choke is a guess",
                parts.join(", ")
            ),
            Self::PermeabilityFit { part, error } => write!(
                f,
                "{part}: the calculation follows the permeability curve only within {:.0} %; the \
                 attenuation of the choke is uncertain by as much",
                error * 100.0
            ),
            Self::SaturationUnknown { parts } => write!(
                f,
                "without core data: {}; enter turns, cross-section and saturation flux density to \
                 check whether the core saturates",
                parts.join(", ")
            ),
            Self::NearSaturation { part, b_max, b_sat } => write!(
                f,
                "{part}: the flux density of {b_max:.2} T is close to the saturation of {b_sat:.2} \
                 T; ferrites saturate earlier when they are hot"
            ),
            Self::Saturation { part, b_max, b_sat } => write!(
                f,
                "{part}: the flux density of {b_max:.2} T is above the saturation of {b_sat:.2} T; \
                 the choke has less inductance than calculated"
            ),
            Self::TemperatureNotSettled { change } => write!(
                f,
                "the junction temperatures still changed by {change:.1} K in the last calculation"
            ),
            Self::LinearizedParts { parts } => write!(
                f,
                "{}: calculated with the inductance or capacitance at the mean current or voltage; for a \
                 ripple that reaches far into the saturation the levels are wrong",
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
#[non_exhaustive]
pub struct EmissionAnalysis {
    /// Spectra of the disturbance voltage: line 1, line 2, common mode, differential mode. Below 9 kHz
    /// repetition frequency ([`F_0_MIN`]) these are the peak readings of [`Self::receiver`].
    pub disturbance: Disturbance,
    /// Readings of a CISPR 16 receiver with the peak, quasi-peak and average detector, if the lines are
    /// so close that the detectors differ (repetition frequency below 20 kHz, e.g. sine PWM or a
    /// converter at the AC mains). `None`: every detector reads [`Self::disturbance`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver: Option<ReceiverSpectrum>,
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
    /// Losses and junction temperatures of the devices with real edges; empty with ideal switches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<EmissionDevice>,
    /// Losses of the passive parts with data ([`crate::CircuitAnalysis::passives`]) and of every
    /// common-mode choke.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passives: Vec<PassiveLoss>,
    /// Voltage and power that the supply gives to the artificial network, for a DC supply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply: Option<SupplyPower>,
}

impl EmissionAnalysis {
    /// What a receiver with this detector reads: the levels that a limit for it is compared with.
    pub fn reading(&self, detector: Detector) -> Disturbance {
        match &self.receiver {
            Some(r) => r.disturbance(detector.into()),
            None => self.disturbance.clone(),
        }
    }

    /// The smallest margin of all limits in dB; `None` if no limit covers a line of the spectrum.
    pub fn smallest_margin(&self) -> Option<f64> {
        let worst = |m: &LimitResult| m.worst.first().map(|w| w.margin);
        self.margins.iter().filter_map(worst).min_by(f64::total_cmp)
    }

    /// Losses of all devices in W.
    pub fn device_loss(&self) -> f64 {
        self.devices.iter().map(|d| d.p).sum()
    }

    /// Losses of the devices with real edges and of the passive parts in W. Without
    /// [`EmcSettings::edges`] only those of the passive parts.
    pub fn total_loss(&self) -> f64 {
        self.device_loss() + self.passives.iter().map(PassiveLoss::total).sum::<f64>()
    }

    /// Power in W that the supply has to give: that of the calculation and the losses of the
    /// passive parts that the circuit does not contain ([`PassiveLoss::in_circuit`]). `None`
    /// without a DC supply that delivers power. The loss in the parallel resistance of an inductor
    /// (`Parasitics::r_par`) and its core loss both count, although they partly stand for the same.
    pub fn input_power(&self) -> Option<f64> {
        let outside = |p: &PassiveLoss| p.total() - p.in_circuit;
        let outside: f64 = self.passives.iter().map(outside).sum();
        self.supply.map(|s| s.p + outside).filter(|p| *p > 0.0)
    }

    /// Part of [`Self::total_loss`] in [`Self::input_power`] (dimensionless). The rest is not the
    /// efficiency: resistors of the circuit count neither as loss nor as output.
    pub fn loss_share(&self) -> Option<f64> {
        self.input_power().map(|p| self.total_loss() / p)
    }
}

/// Loss of a device with real edges.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmissionDevice {
    /// Name of the device.
    pub element: String,
    /// Mean loss in W: conduction, switching and recovery together, with the antiparallel diode and
    /// without the gate drive.
    pub p: f64,
    /// Junction temperature in °C of the calculation.
    pub t_j: f64,
}

/// Mean operating point of the DC supply of the artificial network.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SupplyPower {
    /// Voltage between the lines in V.
    pub v: f64,
    /// Power in W.
    pub p: f64,
}

/// What the EMC analysis needs besides schematic and settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmissionContext<'a> {
    /// Data for the losses of passive parts.
    pub passives: &'a [PassivePart],
    /// Ambient temperature in °C.
    pub t_ambient: f64,
}

impl Default for EmissionContext<'_> {
    /// No passive parts, 25 °C.
    fn default() -> Self {
        Self {
            passives: &[],
            t_ambient: 25.0,
        }
    }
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
/// - a common-mode choke `L1` gets its winding capacitance and the network of its permeability
///   ([`jouleon_core::emc::CommonModeChoke::add_to`]);
/// - the capacitance between winding 1 and winding k of a transformer `T1` is one capacitor of half
///   the value between the dotted ends, `T1.c_w{k}a`, and one between the other ends, `T1.c_w{k}b`;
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
        if let SymbolData::CmChoke(d) = &s.data {
            let calc = CircuitRunError::Solver;
            let choke = d.choke(p.c_par.unwrap_or(0.0));
            let network = choke.network().map_err(calc)?;
            let second = name("2");
            c.elements.retain(|e| e.name != s.name && e.name != second);
            let lines = [(pin(k, 0)?, pin(k, 1)?), (pin(k, 2)?, pin(k, 3)?)];
            choke
                .add_to(&mut c, &s.name, lines, &network)
                .map_err(calc)?;
            continue;
        }
        if let (Some(farad), SymbolData::Transformer { windings, .. }) = (p.c_winding, &s.data) {
            for w in 1..windings.len() {
                for (end, j) in [("a", 0), ("b", 1)] {
                    let (from, to) = (pin(k, j)?, pin(k, 2 * w + j)?);
                    if from != to {
                        let half = ElementKind::Capacitor {
                            c: 0.5 * farad,
                            v0: 0.0,
                        };
                        add(&mut c, &format!("c_w{}{end}", w + 1), from, to, half)?;
                    }
                }
            }
        }
        if let Some(r) = p.r_par {
            let kind = ElementKind::Resistor { r };
            add(&mut c, "r_par", pin(k, 0)?, pin(k, 1)?, kind)?;
        }
        if let Some(farad) = p.c_par {
            let kind = ElementKind::Capacitor { c: farad, v0: 0.0 };
            add(&mut c, "c_par", pin(k, 0)?, pin(k, 1)?, kind)?;
        }
        if let Some(farad) = p.c_case {
            let cooled = pin(k, cooled_pin(s.kind()))?;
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
pub(crate) fn common_frequency(c: &Circuit) -> Result<f64, CircuitRunError> {
    let mut all: Vec<f64> = Vec::new();
    for e in &c.elements {
        if let Some(g) = e.gate() {
            all.push(g.f_sw);
            all.extend(g.sine.as_ref().map(|s| s.f_m));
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

/// Index of the pin that is on the cooled side of a semiconductor: the cathode, else the first one
/// (drain, collector).
fn cooled_pin(kind: SymbolKind) -> usize {
    usize::from(matches!(kind, SymbolKind::Diode | SymbolKind::Thyristor))
}

/// Notes on the permeability curves of the chokes of `schematic` that `belongs` selects.
fn choke_notes(
    schematic: &Schematic,
    belongs: impl Fn(&Symbol) -> bool,
) -> Result<Vec<EmissionNote>, CircuitRunError> {
    let (mut constant, mut short, mut fits) = (Vec::new(), Vec::new(), Vec::new());
    for s in schematic.symbols.iter().filter(|s| belongs(s)) {
        let SymbolData::CmChoke(d) = &s.data else {
            continue;
        };
        match d.permeability.last() {
            Some(last) if d.permeability.len() > 1 => {
                if last.f < jouleon_core::emc::F_MAX {
                    short.push(s.name.clone());
                }
            }
            _ => constant.push(s.name.clone()),
        }
        let network = d.choke(0.0).network().map_err(CircuitRunError::Solver)?;
        if network.error_max > FIT_ERROR {
            fits.push(EmissionNote::PermeabilityFit {
                part: s.name.clone(),
                error: network.error_max,
            });
        }
    }
    let mut out = Vec::new();
    if !constant.is_empty() {
        out.push(EmissionNote::ConstantPermeability { parts: constant });
    }
    if !short.is_empty() {
        out.push(EmissionNote::PermeabilityRange { parts: short });
    }
    out.append(&mut fits);
    Ok(out)
}

/// Notes that follow from the schematic and the settings, before the calculation.
fn notes(
    schematic: &Schematic,
    edges: Option<&EmissionEdges>,
) -> Result<Vec<EmissionNote>, CircuitRunError> {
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
    let parts = without(
        schematic,
        &[SymbolKind::Inductor, SymbolKind::CmChoke],
        |s| s.parasitics.c_par.is_some(),
    );
    if !parts.is_empty() {
        out.push(EmissionNote::NoWindingCapacitance { parts });
    }
    let parts = without(schematic, &[SymbolKind::Transformer], |s| {
        s.parasitics.c_winding.is_some()
    });
    if !parts.is_empty() {
        out.push(EmissionNote::NoInterwindingCapacitance { parts });
    }
    out.extend(choke_notes(schematic, |_| true)?);
    let parts = without(
        schematic,
        &[SymbolKind::CmChoke],
        |s| matches!(&s.data, SymbolData::CmChoke(d) if d.core.is_some()),
    );
    if !parts.is_empty() {
        out.push(EmissionNote::SaturationUnknown { parts });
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
                // Its diode comes from the record.
                SymbolData::Igbt { .. } => true,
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
    Ok(out)
}

/// Disturbance voltage of `schematic` at its artificial network with the `settings`, compared
/// with their limits. `observer` gets the progress and may stop the calculation.
///
/// The circuit is the drawn one with the parasitics ([`emission_circuit`]); library parts of a
/// project keep the drawn on-state values. The period follows from the gates and sources: with sine PWM
/// or at the AC mains it is a period of the output or the mains, or several ones, and a calculated
/// receiver reads the levels ([`EmissionAnalysis::receiver`]). With real edges such a run takes minutes.
/// With [`EmissionEdges::r_th`] the calculation repeats until the junction temperatures fit the
/// losses.
///
/// Errors: those of [`emission_circuit`]; [`CircuitRunError::Settings`] for invalid settings, an
/// unknown limit, or a circuit without a period; [`CircuitRunError::Solver`] with the errors of
/// [`jouleon_core::emc::conducted_emission`], e.g. for a circuit that repeats less than 10 times per
/// second.
pub fn analyse_emission(
    schematic: &Schematic,
    emc: &EmcSettings,
    context: &EmissionContext,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<EmissionAnalysis, CircuitRunError> {
    emc.validate().map_err(settings)?;
    let limits = emc.all_limits().map_err(settings)?;
    let mut e = emission_circuit(schematic)?;
    let f_0 = common_frequency(&e.circuit)?;
    let mut notes = notes(schematic, emc.edges.as_ref())?;
    notes.extend(linearize(&mut e.circuit, observer)?);
    let an = network(schematic)?.1;
    if let SymbolData::Lisn(an) = &an.data {
        notes.extend(limits.iter().filter_map(|x| {
            let l = x.network_l.filter(|l| (l / an.l - 1.0).abs() > 0.01)?;
            Some(EmissionNote::OtherNetwork {
                limit: x.name.clone(),
                l,
            })
        }));
    }
    let mut extras = EmissionExtras::default();
    extras.currents = needed_currents(schematic, context.passives)?;
    let supply = supply_voltage(&e.circuit, &an.name);
    // Behind the inductor of the network, so that the direct current is that of the supply.
    let line = format!("{}.L", lisn_line(&an.name, 0));
    if supply.is_some() {
        extras.currents.push(line);
    }
    let mut opts = EmissionOptions::new(1.0 / f_0);
    opts.settle_periods = emc.settle_periods;
    let (mut detail, devices) = match &emc.edges {
        None => {
            let d = conducted_emission_with(&e.circuit, e.ports, &opts, &extras, observer);
            (d.map_err(CircuitRunError::Solver)?, Vec::new())
        }
        Some(x) => {
            let (d, t_j, change) =
                with_real_edges(&e, x, context.t_ambient, opts, &mut extras, observer)?;
            if change > T_J_TOL {
                notes.push(EmissionNote::TemperatureNotSettled { change });
            }
            let devices = d.losses.iter().zip(t_j).map(|(l, t_j)| EmissionDevice {
                element: l.element.clone(),
                p: l.p,
                t_j,
            });
            let devices = devices.collect();
            (d, devices)
        }
    };
    let run = detail.run;
    let supply = supply.and_then(|v| {
        let i = detail.currents.pop()?;
        let s = periodic_current_spectrum(&run.times, &i.i, 1).ok()?;
        Some(SupplyPower { v, p: v * s.i_dc })
    });
    let switching = e.circuit.elements.iter().filter_map(Element::gate);
    let switching = switching.map(|g| g.f_sw);
    let currents = PeriodCurrents {
        currents: detail
            .currents
            .into_iter()
            .map(|c| (c.element, c.i))
            .collect(),
        t: run.times,
        f_sw: switching.fold(f_0, f64::max),
    };
    let mut passives = passive_losses(schematic, context.passives, context.t_ambient, &currents)?;
    add_parasitic_losses(schematic, context.passives, &mut passives);
    for p in passives.iter().filter(|p| p.nearly_saturates()) {
        if let (Some(b_max), Some(b_sat)) = (p.b_max, p.b_sat) {
            let part = p.symbol.clone();
            notes.push(if p.saturates() {
                EmissionNote::Saturation { part, b_max, b_sat }
            } else {
                EmissionNote::NearSaturation { part, b_max, b_sat }
            });
        }
    }
    if run.repeat_change > SETTLED {
        notes.push(EmissionNote::NotSettled {
            change: run.repeat_change,
        });
    }
    let mut out = EmissionAnalysis {
        disturbance: run.disturbance,
        receiver: detail.receiver,
        limits,
        margins: Vec::new(),
        notes,
        repeat_change: run.repeat_change,
        steps: run.steps,
        devices,
        passives,
        supply,
    };
    out.margins = compare(&out)?;
    Ok(out)
}

/// Replaces the saturating inductors and voltage-dependent capacitors of `c` by their values at the mean
/// state of its steady state, or at the drawn initial values of a circuit without a period; the note
/// names them.
fn linearize(
    c: &mut Circuit,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<Option<EmissionNote>, CircuitRunError> {
    let nonlinear = |e: &&Element| {
        matches!(
            e.kind,
            ElementKind::SaturableInductor { .. } | ElementKind::NonlinearCapacitor { .. }
        )
    };
    let parts = c.elements.iter().filter(nonlinear);
    let parts: Vec<String> = parts.map(|e| e.name.clone()).collect();
    if parts.is_empty() {
        return Ok(None);
    }
    let linear = match common_frequency(c) {
        Ok(f_0) => {
            let gates = c.elements.iter().filter_map(Element::gate);
            let f_sw = gates.map(|g| g.f_sw).fold(f_0, f64::max);
            let opts = PeriodicOptions::new(PeriodicMode::Shooting, 0.01 / f_sw);
            c.linearized_in_steady_state(1.0 / f_0, &opts, observer)
        }
        Err(_) => c.linearized(None),
    };
    *c = linear.map_err(CircuitRunError::Solver)?;
    Ok(Some(EmissionNote::LinearizedParts { parts }))
}

/// Adds to [`PassiveLoss::in_circuit`] what only the circuit of the EMC analysis contains: the core
/// loss of a choke, which the network of its permeability curve takes, and the loss in the drawn
/// series resistance of a capacitor, up to the loss with the resistance of its [`PassivePart`].
fn add_parasitic_losses(schematic: &Schematic, parts: &[PassivePart], losses: &mut [PassiveLoss]) {
    for p in losses {
        let Some(s) = schematic.symbols.iter().find(|s| s.name == p.symbol) else {
            continue;
        };
        let data = parts.iter().find(|x| x.symbol == p.symbol);
        match (&s.data, data.map(|x| &x.data)) {
            (SymbolData::CmChoke(_), _) => p.in_circuit += p.core,
            (SymbolData::Capacitor { .. }, Some(PassiveData::Capacitor { esr, .. })) => {
                let drawn = s.parasitics.esr.unwrap_or(0.0);
                if *esr > 0.0 {
                    p.in_circuit += p.esr * (drawn / esr).min(1.0);
                }
            }
            _ => {}
        }
    }
}

/// Voltage in V of the DC source directly at the supply side of the artificial network `name`, or
/// behind a resistor; positive from line 1 to line 2.
fn supply_voltage(c: &Circuit, name: &str) -> Option<f64> {
    let supply = |k: usize| {
        let l = format!("{}.L", lisn_line(name, k));
        c.elements.iter().find(|e| e.name == l).map(|e| e.a)
    };
    let (one, two) = (supply(0)?, supply(1)?);
    // The open-circuit voltage: resistors in series do not change it.
    let mut node = one;
    let mut v = 0.0;
    let mut used = Vec::new();
    for _ in 0..c.elements.len() {
        if node == two {
            return Some(v);
        }
        let (k, e) = c.elements.iter().enumerate().find(|(k, e)| {
            !used.contains(k)
                && (e.a == node || e.b == node)
                && matches!(
                    e.kind,
                    ElementKind::Resistor { .. } | ElementKind::VoltageSource(Waveform::Dc { .. })
                )
                && !e.name.starts_with(&format!("{name}."))
        })?;
        used.push(k);
        let forward = e.a == node;
        if let ElementKind::VoltageSource(Waveform::Dc { value }) = e.kind {
            v += if forward { value } else { -value };
        }
        node = if forward { e.b } else { e.a };
    }
    None
}

/// The run with real edges, the junction temperature of every device in it (°C, in the order of the
/// losses) and the change of the temperatures that this run would still cause (K).
fn with_real_edges(
    e: &EmissionCircuit,
    x: &EmissionEdges,
    t_ambient: f64,
    mut opts: EmissionOptions,
    extras: &mut EmissionExtras,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<(EmissionDetail, Vec<f64>, f64), CircuitRunError> {
    let solver = CircuitRunError::Solver;
    let mut devices;
    (devices, extras.igbts) = edge_models(e, x)?;
    let mut round = 0;
    loop {
        opts.edges = EdgeModel::Real(Box::new(RealEdges {
            devices: devices.clone(),
            t_dead: x.t_dead,
            stray: e.stray.clone(),
            rel_tol: if opts.period * F_0_MIN > 1.0 {
                REAL_REL_TOL_LONG
            } else {
                REAL_REL_TOL
            },
        }));
        let d = conducted_emission_with(&e.circuit, e.ports, &opts, extras, observer)
            .map_err(solver)?;
        let mut temperatures: Vec<&mut f64> = devices
            .iter_mut()
            .map(|d| &mut d.t_j)
            .chain(extras.igbts.iter_mut().map(|d| &mut d.t_j))
            .collect();
        let used: Vec<f64> = temperatures.iter().map(|t| **t).collect();
        let Some(r_th) = x.r_th else {
            return Ok((d, used, 0.0));
        };
        let mut change = 0.0f64;
        for (t, l) in temperatures.iter_mut().zip(&d.losses) {
            let new = t_ambient + r_th * l.p;
            change = change.max((new - **t).abs());
            **t = new;
        }
        round += 1;
        if change <= T_J_TOL || round == T_J_ROUNDS {
            return Ok((d, used, change));
        }
        if temperatures.iter().any(|t| **t > T_J_LIMIT) {
            return Err(settings(format!(
                "the losses heat a device above {T_J_LIMIT} °C with the thermal resistance of \
                 {r_th} K/W"
            )));
        }
    }
}

/// Real models of all devices of `e` at the junction temperature [`EmissionEdges::t_j`].
fn edge_models(
    e: &EmissionCircuit,
    x: &EmissionEdges,
) -> Result<(Vec<WindowDevice>, Vec<WindowIgbt>), CircuitRunError> {
    let devices = window_devices(
        &e.circuit,
        x.t_j,
        x.l_stray,
        &x.drive,
        x.device.as_ref(),
        &x.devices,
    )
    .map_err(CircuitRunError::Solver)?;
    Ok((devices, window_igbts(&e.circuit, x)?))
}

/// Real models of the IGBTs of `c`.
fn window_igbts(c: &Circuit, x: &EmissionEdges) -> Result<Vec<WindowIgbt>, CircuitRunError> {
    let names: Vec<&str> = c
        .elements
        .iter()
        .filter(|e| matches!(e.kind, ElementKind::Igbt { .. }))
        .map(|e| e.name.as_str())
        .collect();
    if let Some(d) = x
        .igbts
        .iter()
        .find(|d| !names.contains(&d.element.as_str()))
    {
        return Err(settings(format!(
            "the circuit has no IGBT called {}",
            d.element
        )));
    }
    names
        .into_iter()
        .map(|name| {
            let own = x.igbts.iter().find(|d| d.element == name);
            let d = own
                .map(|d| &d.device)
                .or(x.igbt.as_ref())
                .ok_or_else(|| settings(format!("no datasheet values for the IGBT {name}")))?;
            let mut model = d.model().map_err(|e| settings(format!("{name}: {e}")))?;
            let diode = format!("{name}.diode");
            let drawn = c.elements.iter().any(|e| e.name == diode);
            if !drawn {
                model.diode = None;
            } else if model.diode.is_none() {
                return Err(settings(format!(
                    "{name}: the chosen IGBT has no diode, but a diode is drawn at it"
                )));
            }
            let mut w = WindowIgbt::new(name, model, x.drive, x.t_j);
            w.package = d.package;
            w.package.l_d += x.l_stray;
            w.diode = drawn.then_some(diode);
            Ok(w)
        })
        .collect()
}

/// The smallest margins of the readings of `r` to every line of its limits.
fn compare(r: &EmissionAnalysis) -> Result<Vec<LimitResult>, CircuitRunError> {
    let mut margins = Vec::new();
    let readings = [Detector::QuasiPeak, Detector::Average].map(|d| r.reading(d));
    for l in &r.limits {
        for (detector, line, reading) in [
            (Detector::QuasiPeak, &l.quasi_peak, &readings[0]),
            (Detector::Average, &l.average, &readings[1]),
        ] {
            let Some(line) = line else { continue };
            let mut worst = reading.margins(line).map_err(CircuitRunError::Solver)?;
            worst.truncate(WORST_LINES);
            margins.push(LimitResult {
                limit: l.id.clone(),
                name: l.name.clone(),
                detector,
                worst,
            });
        }
    }
    Ok(margins)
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
    let (schematic, emc) = own_circuit(project, emc)?;
    let mut r = analyse_emission(schematic, &emc, &context_of(project), observer)?;
    if let crate::Study::Circuit { analysis, .. } = &project.study {
        if analysis.controller.as_ref().is_some_and(|c| c.enabled) {
            r.notes.push(EmissionNote::ControllerIgnored);
        }
    }
    Ok(r)
}

/// The schematic of the own circuit of `project` and its EMC settings, or `emc` if given.
fn own_circuit<'a>(
    project: &'a crate::Project,
    emc: Option<&EmcSettings>,
) -> Result<(&'a Schematic, EmcSettings), CircuitRunError> {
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
    let emc = emc.or(analysis.emc.as_ref()).cloned().unwrap_or_default();
    Ok((schematic, emc))
}

/// The passive parts and the ambient temperature of `project`.
pub(crate) fn context_of(project: &crate::Project) -> EmissionContext<'_> {
    let passives = match &project.study {
        crate::Study::Circuit { analysis, .. } => analysis.passives.as_slice(),
        _ => &[],
    };
    let t_ambient = match &project.thermal {
        crate::ThermalSetup::PerDevice { t_ambient, .. }
        | crate::ThermalSetup::SharedHeatsink { t_ambient, .. } => *t_ambient,
    };
    EmissionContext {
        passives,
        t_ambient,
    }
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
            let got = common_frequency(&gates(f)).unwrap();
            assert!((got / want - 1.0).abs() < 1e-9, "{f:?}: {got}");
        }
        assert!(common_frequency(&gates(&[])).is_err());
        let mut c = gates(&[100e3]);
        let a = c.node("a").unwrap();
        c.voltage_source("V", a, NodeId::GROUND, Waveform::Dc { value: 1.0 });
        assert!((common_frequency(&c).unwrap() - 100e3).abs() < 1e-6);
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
        assert!(common_frequency(&c).is_err());
    }
}
