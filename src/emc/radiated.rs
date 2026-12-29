//! Estimate of the radiated emission: cables and loops of the converter, antenna setups, limits.
//!
//! [`analyse_radiated`] calls `jouleon_core::emc::radiated` for every [`RadiatedSource`] at every
//! antenna setup: the current that the source may carry up to a limit, and with a given current the field
//! strength. It needs no schematic. A current can also come from the schematic, with real switching edges
//! and an artificial network ([`CircuitCurrent`], [`analyse_radiated_circuit`]). The settings are inputs of
//! the project file (`study.analysis.emc.radiated`, since format version 18).
//!
//! This module maps data; the calculation is in `jouleon-core`. It never says that a limit is met.

use jouleon_core::circuit::{Control, ElementKind, Progress, Waveform};
use jouleon_core::emc::radiated::{
    cable_transfer, frequencies, loop_transfer, AllowedCurrent, AntennaSetup, Cable, FarEnd,
    FieldMargin, FieldStrength, Loop, Site, Transfer, C_0, F_MAX, F_MIN,
};
use jouleon_core::emc::{
    source_currents, CableGeometry, Detected, LimitLine, RealEdges, SourceCurrentOptions,
    SupplyCable,
};
use jouleon_library::{find_radiated_limit, RadiatedLimit};
use serde::{Deserialize, Serialize};

use super::{
    common_frequency, edge_models, emission_circuit, linearize, network, own_circuit,
    settings as invalid, Detector, EmcSettings, EmissionNote, MeasuredCurve, REAL_REL_TOL, SETTLED,
    WORST_LINES,
};
use crate::circuit::CircuitRunError;
use crate::parallel::{map_points, threads};
use crate::schematic::{lisn_line, Schematic, SymbolData};

/// Most sources of one estimate (count).
pub const MAX_SOURCES: usize = 8;

/// Most antenna setups of one estimate (count).
pub const MAX_SETUPS: usize = 6;

/// Most points of a current (count).
pub const MAX_CURRENT_POINTS: usize = 20_000;

/// Calculated frequencies (count), without the corners of the limits.
const POINTS: usize = 151;

/// Detector with which a current was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CurrentDetector {
    /// Peak: at least the reading of every other detector.
    #[default]
    Peak,
    /// Quasi-peak: at least the average.
    QuasiPeak,
    /// Average.
    Average,
}

/// Common-mode current of a cable or current of a loop over the frequency, e.g. from a current probe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CurrentCurve {
    /// Detector of the readings.
    #[serde(default)]
    pub detector: CurrentDetector,
    /// Frequencies in Hz, ascending (at most [`MAX_CURRENT_POINTS`]).
    pub f: Vec<f64>,
    /// Levels in dBµA (RMS): the total current of all conductors of the cable, the largest along it, read with a
    /// bandwidth of 120 kHz as the field strength ([`RadiatedNote::Bandwidth`]).
    pub level: Vec<f64>,
}

/// What radiates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceShape {
    /// Cable with common-mode current.
    Cable(Cable),
    /// Small loop with differential-mode current.
    Loop(Loop),
}

/// A current that the calculation takes from the schematic ([`analyse_radiated_circuit`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum CircuitCurrent {
    /// The common-mode current of the supply cable, which lies between the artificial network and the
    /// converter with the length and the height of the [`Cable`] and its vertical pieces
    /// ([`Cable::way`]). Its far end is the network, so
    /// [`FarEnd::Low`].
    SupplyCable,
    /// The current of a part, for a loop: e.g. that of the capacitor in the commutation loop.
    Element {
        /// Name of the part in the schematic; no switch and no diode.
        element: String,
    },
}

/// A cable or a loop of the converter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadiatedSource {
    /// Unique name, e.g. `DC input`.
    pub name: String,
    /// Cable or loop with its dimensions.
    #[serde(flatten)]
    pub shape: SourceShape,
    /// Its current; `None`: only the allowed current is calculated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<CurrentCurve>,
    /// Take the current from the schematic instead, since format version 19. Only one of both can be given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub circuit: Option<CircuitCurrent>,
}

fn default_setups() -> Vec<AntennaSetup> {
    vec![
        AntennaSetup::BENCH_1_M,
        AntennaSetup::SITE_3_M,
        AntennaSetup::SITE_10_M,
    ]
}

/// Input of the estimate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadiatedSettings {
    /// Cables and loops (1 to [`MAX_SOURCES`] for a calculation).
    #[serde(default)]
    pub sources: Vec<RadiatedSource>,
    /// Antenna distances with the kind of the site; default: 1 m on a bench, 3 m and 10 m on a test site.
    #[serde(default = "default_setups")]
    pub setups: Vec<AntennaSetup>,
    /// Ids of built-in limits (`jouleon_library::builtin_radiated_limits`). A limit is compared
    /// only at its own distance.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<String>,
    /// Limits that the user entered, e.g. of CISPR 25.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub own_limits: Vec<RadiatedLimit>,
}

