//! Estimate of the radiated emission: cables and loops of the converter, antenna setups, limits.
//!
//! [`analyse_radiated`] calls `jouleon_core::emc::radiated` for every [`RadiatedSource`] at every
//! antenna setup: the current that the source may carry up to a limit, and with a given current the field
//! strength. It needs no schematic. The settings are inputs of the project file
//! (`study.analysis.emc.radiated`, since format version 18).
//!
//! This module maps data; the calculation is in `jouleon-core`. It never says that a limit is met.

use jouleon_core::emc::radiated::{
    cable_transfer, frequencies, loop_transfer, AllowedCurrent, AntennaSetup, Cable, FieldMargin,
    FieldStrength, Loop, Site, Transfer, C_0, F_MAX, F_MIN,
};
use jouleon_core::emc::LimitLine;
use jouleon_library::{find_radiated_limit, RadiatedLimit};
use serde::{Deserialize, Serialize};

use super::{Detector, MeasuredCurve, WORST_LINES};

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
    /// Levels in dBµA (RMS): the total current of all conductors of the cable, the largest along it.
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
        for s in &self.setups {
            s.validate().map_err(|e| e.to_string())?;
        }
        for l in &self.own_limits {
            l.validate().map_err(|e| format!("own limit: {e}"))?;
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
    /// The current was read with a detector that shows more than that of a limit line.
    DetectorAbove {
        /// Name of the source.
        source: String,
    },
    /// This limit belongs to a distance that is not calculated.
    LimitElsewhere {
        /// Name of the limit.
        limit: String,
        /// Its distance in m.
        distance: f64,
    },
}

impl std::fmt::Display for RadiatedNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Estimate => write!(
                f,
                "estimate for straight cables and small loops alone: enclosure, shields, heat sinks, bends, \
                 other cables, the size of the antenna and the reflections of a chamber are missing; the \
                 real level can be 10 dB or more away in both directions"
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
            Self::DetectorAbove { source } => write!(
                f,
                "{source}: the current was read with a detector that shows more than that of a limit \
                 line, so the real distance to this line can be larger"
            ),
            Self::LimitElsewhere { limit, distance } => write!(
                f,
                "{limit} belongs to a distance of {distance} m that is not calculated; a limit is not converted \
                 to another distance"
            ),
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

/// One source at one antenna setup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceResult {
    /// Name of the source.
    pub source: String,
    /// Field strength per current.
    pub transfer: Transfer,
    /// Allowed current for every limit line of this distance.
    pub allowed: Vec<AllowedResult>,
    /// Field strength of the given current; `None` without a current in the range.
    pub field: Option<FieldStrength>,
    /// Field strength against every limit line that the detector of the current can be compared
    /// with.
    pub margins: Vec<RadiatedLimitResult>,
}

/// All sources at one antenna setup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetupResult {
    /// Distance and kind of the site.
    pub setup: AntennaSetup,
    /// The limits of this distance.
    pub limits: Vec<RadiatedLimit>,
    /// The sources, each for itself: their fields are not added.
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

/// Estimates the radiated emission of every source at every antenna setup.
///
/// Errors (text for the user): settings that are not valid ([`RadiatedSettings::validate`]), no source or
/// setup, an unknown limit, a loop that is too large.
pub fn analyse_radiated(settings: &RadiatedSettings) -> Result<RadiatedAnalysis, String> {
    settings.validate()?;
    if settings.sources.is_empty() || settings.setups.is_empty() {
        return Err("the estimate needs a cable or a loop and an antenna distance".into());
    }
    let limits = settings.all_limits()?;
    let mut setups = Vec::with_capacity(settings.setups.len());
    for setup in &settings.setups {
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
        let sources = settings
            .sources
            .iter()
            .map(|s| {
                source_result(s, setup, &here, &f)
                    .map_err(|e| format!("source \"{}\": {e}", s.name))
            })
            .collect::<Result<_, _>>()?;
        setups.push(SetupResult {
            setup: *setup,
            limits: here,
            sources,
        });
    }
    Ok(RadiatedAnalysis {
        notes: notes(settings, &limits, &setups),
        setups,
    })
}

fn source_result(
    source: &RadiatedSource,
    setup: &AntennaSetup,
    limits: &[RadiatedLimit],
    f: &[f64],
) -> Result<SourceResult, jouleon_core::Error> {
    let transfer = match &source.shape {
        SourceShape::Cable(c) => cable_transfer(c, setup, f)?,
        SourceShape::Loop(l) => loop_transfer(l, setup, f)?,
    };
    let field = match &source.current {
        Some(c) => Some(transfer.field(&c.f, &c.level)?).filter(|x| !x.f.is_empty()),
        None => None,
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
            let (Some(field), Some(c)) = (&field, &source.current) else {
                continue;
            };
            if comparable(c.detector, detector) {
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
        margins,
    })
}

fn notes(
    settings: &RadiatedSettings,
    limits: &[RadiatedLimit],
    setups: &[SetupResult],
) -> Vec<RadiatedNote> {
    let mut out = vec![RadiatedNote::Estimate];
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
            });
        }
    }
    out
}

/// The curve of a file ([`super::read_current`]) as the current of a source. Points outside
/// [`F_MIN`] to [`F_MAX`] are left out.
///
/// Errors (text for the user): no point in the range, too many points.
pub fn current_from_curve(
    curve: &MeasuredCurve,
    detector: CurrentDetector,
) -> Result<CurrentCurve, String> {
    let inside = |(f, _): &(&f64, &f64)| (F_MIN..=F_MAX).contains(*f);
    let points = curve.f.iter().zip(&curve.level).filter(inside);
    let (f, level): (Vec<f64>, Vec<f64>) = points.map(|(&f, &l)| (f, l)).unzip();
    if f.is_empty() {
        return Err(format!(
            "the file has no value between {:.0} MHz and {:.0} MHz",
            F_MIN / 1e6,
            F_MAX / 1e6
        ));
    }
    if f.len() > MAX_CURRENT_POINTS {
        return Err(format!(
            "the file has more than {MAX_CURRENT_POINTS} points"
        ));
    }
    Ok(CurrentCurve { detector, f, level })
}
