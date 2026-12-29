//! The filter between the artificial network and the converter: which parts belong to it, its
//! insertion loss and its output impedance ([`jouleon_core::emc::insertion_loss`],
//! [`jouleon_core::emc::output_impedance`]).

use jouleon_core::circuit::{log_frequencies, Circuit, Control, ElementKind, NodeId};
use jouleon_core::emc::{
    insertion_loss, output_impedance, FilterPorts, FilterTerminations, InsertionLoss,
    OutputImpedance, SeriesImpedance,
};
use serde::{Deserialize, Serialize};

use super::{
    choke_notes, common_frequency, emission_circuit, linearize, network, settings, EmissionNote,
    SupplyPower,
};
use crate::circuit::CircuitRunError;
use crate::schematic::{Schematic, SchematicNetlist, Symbol, SymbolData};

/// Lowest frequency of the insertion loss in Hz: the resonances of a filter are often below the
/// range of the limits.
const F_MIN: f64 = 1e3;

/// Lowest frequency of the output impedance in Hz. It starts at a tenth of the lowest possible
/// resonance of the parts, but not above [`F_MIN`] and not below this value.
const F_LOWEST: f64 = 0.01;

/// Highest frequency of the curves in Hz.
const F_MAX: f64 = 30e6;

/// Points of a curve (count).
const POINTS: usize = 301;

/// Usual reserve in dB between the output impedance of the filter and the input impedance of the
/// converter ([`jouleon_core::emc::OutputImpedance::stability_margin`]).
pub const STABILITY_RESERVE: f64 = 6.0;

/// The filter of the EMC analysis (`study.analysis.emc.filter`, since project format version 17).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterSettings {
    /// Names of the nets on the converter side of the filter, line 1 and line 2: net labels, `n1`,
    /// `n2`, … for nets without one, or `0` for the ground.
    pub converter: [String; 2],
    /// Names of the parts of the filter. Empty: every resistor, inductor, capacitor and common-mode
    /// choke between the artificial network and the nets `converter`, with the capacitors from
    /// there to the reference.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// Impedances on both sides for the insertion loss.
    #[serde(default = "data_sheet")]
    pub terminations: FilterTerminations,
    /// Impedance of the supply for the output impedance of the filter; 0 Ω as default.
    #[serde(default = "short")]
    pub supply: SeriesImpedance,
}

fn data_sheet() -> FilterTerminations {
    FilterTerminations::DATA_SHEET
}

fn short() -> SeriesImpedance {
    SeriesImpedance::resistive(0.0)
}

impl FilterSettings {
    /// All parts between the artificial network and the nets `converter`, 50 Ω on both sides, a
    /// supply without an impedance.
    pub fn new(converter: [String; 2]) -> Self {
        Self {
            converter,
            parts: Vec::new(),
            terminations: data_sheet(),
            supply: short(),
        }
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let [a, b] = &self.converter;
        if a.trim().is_empty() || b.trim().is_empty() || a == b {
            return Err("emc.filter.converter: needs the names of two nets".into());
        }
        let t = &self.terminations;
        for z in [
            &t.source_cm,
            &t.load_cm,
            &t.source_dm,
            &t.load_dm,
            &self.supply,
        ] {
            z.validate().map_err(|e| format!("emc.filter: {e}"))?;
        }
        Ok(())
    }
}

/// Result of [`analyse_filter`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterAnalysis {
    /// Names of the parts that were taken as the filter.
    pub parts: Vec<String>,
    /// Capacitors and damping branches between the lines on the converter side that are not part of
    /// the filter. They act on the output impedance.
    pub link: Vec<String>,
    /// Insertion loss, 1 kHz to 30 MHz.
    pub loss: InsertionLoss,
    /// Output impedance at the converter, with the capacitors `link`, up to 30 MHz. It starts at 1 kHz,
    /// or lower if a resonance with the capacitors `link` can lie below.
    pub impedance: OutputImpedance,
    /// Distance in dB between the input resistance V²/P of the converter and the largest output
    /// impedance up to half the switching frequency; `None` without an operating point. Above, the
    /// control does not hold the power constant and the averaged model does not apply (R. W. Erickson,
    /// D. Maksimović, *Fundamentals of Power Electronics*, 3rd ed., 2020, ch. 17). Below [`STABILITY_RESERVE`] the filter can
    /// make the control of the converter oscillate.
    pub stability_margin: Option<f64>,
    /// What to know about the permeability curves of the chokes in the filter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<EmissionNote>,
}

/// The filter in a schematic.
pub(super) struct Selection {
    /// Indices of the symbols of the filter.
    pub parts: Vec<usize>,
    /// Indices of further capacitors and damping branches between the lines on the converter side.
    pub link: Vec<usize>,
    /// Its ports.
    pub ports: FilterPorts,
}