impl Default for RadiatedSettings {
    /// No source, the three default setups, no limit.
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            setups: default_setups(),
            limits: Vec::new(),
            own_limits: Vec::new(),
        }
    }
}

impl RadiatedSettings {
    /// Checks names, dimensions, currents, setups and own limits. An unknown built-in id is an error of the
    /// calculation only, so that a project from a newer version still opens.
    pub fn validate(&self) -> Result<(), String> {
        if self.sources.len() > MAX_SOURCES {
            return Err(format!("at most {MAX_SOURCES} cables and loops"));
        }
        if self.setups.len() > MAX_SETUPS {
            return Err(format!("at most {MAX_SETUPS} antenna setups"));
        }
        for (k, s) in self.sources.iter().enumerate() {
            let bad = |m: String| Err(format!("source \"{}\": {m}", s.name));
            if s.name.trim().is_empty() {
                return Err(format!("source {} needs a name", k + 1));
            }
            if self.sources[..k].iter().any(|o| o.name == s.name) {
                return bad("the name exists twice".into());
            }
            let shape = match &s.shape {
                SourceShape::Cable(c) => c.validate(),
                SourceShape::Loop(l) => l.validate(),
            };
            if let Err(e) = shape {
                return bad(e.to_string());
            }
            match (&s.circuit, &s.shape) {
                (None, _) => {}
                (Some(_), _) if s.current.is_some() => {
                    return bad("give a current or take it from the schematic, not both".into());
                }
                (Some(CircuitCurrent::SupplyCable), SourceShape::Cable(c)) => {
                    if c.far_end.is_some_and(|e| e != FarEnd::Low) {
                        return bad(
                            "the supply cable of the schematic ends at the artificial network, so \
                             its far end is \"low\""
                                .into(),
                        );
                    }
                    // Two insulated wires need some room above the plane.
                    let least = 2.0 * CableGeometry::SPACING;
                    if c.height.is_some_and(|h| h < least) {
                        return bad(format!(
                            "the supply cable of the schematic needs a height of at least {least} m"
                        ));
                    }
                    let supply =
                        |o: &RadiatedSource| o.circuit == Some(CircuitCurrent::SupplyCable);
                    if self.sources[..k].iter().any(supply) {
                        return bad("the schematic has one supply cable only".into());
                    }
                }
                (Some(CircuitCurrent::Element { element }), SourceShape::Loop(_)) => {
                    if element.trim().is_empty() {
                        return bad("the part whose current is wanted needs a name".into());
                    }
                }
                (Some(CircuitCurrent::SupplyCable), SourceShape::Loop(_)) => {
                    return bad("the current of the supply cable belongs to a cable".into());
                }
                (Some(CircuitCurrent::Element { .. }), SourceShape::Cable(_)) => {
                    return bad(
                        "the current of a part belongs to a loop: it is no common-mode current"
                            .into(),
                    );
                }
            }
            if let Some(c) = &s.current {
                if c.f.is_empty() || c.f.len() != c.level.len() || c.f.len() > MAX_CURRENT_POINTS {
                    return bad(format!(
                        "the current needs 1 to {MAX_CURRENT_POINTS} frequencies with one level each"
                    ));
                }
                let finite = c.f.iter().chain(&c.level).all(|x| x.is_finite());
                if !finite || c.f[0] <= 0.0 || c.f.windows(2).any(|w| w[1] < w[0]) {
                    return bad(
                        "the current needs finite levels at ascending frequencies > 0 Hz".into(),
                    );
                }
            }
        }
        for (k, s) in self.setups.iter().enumerate() {
            s.validate().map_err(|e| e.to_string())?;
            if self.setups[..k].contains(s) {
                return Err(format!(
                    "the antenna setup at {} m exists twice",
                    s.distance
                ));
            }
        }
        for (k, id) in self.limits.iter().enumerate() {
            if self.limits[..k].contains(id) {
                return Err(format!("the limit \"{id}\" exists twice"));
            }
        }
        for (k, l) in self.own_limits.iter().enumerate() {
            l.validate().map_err(|e| format!("own limit: {e}"))?;
            let twice = |o: &RadiatedLimit| o.id == l.id && o.setup == l.setup;
            if self.own_limits[..k].iter().any(twice) || self.limits.contains(&l.id) {
                return Err(format!("the limit \"{}\" exists twice", l.id));
            }
        }
        Ok(())
    }

