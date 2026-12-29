//! Losses and temperatures of the passive parts of an own circuit: inductors, common-mode chokes
//! and capacitors, e.g. those of an EMC filter (since format version 17).
//!
//! A drawn inductor is ideal, and a drawn capacitor has no series resistance. [`PassivePart`] holds
//! what their losses need. The losses follow from the simulated currents and do not act back on the
//! circuit, like those of the inductor of a converter study. Only the winding resistance of a choke
//! is part of the circuit: [`PassiveLoss::in_circuit`] says how much of the loss the simulation
//! already contains, so that a power balance does not count it twice. The circuit of the EMC
//! analysis contains more: the core loss of a choke and the drawn series resistance of a capacitor.
//!
//! This module maps data. The formulas are in `jouleon-core`:
//! `InductorParams::losses_from_current_waveform_coupled`, `CommonModeChoke::losses` and
//! `passives::esr_loss`.

use jouleon_core::circuit::ReactiveCurve;
use jouleon_core::coupling::solve_junction_temperature;
use jouleon_core::losses::{periodic_current_spectrum, LossWarning};
use jouleon_core::passives::esr_loss;
use serde::{Deserialize, Serialize};

use crate::circuit::CircuitRunError;
use crate::evaluate::{
    inductor_b_sat_at, inductor_fit_range, inductor_params, inductor_saturation_warnings,
    winding_resistance,
};
use crate::inductor::{Inductor, ThermalReference, Winding};
use crate::schematic::{Schematic, Symbol, SymbolData};

/// Harmonics of the current that are listed for the winding and core losses (count), and the same
/// per switching period if a period of the circuit holds several of them.
const HARMONICS: usize = 100;

/// Most harmonics of a current (count).
const MAX_HARMONICS: usize = 5000;

/// Part of the saturation flux density from which a core counts as close to saturation
/// (dimensionless; choice). Data sheets give B_sat at one temperature, and that of a ferrite falls by
/// about a quarter from 25 °C to 100 °C.
pub const NEAR_SATURATION: f64 = 0.8;

/// Tolerance of the temperature of a choke in K.
const T_TOL: f64 = 1e-4;

/// Data for the losses of one passive part of the schematic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassivePart {
    /// Name of the symbol.
    pub symbol: String,
    /// The data for its kind.
    #[serde(flatten)]
    pub data: PassiveData,
}

/// Data of a [`PassivePart`], with the kind of symbol as `"type"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PassiveData {
    /// Inductor symbol: core, winding and thermal path as for the inductor of a converter study.
    /// Its inductance is that of the symbol (`l` is not used), its thermal reference the ambient.
    Inductor(Box<Inductor>),
    /// Common-mode choke symbol. The core loss follows from its permeability curve.
    Choke {
        /// Resistance of each winding over frequency and temperature; `None`: the constant
        /// resistance of the symbol.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        winding: Option<Winding>,
        /// Thermal resistance from the choke to the ambient in K/W (finite, ≥ 0).
        r_th: f64,
    },
    /// Capacitor symbol.
    Capacitor {
        /// Equivalent series resistance in Ω (finite, ≥ 0) at the frequency of the ripple current.
        /// It does not act in the simulation.
        esr: f64,
        /// Thermal resistance from the capacitor to the ambient in K/W (finite, ≥ 0).
        r_th: f64,
    },
}

impl PassivePart {
    /// Structural check: a name and finite numbers. Whether the symbol exists is checked when the
    /// circuit runs.
    pub(crate) fn validate(&self) -> Result<(), String> {
        let at = |m: String| format!("passives \"{}\": {m}", self.symbol);
        if self.symbol.trim().is_empty() {
            return Err("passives: a symbol name is blank".into());
        }
        let number = |name: &str, x: f64| {
            if x.is_finite() && x >= 0.0 {
                Ok(())
            } else {
                Err(at(format!("{name} = {x} must be finite and >= 0")))
            }
        };
        match &self.data {
            PassiveData::Inductor(l) => l.validate().map_err(|e| at(e.to_string())),
            PassiveData::Choke { winding, r_th } => {
                if let Some(w) = winding {
                    number("winding.r_dc_20", w.r_dc_20)?;
                }
                number("r_th", *r_th)
            }
            PassiveData::Capacitor { esr, r_th } => {
                number("esr", *esr)?;
                number("r_th", *r_th)
            }
        }
    }
}

/// Losses of one passive part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassiveLoss {
    /// Name of the symbol.
    pub symbol: String,
    /// Winding loss in W (both windings of a choke).
    pub winding: f64,
    /// Core loss in W.
    pub core: f64,
    /// Loss in the series resistance of a capacitor in W.
    pub esr: f64,
    /// Part of the total in W that the simulated circuit already contains.
    pub in_circuit: f64,
    /// RMS current in A; that of the more loaded winding of a choke.
    pub i_rms: f64,
    /// Temperature in °C; `None` without a thermal resistance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<f64>,
    /// Largest flux density in T; `None` without a core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b_max: Option<f64>,
    /// Saturation flux density of the core in T, if it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b_sat: Option<f64>,
    /// Validity warnings, text: [`crate::loss_warning_message`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<LossWarning>,
}