fn is_passive(s: &Symbol) -> bool {
    matches!(
        s.data,
        SymbolData::Resistor { .. }
            | SymbolData::Inductor { .. }
            | SymbolData::Capacitor { .. }
            | SymbolData::CmChoke(_)
    )
}

/// Node of the net `name`.
pub(super) fn net(c: &Circuit, name: &str) -> Result<NodeId, CircuitRunError> {
    if name == "0" || name.eq_ignore_ascii_case("gnd") {
        return Ok(NodeId::GROUND);
    }
    c.node(name)
        .ok_or_else(|| settings(format!("the schematic has no net \"{name}\"")))
}

/// The parts of the filter `f` in `schematic` with the netlist `n`.
pub(super) fn select(
    schematic: &Schematic,
    n: &SchematicNetlist,
    f: &FilterSettings,
) -> Result<Selection, CircuitRunError> {
    let (lisn, _) = network(schematic)?;
    let pin = |k: usize| {
        n.symbol_nodes[lisn][k].ok_or_else(|| settings("the artificial network is not connected"))
    };
    let ports = FilterPorts {
        line: [pin(2)?, pin(3)?],
        converter: [
            net(&n.circuit, &f.converter[0])?,
            net(&n.circuit, &f.converter[1])?,
        ],
        reference: pin(4)?,
    };
    let nodes = |k: usize| n.symbol_nodes[k].iter().copied().flatten();
    let symbols = &schematic.symbols;
    let parts = if f.parts.is_empty() {
        // Every net that the lines reach through passive parts, up to the converter.
        let ends = [ports.converter[0], ports.converter[1], ports.reference];
        let mut inside: Vec<NodeId> = ports
            .line
            .into_iter()
            .filter(|n| !ends.contains(n))
            .collect();
        let mut at = 0;
        while at < inside.len() {
            for k in (0..symbols.len()).filter(|&k| is_passive(&symbols[k])) {
                if nodes(k).any(|n| n == inside[at]) {
                    let new: Vec<NodeId> = nodes(k)
                        .filter(|n| !ends.contains(n) && !inside.contains(n))
                        .collect();
                    inside.extend(new);
                }
            }
            at += 1;
        }
        let known = |n: NodeId| ends.contains(&n) || inside.contains(&n);
        (0..symbols.len())
            .filter(|&k| is_passive(&symbols[k]))
            .filter(|&k| nodes(k).all(known) && !nodes(k).all(|n| ports.converter.contains(&n)))
            .collect::<Vec<_>>()
    } else {
        f.parts
            .iter()
            .map(|name| {
                symbols
                    .iter()
                    .position(|s| s.name == *name && is_passive(s))
                    .ok_or_else(|| {
                        settings(format!(
                            "the filter has no resistor, inductor, capacitor or choke \"{name}\""
                        ))
                    })
            })
            .collect::<Result<_, _>>()?
    };
    if parts.is_empty() {
        return Err(settings(format!(
            "there is no filter between the artificial network and the nets {} and {}",
            f.converter[0], f.converter[1]
        )));
    }
    let link = across(schematic, n, ports.converter, &parts);
    Ok(Selection { parts, link, ports })
}

/// The passive parts that connect the nets `ends` and nothing else, without those of `known`: a
/// capacitor, or a damping branch of a resistor and a capacitor.
fn across(
    schematic: &Schematic,
    n: &SchematicNetlist,
    ends: [NodeId; 2],
    known: &[usize],
) -> Vec<usize> {
    let symbols = &schematic.symbols;
    let nodes = |k: usize| n.symbol_nodes[k].iter().copied().flatten();
    let is_part = |k: &usize| symbols[*k].kind().is_element();
    let mut out: Vec<usize> = Vec::new();
    for start in 0..symbols.len() {
        if out.contains(&start) || !nodes(start).any(|n| ends.contains(&n)) {
            continue;
        }
        // Everything that hangs together without the two nets.
        let mut group = vec![start];
        let mut at = 0;
        while at < group.len() {
            for node in nodes(group[at]).filter(|n| !ends.contains(n)) {
                for k in (0..symbols.len()).filter(is_part) {
                    if !group.contains(&k) && nodes(k).any(|m| m == node) {
                        group.push(k);
                    }
                }
            }
            at += 1;
        }
        let both = ends
            .iter()
            .all(|e| group.iter().any(|&k| nodes(k).any(|n| n == *e)));
        // A resistor or inductor alone would carry the direct current: that is a load.
        let blocks = group
            .iter()
            .any(|&k| matches!(symbols[k].data, SymbolData::Capacitor { .. }));
        let passive = |k: &usize| is_passive(&symbols[*k]) && !known.contains(k);
        if both && blocks && group.iter().all(passive) {
            out.extend(group);
        }
    }
    out.sort_unstable();
    out
}