    /// The limits to compare with: the built-in ones, then the own ones.
    fn all_limits(&self) -> Result<Vec<RadiatedLimit>, String> {
        let mut out = Vec::with_capacity(self.limits.len() + self.own_limits.len());
        for id in &self.limits {
            out.push(find_radiated_limit(id).ok_or_else(|| format!("unknown limit \"{id}\""))?);
        }
        out.extend(self.own_limits.iter().cloned());
        Ok(out)
    }
}

/// What to know about an estimate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RadiatedNote {
    /// Given with every result: what the estimate leaves out.
    Estimate,
    /// Given with every comparison with a limit: the bandwidth of the reading.
    Bandwidth,
    /// The setup on a bench is calculated with an endless plane and without any.
    BenchPlane,
    /// The far end of these cables is not known.
    FarEndUnknown {
        /// Names of the sources.
        sources: Vec<String>,
    },
    /// It is not known how these cables run on the test site.
    RouteUnknown {
        /// Names of the sources.
        sources: Vec<String>,
    },
    /// The given current has to be the largest one along these cables, which are not short.
    LargestCurrent {
        /// Names of the sources.
        sources: Vec<String>,
    },
    /// A part of the given current lies outside the range of the estimate and is not used.
    CurrentRange {
        /// Name of the source.
        source: String,
    },
    /// Above this frequency the loop is not small against the wavelength and is not calculated.
    LoopNotSmall {
        /// Name of the source.
        source: String,
        /// Frequency in Hz.
        f: f64,
    },
    /// The loop is not small against this antenna distance and is not calculated there.
    LoopTooLarge {
        /// Name of the source.
        source: String,
        /// Distance of the antenna in m.
        distance: f64,
    },
    /// The current was read with a detector that shows more than that of a limit line.
    DetectorAbove {
        /// Name of the source.
        source: String,
    },
    /// The current of these sources is calculated from the schematic: what that leaves out.
    FromCircuit {
        /// Names of the sources.
        sources: Vec<String>,
    },
    /// The current of this supply cable is calculated with line theory, but the cable runs high above the
    /// plane: the radiation, which damps its resonances, is missing.
    HighCable {
        /// Name of the source.
        source: String,
        /// Largest height in m.
        height: f64,
    },
    /// The calculated currents still change from period to period.
    NotSettled {
        /// Largest change in dB.
        change: f64,
    },
    /// The permeability curves of these chokes end below the highest frequency of the estimate.
    PermeabilityRange {
        /// Names of the parts.
        parts: Vec<String>,
    },
    /// This limit belongs to an antenna setup that is not calculated.
    LimitElsewhere {
        /// Name of the limit.
        limit: String,
        /// Its distance in m.
        distance: f64,
        /// Its site.
        site: Site,
    },
}

impl std::fmt::Display for RadiatedNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Estimate => write!(
                f,
                "estimate for straight cables and small loops alone: enclosure, shields, heat sinks, bends, \
                 other cables, the size of the antenna and the reflections of a chamber are missing; the \
                 real level can be 10 dB or more away in both directions; narrow peaks of the allowed current \
                 come from the ideal cable and must not be used"
            ),
            Self::Bandwidth => write!(
                f,
                "the limits apply to a receiver with a bandwidth of 120 kHz: read the current with 120 kHz too; a \
                 reading with a smaller bandwidth, or single harmonics, can be more than 10 dB too low"
            ),
            Self::BenchPlane => write!(
                f,
                "bench: calculated with an endless ground plane and without one, because the real plane ends close \
                 to the cable; the values with a plane are usually closer to the measurement, the highest \
                 ones are cautious"
            ),
            Self::FarEndUnknown { sources } => write!(
                f,
                "{}: the far end of the cable is not known, so an open, a matched and an earthed one are calculated",
                sources.join(", ")
            ),
            Self::RouteUnknown { sources } => write!(
                f,
                "{}: the route on the test site is not known, so a horizontal and a hanging cable are calculated",
                sources.join(", ")
            ),
            Self::LargestCurrent { sources } => write!(
                f,
                "{}: the current changes along the cable; enter the largest reading when the probe moves along it",
                sources.join(", ")
            ),
            Self::CurrentRange { source } => write!(
                f,
                "{source}: only the current from {:.0} MHz to {:.0} MHz is used",
                F_MIN / 1e6,
                F_MAX / 1e6
            ),
            Self::LoopNotSmall { source, f: top } => write!(
                f,
                "{source}: above {:.0} MHz the loop is not small against the wavelength and is left out",
                top / 1e6
            ),
            Self::LoopTooLarge { source, distance } => write!(
                f,
                "{source}: the loop is too large for an antenna distance of {distance} m and is left out there"
            ),
            Self::DetectorAbove { source } => write!(
                f,
                "{source}: the current was read with a detector that shows more than that of a limit \
                 line, so the real distance to this line can be larger"
            ),
            Self::FromCircuit { sources } => write!(
                f,
                "{}: the current comes from the schematic. Above 30 MHz it depends on parasitics that \
                 nobody knows exactly. The artificial network is ideal, the cable has no losses and no \
                 protective conductor, and the housing and every coupling that is not drawn are missing. \
                 Parts and tracks have to be short against 1 m, the wavelength at 300 MHz. 20 dB of difference \
                 to a measurement are possible. Check it with a current probe on the first sample",
                sources.join(", ")
            ),
            Self::HighCable { source, height } => write!(
                f,
                "{source}: {height} m above the plane the cable loses power by radiation, which is not \
                 calculated. The peaks of the current at its resonances are too high there, by 10 dB and more"
            ),
            Self::NotSettled { change } => write!(
                f,
                "the currents from the schematic still change by {change:.1} dB from period to period: \
                 calculate more settling periods"
            ),
            Self::PermeabilityRange { parts } => write!(
                f,
                "the permeability curve ends below 300 MHz: {}; above its last point the impedance of the \
                 choke is a guess",
                parts.join(", ")
            ),
            Self::LimitElsewhere {
                limit,
                distance,
                site,
            } => {
                let site = match site {
                    Site::Bench => "a bench",
                    Site::TestSite => "a test site",
                };
                write!(
                    f,
                    "{limit} belongs to {distance} m on {site}, which is not calculated; a limit is not converted \
                     to another distance"
                )
            }
        }
    }
}