impl PassiveLoss {
    /// Total loss in W.
    pub fn total(&self) -> f64 {
        self.winding + self.core + self.esr
    }

    /// True if the flux density is at least [`NEAR_SATURATION`] of the saturation flux density.
    pub fn nearly_saturates(&self) -> bool {
        matches!((self.b_max, self.b_sat), (Some(b), Some(s)) if b >= NEAR_SATURATION * s)
    }

    /// True if the flux density is above the saturation flux density.
    pub fn saturates(&self) -> bool {
        matches!((self.b_max, self.b_sat), (Some(b), Some(s)) if b > s)
    }
}

/// Currents of one period of a circuit.
pub(crate) struct PeriodCurrents {
    /// Times in s, ascending; a repeated time is a jump.
    pub t: Vec<f64>,
    /// Element name and its current in A at the times.
    pub currents: Vec<(String, Vec<f64>)>,
    /// Highest switching frequency in Hz; 0 if nothing switches.
    pub f_sw: f64,
}

impl PeriodCurrents {
    fn of(&self, name: &str) -> Result<&[f64], CircuitRunError> {
        self.currents
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, i)| i.as_slice())
            .ok_or_else(|| setup(format!("{name}: the run has no current of this part")))
    }

    fn harmonics(&self) -> usize {
        let period = self.t.last().unwrap_or(&0.0) - self.t.first().unwrap_or(&0.0);
        let per_switching = (self.f_sw * period).clamp(1.0, MAX_HARMONICS as f64);
        ((per_switching * HARMONICS as f64) as usize).clamp(HARMONICS, MAX_HARMONICS)
    }
}

fn setup(m: String) -> CircuitRunError {
    CircuitRunError::Setup(m)
}

fn find<'a>(schematic: &'a Schematic, part: &PassivePart) -> Result<&'a Symbol, CircuitRunError> {
    let s = schematic
        .symbols
        .iter()
        .find(|s| s.name == part.symbol && s.kind().is_element())
        .ok_or_else(|| setup(format!("passives: no part named \"{}\"", part.symbol)))?;
    let fits = matches!(
        (&s.data, &part.data),
        (SymbolData::Inductor { .. }, PassiveData::Inductor(_))
            | (SymbolData::CmChoke(_), PassiveData::Choke { .. })
            | (SymbolData::Capacitor { .. }, PassiveData::Capacitor { .. })
    );
    if fits {
        Ok(s)
    } else {
        Err(setup(format!(
            "passives: the data of \"{}\" are for another kind of part",
            part.symbol
        )))
    }
}

/// Names of the elements whose currents [`passive_losses`] needs. Every choke is evaluated, also
/// one without an entry in `parts`.
pub(crate) fn needed_currents(
    schematic: &Schematic,
    parts: &[PassivePart],
) -> Result<Vec<String>, CircuitRunError> {
    let mut out = Vec::new();
    for p in parts {
        let s = find(schematic, p)?;
        if !matches!(s.data, SymbolData::CmChoke(_)) && !out.contains(&s.name) {
            out.push(s.name.clone());
        }
    }
    for s in &schematic.symbols {
        if matches!(s.data, SymbolData::CmChoke(_)) {
            out.extend([s.name.clone(), format!("{}.2", s.name)]);
        }
    }
    Ok(out)
}

/// Losses of `parts` and of every choke of `schematic` for the currents `x` of one period and the
/// ambient temperature `t_ambient` in °C, in the order of the symbols.
pub(crate) fn passive_losses(
    schematic: &Schematic,
    parts: &[PassivePart],
    t_ambient: f64,
    x: &PeriodCurrents,
) -> Result<Vec<PassiveLoss>, CircuitRunError> {
    for p in parts {
        find(schematic, p)?;
    }
    let mut out = Vec::new();
    for s in &schematic.symbols {
        let data = parts.iter().find(|p| p.symbol == s.name).map(|p| &p.data);
        let r = match (&s.data, data) {
            (SymbolData::Inductor { l, .. }, Some(PassiveData::Inductor(part))) => {
                let flux = s.data.characteristic().map_err(CircuitRunError::Solver)?;
                inductor((*l, flux.as_ref()), part, t_ambient, x.of(&s.name)?, x)
            }
            (SymbolData::Capacitor { .. }, Some(PassiveData::Capacitor { esr, r_th })) => {
                capacitor(*esr, *r_th, t_ambient, x.of(&s.name)?, x)
            }
            (SymbolData::CmChoke(d), data) if s.kind().is_element() => {
                let i = [x.of(&s.name)?, x.of(&format!("{}.2", s.name))?];
                choke(d, data, t_ambient, i, x)
            }
            _ => continue,
        };
        let mut r = r.map_err(|e| match e {
            CircuitRunError::Setup(m) => setup(format!("{}: {m}", s.label())),
            e => e,
        })?;
        r.symbol.clone_from(&s.name);
        out.push(r);
    }
    Ok(out)
}