/// Frequencies in Hz of the output impedance of `c`: `above` (from [`F_MIN`]), and points of the same
/// density below it down to a tenth of 1/(2π·√(ΣL·ΣC)). No resonance of the parts is lower: neither
/// the inductance of a loop nor the capacitance at it can be larger than the sum of all.
fn impedance_frequencies(
    c: &Circuit,
    supply: &SeriesImpedance,
    above: &[f64],
) -> jouleon_core::Result<Vec<f64>> {
    let (mut l, mut farad) = (supply.l, 0.0);
    for e in &c.elements {
        match e.kind {
            ElementKind::Inductor { l: x, .. } => l += x,
            // Two windings in series aiding have the inductance 4·L_m.
            ElementKind::Transformer { l_m, l_leak, .. } => l += 4.0 * l_m + l_leak,
            ElementKind::Winding { l_leak, .. } => l += l_leak,
            ElementKind::Capacitor { c, .. } => farad += c,
            _ => {}
        }
    }
    let lowest = 0.1 / (2.0 * std::f64::consts::PI * (l * farad).sqrt());
    if lowest >= F_MIN {
        return Ok(above.to_vec());
    }
    let from = lowest.max(F_LOWEST);
    let density = (POINTS - 1) as f64 / (F_MAX / F_MIN).log10();
    let n = ((F_MIN / from).log10() * density).ceil() as usize;
    let mut f = log_frequencies(from, F_MIN, n.max(1) + 1)?;
    f.pop();
    f.extend_from_slice(above);
    Ok(f)
}

/// Insertion loss and output impedance of the filter `f` in `schematic`, with the parasitics of its
/// parts, and for the operating point `supply` of the converter its distance to an oscillation.
///
/// Errors: [`CircuitRunError::Schematic`] for an invalid schematic, [`CircuitRunError::Settings`]
/// without an artificial network or a filter, or for unknown names; [`CircuitRunError::Solver`]
/// from `jouleon-core`.
pub fn analyse_filter(
    schematic: &Schematic,
    f: &FilterSettings,
    supply: Option<SupplyPower>,
) -> Result<FilterAnalysis, CircuitRunError> {
    f.validate().map_err(settings)?;
    let n = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let s = select(schematic, &n, f)?;
    // The nodes of the schematic keep their numbers.
    let mut e = emission_circuit(schematic)?;
    let symbols = s.parts.iter().chain(&s.link);
    let mut constant = symbols.map(|&k| schematic.symbols[k].data.characteristic());
    let mut linearized = None;
    if constant.any(|c| !matches!(c, Ok(None))) {
        linearized = linearize(&mut e.circuit, &mut |_| Control::Continue)?;
    }
    let names = |list: &[usize]| -> Vec<String> {
        list.iter()
            .map(|&k| schematic.symbols[k].name.clone())
            .collect()
    };
    let (parts, link) = (names(&s.parts), names(&s.link));
    let circuit = |of: &[&[String]]| {
        let mut c = e.circuit.clone();
        let belongs = |name: &str| {
            of.iter().flat_map(|l| l.iter()).any(|p| {
                name.strip_prefix(p.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
        };
        c.elements.retain(|x| belongs(&x.name));
        for x in &mut c.elements {
            if let Some(l) = e.stray.iter().find(|l| l.element == x.name) {
                x.kind = ElementKind::Inductor { l: l.l, i0: 0.0 };
            }
        }
        c
    };
    let calc = CircuitRunError::Solver;
    let freq = log_frequencies(F_MIN, F_MAX, POINTS).map_err(calc)?;
    let loss =
        insertion_loss(&circuit(&[&parts]), s.ports, &f.terminations, &freq).map_err(calc)?;
    let all = circuit(&[&parts, &link]);
    let freq = impedance_frequencies(&all, &f.supply, &freq).map_err(calc)?;
    let impedance = output_impedance(&all, s.ports, &f.supply, &freq).map_err(calc)?;
    let f_top = common_frequency(&n.circuit).map_or(F_MAX, |f| (0.5 * f).max(2.0 * F_MIN));
    let points = impedance.f.partition_point(|f| *f <= f_top);
    let controlled = OutputImpedance {
        f: impedance.f[..points].to_vec(),
        z: impedance.z[..points].to_vec(),
        maxima: (impedance.maxima.iter().copied())
            .filter(|m| m.f <= f_top)
            .collect(),
    };
    let stability_margin = supply
        .filter(|s| s.v != 0.0 && s.p > 0.0)
        .map(|s| controlled.stability_margin(s.v.abs(), s.p))
        .transpose()
        .map_err(calc)?;
    let mut notes = choke_notes(schematic, |s| parts.contains(&s.name))?;
    notes.extend(linearized);
    Ok(FilterAnalysis {
        parts,
        link,
        loss,
        impedance,
        stability_margin,
        notes,
    })
}