/// Allowed current for one limit line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AllowedResult {
    /// Id of the limit.
    pub limit: String,
    /// Name of the limit.
    pub name: String,
    /// Detector of the line.
    pub detector: Detector,
    /// Current over the frequency, read with this detector.
    pub points: Vec<AllowedCurrent>,
}

impl AllowedResult {
    /// The point with the smallest cautious current.
    pub fn smallest(&self) -> Option<AllowedCurrent> {
        self.points
            .iter()
            .copied()
            .min_by(|a, b| a.low.total_cmp(&b.low))
    }
}

/// Field strength of a source against one limit line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadiatedLimitResult {
    /// Id of the limit.
    pub limit: String,
    /// Name of the limit.
    pub name: String,
    /// Detector of the line.
    pub detector: Detector,
    /// The [`WORST_LINES`] frequencies with the smallest margins of the highest case, ascending.
    pub worst: Vec<FieldMargin>,
}

/// Current of a source, calculated from the schematic. With a test site and a bench the height of the cable can
/// differ, and with it the current.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalculatedCurrent {
    /// Tuned frequencies of the receiver in Hz.
    pub f: Vec<f64>,
    /// Readings with 120 kHz bandwidth in dBµA (RMS): of a cable at the place with the largest current.
    pub readings: Detected,
}

/// One source at one antenna setup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceResult {
    /// Name of the source.
    pub source: String,
    /// Field strength per current.
    pub transfer: Transfer,
    /// Allowed current for every limit line of this distance.
    pub allowed: Vec<AllowedResult>,
    /// Field strength of the given current, or of the quasi-peak reading of a current from the schematic;
    /// `None` without a current in the range.
    pub field: Option<FieldStrength>,
    /// Field strength of the average reading of a current from the schematic.
    pub average_field: Option<FieldStrength>,
    /// The current from the schematic.
    pub calculated: Option<CalculatedCurrent>,
    /// Field strength against every limit line that the detector of the current can be compared
    /// with. A current from the schematic is compared with the reading of the detector of the line.
    pub margins: Vec<RadiatedLimitResult>,
}

/// All sources at one antenna setup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetupResult {
    /// Distance and kind of the site.
    pub setup: AntennaSetup,
    /// The limits of this distance.
    pub limits: Vec<RadiatedLimit>,
    /// The sources, each for itself: their fields are not added. A loop that is too large for the distance is
    /// missing ([`RadiatedNote::LoopTooLarge`]).
    pub sources: Vec<SourceResult>,
}

/// Result of [`analyse_radiated`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RadiatedAnalysis {
    /// One result per antenna setup.
    pub setups: Vec<SetupResult>,
    /// What to know about the result.
    pub notes: Vec<RadiatedNote>,
    /// What the schematic lacks for currents from it; empty without such a current.
    pub circuit_notes: Vec<EmissionNote>,
}

/// Limit lines of `limit` with their detectors.
fn lines(limit: &RadiatedLimit) -> impl Iterator<Item = (Detector, &LimitLine)> {
    let quasi_peak = limit.quasi_peak.iter().map(|l| (Detector::QuasiPeak, l));
    quasi_peak.chain(limit.average.iter().map(|l| (Detector::Average, l)))
}