fn empty() -> PassiveLoss {
    PassiveLoss {
        symbol: String::new(),
        winding: 0.0,
        core: 0.0,
        esr: 0.0,
        in_circuit: 0.0,
        i_rms: 0.0,
        t: None,
        b_max: None,
        b_sat: None,
        warnings: Vec::new(),
    }
}

/// `l`: inductance in H, and the flux linkage of a saturating inductor, which then replaces it.
fn inductor(
    (l, flux): (f64, Option<&ReactiveCurve>),
    part: &Inductor,
    t_ambient: f64,
    i: &[f64],
    x: &PeriodCurrents,
) -> Result<PassiveLoss, CircuitRunError> {
    let io = |e: crate::IoError| match e {
        crate::IoError::Calculation(e) => CircuitRunError::Solver(e),
        e => setup(e.to_string()),
    };
    if part.thermal.reference == ThermalReference::Heatsink {
        return Err(setup(
            "the thermal reference of a passive part is the ambient".into(),
        ));
    }
    let fit = inductor_fit_range(part).map_err(io)?;
    let params = inductor_params(part).map_err(io)?;
    let (r_th, n, fit) = (part.thermal.r_th, x.harmonics(), fit.as_ref());
    let r = match flux {
        None => params.losses_from_current_waveform_coupled(l, &x.t, i, r_th, t_ambient, n, fit),
        Some(flux) => {
            params.losses_from_saturating_waveform_coupled(flux, &x.t, i, r_th, t_ambient, n, fit)
        }
    }
    .map_err(CircuitRunError::Solver)?;
    let mut warnings = r.losses.warnings.clone();
    warnings.extend(inductor_saturation_warnings(part, r.losses.b_max, r.t_winding).map_err(io)?);
    Ok(PassiveLoss {
        winding: r.losses.losses.p_winding,
        core: r.losses.losses.p_core,
        i_rms: r.losses.i_rms,
        t: Some(r.t_winding),
        b_max: Some(r.losses.b_max),
        b_sat: inductor_b_sat_at(part, r.t_winding).map_err(io)?,
        warnings,
        ..empty()
    })
}

fn capacitor(
    esr: f64,
    r_th: f64,
    t_ambient: f64,
    i: &[f64],
    x: &PeriodCurrents,
) -> Result<PassiveLoss, CircuitRunError> {
    let i_rms = periodic_current_spectrum(&x.t, i, 1)
        .map_err(CircuitRunError::Solver)?
        .i_rms_total();
    let p = esr_loss(i_rms, esr).map_err(CircuitRunError::Solver)?;
    let t = solve_junction_temperature(|_| p, r_th, t_ambient, T_TOL, 10)
        .map_err(CircuitRunError::Solver)?;
    Ok(PassiveLoss {
        esr: p,
        i_rms,
        t: Some(t.t_j),
        ..empty()
    })
}

fn choke(
    d: &crate::schematic::ChokeData,
    data: Option<&PassiveData>,
    t_ambient: f64,
    i: [&[f64]; 2],
    x: &PeriodCurrents,
) -> Result<PassiveLoss, CircuitRunError> {
    let solver = CircuitRunError::Solver;
    let c = d.choke(0.0);
    let n = x.harmonics();
    let losses = |w| c.losses(&x.t, i[0], i[1], n, w);
    let drawn = losses(None).map_err(solver)?;
    let (r, t) = match data {
        Some(PassiveData::Choke { winding, r_th }) => {
            let w = winding
                .as_ref()
                .map(winding_resistance)
                .transpose()
                .map_err(|e| setup(e.to_string()))?;
            let at = |t: f64| losses(w.as_ref().map(|w| (w, t)));
            // The first call reports invalid values.
            at(t_ambient).map_err(solver)?;
            let loss = |t| at(t).map_or(f64::NAN, |p| p.total());
            let s =
                solve_junction_temperature(loss, *r_th, t_ambient, T_TOL, 500).map_err(solver)?;
            (at(s.t_j).map_err(solver)?, Some(s.t_j))
        }
        _ => (drawn, None),
    };
    let mut i_rms = 0.0f64;
    for i in i {
        let s = periodic_current_spectrum(&x.t, i, 1).map_err(solver)?;
        i_rms = i_rms.max(s.i_rms_total());
    }
    let mut b_max = None;
    if let Some(k) = &d.core {
        let mut b = 0.0f64;
        for (a, c2) in i[0].iter().zip(i[1]) {
            let [b1, b2] = c.flux_density([*a, *c2], k.turns, k.a_e).map_err(solver)?;
            b = b.max(b1.abs()).max(b2.abs());
        }
        b_max = Some(b);
    }
    Ok(PassiveLoss {
        winding: r.p_winding,
        core: r.p_core,
        in_circuit: drawn.p_winding,
        i_rms,
        t,
        b_max,
        b_sat: d.core.map(|k| k.b_sat),
        ..empty()
    })
}