/// Whether a reading with `current` is at least that of the detector `line`: only then a comparison
/// is on the safe side.
fn comparable(current: CurrentDetector, line: Detector) -> bool {
    current != CurrentDetector::Average || line == Detector::Average
}

/// Whether `current` shows more than the detector `line`.
fn shows_more(current: CurrentDetector, line: Detector) -> bool {
    match current {
        CurrentDetector::Peak => true,
        CurrentDetector::QuasiPeak => line == Detector::Average,
        CurrentDetector::Average => false,
    }
}

/// Currents from the schematic: per setup, then per source of the settings.
type Calculated = Vec<Vec<Option<CalculatedCurrent>>>;

/// Estimates the radiated emission of every source at every antenna setup.
///
/// Errors (text for the user): settings that are not valid ([`RadiatedSettings::validate`]), no source or
/// setup, an unknown limit, a loop that is not small against the wavelength, no source that fits a setup, a
/// source with a current from the schematic ([`analyse_radiated_circuit`]).
///
/// The sources are calculated in parallel (`crate::parallel`).
pub fn analyse_radiated(settings: &RadiatedSettings) -> Result<RadiatedAnalysis, String> {
    settings.validate()?;
    if let Some(s) = settings.sources.iter().find(|s| s.circuit.is_some()) {
        return Err(format!(
            "source \"{}\": its current comes from the schematic, which this calculation does not have",
            s.name
        ));
    }
    estimate(settings, &Vec::new())
}

/// [`analyse_radiated`] with currents from `schematic` ([`CircuitCurrent`]): the circuit of the EMC analysis
/// ([`emission_circuit`]) with the real edges of `emc`, up to 300 MHz
/// ([`jouleon_core::emc::source_currents`]). The supply cable lies between the artificial network and the
/// converter. `emc.radiated` holds the sources; the junction temperatures are the given ones, also with
/// [`super::EmissionEdges::r_th`].
///
/// A calculation takes ten times as long as the disturbance voltage, and once for every height of the
/// supply cable above the ground. The line model is that of a horizontal cable for every
/// [`jouleon_core::emc::radiated::Route`]. `observer` gets the progress and may stop it.
///
/// Errors: [`CircuitRunError::Settings`] for invalid settings, a missing artificial network or real edges;
/// [`CircuitRunError::Solver`] with those of the calculation.
pub fn analyse_radiated_circuit(
    schematic: &Schematic,
    emc: &EmcSettings,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<RadiatedAnalysis, CircuitRunError> {
    emc.validate().map_err(invalid)?;
    let mut radiated = emc.radiated.clone().unwrap_or_default();
    if radiated.sources.iter().all(|s| s.circuit.is_none()) {
        return estimate(&radiated, &Vec::new()).map_err(invalid);
    }
    let edges = emc.edges.as_ref().ok_or_else(|| {
        invalid("a current from the schematic needs real switching edges: choose the devices")
    })?;
    let mut e = emission_circuit(schematic)?;
    let linearized = linearize(&mut e.circuit, observer)?;
    let mut opts = SourceCurrentOptions::new(
        1.0 / common_frequency(&e.circuit)?,
        RealEdges {
            devices: Vec::new(),
            t_dead: edges.t_dead,
            stray: e.stray.clone(),
            rel_tol: REAL_REL_TOL,
        },
    );
    (opts.edges.devices, opts.igbts) = edge_models(&e, edges)?;
    opts.settle_periods = emc.settle_periods;
    let mut cable = None;
    let mut elements = Vec::new();
    for (k, s) in radiated.sources.iter_mut().enumerate() {
        match (&s.circuit, &mut s.shape) {
            (Some(CircuitCurrent::SupplyCable), SourceShape::Cable(c)) => {
                c.far_end = Some(FarEnd::Low);
                cable = Some((k, *c));
            }
            (Some(CircuitCurrent::Element { element }), _) => elements.push((k, element.clone())),
            _ => {}
        }
    }
    let wires = match cable {
        Some(_) => Some(cut_supply_lines(schematic, &mut e.circuit)?),
        None => None,
    };
    let names: Vec<String> = elements.iter().map(|(_, name)| name.clone()).collect();
    let mut change = 0.0f64;
    // One calculation per place of the cable.
    let mut done: Vec<(Option<CableGeometry>, Vec<Option<CalculatedCurrent>>)> = Vec::new();
    let mut calculated = Calculated::new();
    for setup in &radiated.setups {
        // The way of the current with the vertical pieces, as in the estimate of the field.
        let geometry = cable.map(|(_, c)| {
            CableGeometry::new(c.way(setup), c.height.unwrap_or(setup.default_height()))
        });
        if let Some((_, known)) = done.iter().find(|d| d.0 == geometry) {
            calculated.push(known.clone());
            continue;
        }
        let line = geometry.zip(wires.clone());
        let line = line.map(|(geometry, sources)| SupplyCable {
            sources,
            reference: e.ports.reference,
            geometry,
        });
        let r = source_currents(&e.circuit, line.as_ref(), &names, &opts, observer)
            .map_err(CircuitRunError::Solver)?;
        change = change.max(r.repeat_change);
        let mut all = vec![None; radiated.sources.len()];
        let mut put = |k: usize, readings: Detected| {
            all[k] = Some(CalculatedCurrent {
                f: r.f.clone(),
                readings,
            });
        };
        if let (Some((k, _)), Some(readings)) = (cable, r.cable) {
            put(k, readings);
        }
        for ((k, _), readings) in elements.iter().zip(r.elements) {
            put(*k, readings);
        }
        done.push((geometry, all.clone()));
        calculated.push(all);
    }
    let mut out = estimate(&radiated, &calculated).map_err(invalid)?;
    let from_circuit = radiated.sources.iter().filter(|s| s.circuit.is_some());
    out.notes.push(RadiatedNote::FromCircuit {
        sources: from_circuit.map(|s| s.name.clone()).collect(),
    });
    let highest = done.iter().filter_map(|d| Some(d.0?.height));
    let height = highest.fold(0.0, f64::max);
    if let Some((k, _)) = cable.filter(|_| height > CableGeometry::LOW_HEIGHT) {
        out.notes.push(RadiatedNote::HighCable {
            source: radiated.sources[k].name.clone(),
            height,
        });
    }
    if change > SETTLED {
        out.notes.push(RadiatedNote::NotSettled { change });
    }
    let short = schematic.symbols.iter().filter(|s| match &s.data {
        SymbolData::CmChoke(d) => d.permeability.last().is_some_and(|p| p.f < F_MAX),
        _ => false,
    });
    let parts: Vec<String> = short.map(|s| s.name.clone()).collect();
    if !parts.is_empty() {
        out.notes.push(RadiatedNote::PermeabilityRange { parts });
    }
    out.circuit_notes = super::notes(schematic, Some(edges))?;
    out.circuit_notes.extend(linearized);
    // The one above covers it, up to 300 MHz.
    out.circuit_notes
        .retain(|n| !matches!(n, EmissionNote::PermeabilityRange { .. }));
    Ok(out)
}

/// [`analyse_radiated_circuit`] of the own circuit of `project` with its settings
/// (`study.analysis.emc`), or `emc` if given. Without a current from the schematic no circuit is
/// needed.
///
/// Errors: those of [`analyse_radiated_circuit`]; [`CircuitRunError::Settings`] for a current from the
/// schematic in a project without an own circuit.
pub fn analyse_project_radiated(
    project: &crate::Project,
    emc: Option<&EmcSettings>,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<RadiatedAnalysis, CircuitRunError> {
    if let Some(r) = emc.and_then(|e| e.radiated.as_ref()) {
        if r.sources.iter().all(|s| s.circuit.is_none()) {
            return analyse_radiated(r).map_err(invalid);
        }
    }
    let (schematic, emc) = own_circuit(project, emc)?;
    let mut r = analyse_radiated_circuit(schematic, &emc, observer)?;
    let sources = r.setups.iter().flat_map(|s| &s.sources);
    let calculated = sources.into_iter().any(|s| s.calculated.is_some());
    if let crate::Study::Circuit { analysis, .. } = &project.study {
        let controlled = analysis.controller.as_ref().is_some_and(|c| c.enabled);
        if controlled && calculated {
            r.circuit_notes.push(EmissionNote::ControllerIgnored);
        }
    }
    Ok(r)
}

/// Puts a source of 0 V into each line between the artificial network and the converter, whose place the
/// supply cable takes, and returns their names.
fn cut_supply_lines(
    schematic: &Schematic,
    c: &mut jouleon_core::circuit::Circuit,
) -> Result<[String; 2], CircuitRunError> {
    let an = &network(schematic)?.1.name;
    let mut names = [0, 1].map(|k| format!("{}.cable", lisn_line(an, k)));
    for (k, name) in names.iter_mut().enumerate() {
        let own = format!("{}.", lisn_line(an, k));
        let missing = || invalid(format!("{an}: line {} of the network is missing", k + 1));
        let l = format!("{own}L");
        // The inductor of the network runs from the supply to the converter.
        let equipment = c
            .elements
            .iter()
            .find(|e| e.name == l)
            .ok_or_else(missing)?
            .b;
        let start = c.add_node(name);
        for e in c.elements.iter_mut().filter(|e| e.name.starts_with(&own)) {
            for n in [&mut e.a, &mut e.b] {
                if *n == equipment {
                    *n = start;
                }
            }
        }
        c.elements.push(jouleon_core::circuit::Element {
            name: name.clone(),
            a: start,
            b: equipment,
            kind: ElementKind::VoltageSource(Waveform::Dc { value: 0.0 }),
        });
    }
    Ok(names)
}

/// The estimate with the settings of [`analyse_radiated`] and the currents `calculated`, which is empty
/// without a current from the schematic.
fn estimate(
    settings: &RadiatedSettings,
    calculated: &Calculated,
) -> Result<RadiatedAnalysis, String> {
    if settings.sources.is_empty() || settings.setups.is_empty() {
        return Err("the estimate needs a cable or a loop and an antenna distance".into());
    }
    let limits = settings.all_limits()?;
    let mut setups = Vec::with_capacity(settings.setups.len());
    let mut grids = Vec::with_capacity(settings.setups.len());
    let mut jobs = Vec::new();
    for (k, setup) in settings.setups.iter().enumerate() {
        let here: Vec<RadiatedLimit> = limits
            .iter()
            .filter(|l| l.setup == *setup)
            .cloned()
            .collect();
        let mut f = frequencies(POINTS);
        let corners = here.iter().flat_map(lines).flat_map(|(_, l)| &l.points);
        f.extend(corners.map(|p| p.f).filter(|f| (F_MIN..=F_MAX).contains(f)));
        f.sort_by(f64::total_cmp);
        f.dedup();
        let sources = settings.sources.iter().enumerate();
        jobs.extend(
            sources
                .filter(|(_, s)| !too_large(s, setup))
                .map(|(j, s)| (k, j, s)),
        );
        grids.push(f);
        setups.push(SetupResult {
            setup: *setup,
            limits: here,
            sources: Vec::new(),
        });
    }
    if jobs.is_empty() {
        return Err("the loop is too large for every antenna distance".into());
    }
    let results = map_points(
        &jobs,
        threads(),
        |&(k, j, s), _| {
            let current = calculated.get(k).and_then(|x| x[j].as_ref());
            source_result(s, current, &setups[k].setup, &setups[k].limits, &grids[k])
                .map_err(|e| format!("source \"{}\": {e}", s.name))
        },
        &|_| false,
        &mut |_| Control::Continue,
        &mut |_, _, _| Control::Continue,
    )
    .unwrap_or_default();
    for ((k, _, _), result) in jobs.into_iter().zip(results) {
        setups[k].sources.push(result?);
    }
    Ok(RadiatedAnalysis {
        notes: notes(settings, &limits, &setups),
        setups,
        circuit_notes: Vec::new(),
    })
}

/// Whether `source` is a loop that is too large for the distance of `setup`.
fn too_large(source: &RadiatedSource, setup: &AntennaSetup) -> bool {
    matches!(&source.shape, SourceShape::Loop(l) if l.min_distance() > setup.distance)
}

fn source_result(
    source: &RadiatedSource,
    calculated: Option<&CalculatedCurrent>,
    setup: &AntennaSetup,
    limits: &[RadiatedLimit],
    f: &[f64],
) -> Result<SourceResult, jouleon_core::Error> {
    let transfer = match &source.shape {
        SourceShape::Cable(c) => cable_transfer(c, setup, f)?,
        SourceShape::Loop(l) => loop_transfer(l, setup, f)?,
    };
    let field_of = |f: &[f64], level: &[f64]| {
        let field = transfer.field(f, level)?;
        Ok::<_, jouleon_core::Error>(Some(field).filter(|x| !x.f.is_empty()))
    };
    let (field, average_field) = match (calculated, &source.current) {
        (Some(c), _) => (
            field_of(&c.f, &c.readings.quasi_peak)?,
            field_of(&c.f, &c.readings.average)?,
        ),
        (None, Some(c)) => (field_of(&c.f, &c.level)?, None),
        (None, None) => (None, None),
    };
    let (mut allowed, mut margins) = (Vec::new(), Vec::new());
    for limit in limits {
        for (detector, line) in lines(limit) {
            let points = transfer.allowed_current(line)?;
            if !points.is_empty() {
                allowed.push(AllowedResult {
                    limit: limit.id.clone(),
                    name: limit.name.clone(),
                    detector,
                    points,
                });
            }
            let given = &source.current;
            let fits = given.as_ref().map(|c| comparable(c.detector, detector));
            let reading = match detector {
                Detector::Average if calculated.is_some() => &average_field,
                _ => &field,
            };
            if let Some(field) = reading.as_ref().filter(|_| fits != Some(false)) {
                let mut worst = field.margins(line)?;
                worst.truncate(WORST_LINES);
                if !worst.is_empty() {
                    margins.push(RadiatedLimitResult {
                        limit: limit.id.clone(),
                        name: limit.name.clone(),
                        detector,
                        worst,
                    });
                }
            }
        }
    }
    Ok(SourceResult {
        source: source.name.clone(),
        transfer,
        allowed,
        field,
        average_field,
        calculated: calculated.cloned(),
        margins,
    })
}

fn notes(
    settings: &RadiatedSettings,
    limits: &[RadiatedLimit],
    setups: &[SetupResult],
) -> Vec<RadiatedNote> {
    let mut out = vec![RadiatedNote::Estimate];
    let mut results = setups.iter().flat_map(|r| &r.sources);
    if results.any(|s| !s.allowed.is_empty()) {
        out.push(RadiatedNote::Bandwidth);
    }
    let at = |site: Site| settings.setups.iter().any(|s| s.site == site);
    if at(Site::Bench) {
        out.push(RadiatedNote::BenchPlane);
    }
    let cables = |test: &dyn Fn(&RadiatedSource, &Cable) -> bool| -> Vec<String> {
        let named = settings.sources.iter().filter(|s| match &s.shape {
            SourceShape::Cable(c) => test(s, c),
            SourceShape::Loop(_) => false,
        });
        named.map(|s| s.name.clone()).collect()
    };
    let sources = cables(&|_, c| c.far_end.is_none());
    if !sources.is_empty() {
        out.push(RadiatedNote::FarEndUnknown { sources });
    }
    let sources = cables(&|_, c| c.route.is_none());
    if !sources.is_empty() && at(Site::TestSite) {
        out.push(RadiatedNote::RouteUnknown { sources });
    }
    // Longer than a tenth of the wavelength at the highest frequency.
    let sources = cables(&|s, c| s.current.is_some() && c.length > 0.1 * C_0 / F_MAX);
    if !sources.is_empty() {
        out.push(RadiatedNote::LargestCurrent { sources });
    }
    for s in &settings.sources {
        let source = s.name.clone();
        if let SourceShape::Loop(l) = &s.shape {
            if l.f_max() < F_MAX {
                out.push(RadiatedNote::LoopNotSmall {
                    source: source.clone(),
                    f: l.f_max(),
                });
            }
        }
        for setup in settings.setups.iter().filter(|x| too_large(s, x)) {
            out.push(RadiatedNote::LoopTooLarge {
                source: source.clone(),
                distance: setup.distance,
            });
        }
        let Some(c) = &s.current else {
            continue;
        };
        if c.f.iter().any(|f| !(F_MIN..=F_MAX).contains(f)) {
            out.push(RadiatedNote::CurrentRange {
                source: source.clone(),
            });
        }
        let compared = setups
            .iter()
            .flat_map(|r| r.sources.iter().filter(|x| x.source == s.name))
            .flat_map(|x| &x.margins);
        if compared
            .into_iter()
            .any(|m| shows_more(c.detector, m.detector))
        {
            out.push(RadiatedNote::DetectorAbove { source });
        }
    }
    for l in limits {
        if !settings.setups.contains(&l.setup) {
            out.push(RadiatedNote::LimitElsewhere {
                limit: l.name.clone(),
                distance: l.setup.distance,
                site: l.setup.site,
            });
        }
    }
    out
}

/// The curve of a file ([`super::read_current`]) as the current of a source. Of the points outside [`F_MIN`] to
/// [`F_MAX`] only the nearest one on each side is kept: the current runs straight from it into the range.
/// The detector follows from the title of the column ("QP", "quasi-peak", "AV", "AVG", "average", "Mittelwert");
/// any other title is taken as a peak reading.
///
/// Errors (text for the user): a curve that does not reach the range, too many points.
pub fn current_from_curve(curve: &MeasuredCurve) -> Result<CurrentCurve, String> {
    let from = curve.f.partition_point(|&f| f < F_MIN);
    let to = curve.f.partition_point(|&f| f <= F_MAX);
    if from == curve.f.len() || to == 0 {
        return Err(format!(
            "the file has no value between {:.0} MHz and {:.0} MHz",
            F_MIN / 1e6,
            F_MAX / 1e6
        ));
    }
    let kept = from.saturating_sub(1)..(to + 1).min(curve.f.len());
    if kept.len() > MAX_CURRENT_POINTS {
        return Err(format!(
            "the file has more than {MAX_CURRENT_POINTS} points"
        ));
    }
    let title = curve.name.to_lowercase();
    let word = |of: &[&str]| {
        title
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| of.contains(&w))
    };
    let detector = if word(&["qp", "quasi", "quasipeak"]) {
        CurrentDetector::QuasiPeak
    } else if word(&["av", "avg", "average", "mittelwert"]) {
        CurrentDetector::Average
    } else {
        CurrentDetector::Peak
    };
    Ok(CurrentCurve {
        detector,
        f: curve.f[kept.clone()].to_vec(),
        level: curve.level[kept].to_vec(),
    })
}
