//! The filter inductor of a project (buck since format version 5, half bridge, boost, full bridge
//! and push-pull since version 15): core, winding and thermal path.
//!
//! These types store inputs only. [`crate::evaluate`] maps them to
//! `jouleon_core::losses::InductorParams` (an F_R(f) given as a field-solver template is
//! re-computed with `jouleon_fem2d::templates::rac_sweep` on every evaluation) and calls
//! `jouleon_core::topology::BuckOperatingPoint::inductor_losses_coupled`; every loss and
//! temperature formula lives in `jouleon-core` / `jouleon-fem2d`.

use jouleon_core::losses::{
    AcFactorTable, BsatPoint, Conductor, DowellWinding, PermeabilityBias, SteinmetzFitRange,
    SteinmetzParams, SteinmetzTemperature,
};
use serde::{Deserialize, Serialize};

use crate::IoError;

/// Filter inductor of a study: the output inductor of buck, half bridge, full bridge and
/// push-pull, the input inductor of the boost.
///
/// Its inductance and current follow from the operating point and its ripple `i_ripple`
/// ([`crate::study_inductor_waveform`]), the flux swing from L, the current, N and A_e.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inductor {
    /// Inductance in H (finite, > 0), optional and informational: the loss model takes the
    /// ripple from the operating point's `i_ripple` and the flux swing from the voltages, and
    /// the switching / shooting templates derive L from `i_ripple`. Stored so that the app can
    /// show and keep it; it is not checked against `i_ripple`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l: Option<f64>,
    /// Effective core volume V_e in m³ (finite, ≥ 0).
    pub v_e: f64,
    /// Effective core cross-section A_e in m² (finite, > 0).
    pub a_e: f64,
    /// Number of turns N (≥ 1).
    pub turns: u32,
    /// Core material.
    pub core: CoreMaterial,
    /// Winding resistance model.
    pub winding: Winding,
    /// Thermal path of the inductor.
    pub thermal: InductorThermal,
    /// Magnetics design inputs (since format version 8): library core, conductor and air gap
    /// for `jouleon_core::losses::MagneticDesign` ([`crate::evaluate_magnetics_design`]).
    /// `None`: no design. The loss balance of [`crate::evaluate`] keeps using `v_e`, `a_e`,
    /// `turns` and `winding` as stored; the design is evaluated on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design: Option<InductorDesign>,
}

/// Magnetics design inputs of an [`Inductor`] (since format version 8). Together with the
/// inductor's `turns`, `core` material and `winding.alpha_t` they form a
/// `jouleon_core::losses::MagneticDesign`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InductorDesign {
    /// Library id of the core shape (`jouleon_library::find_magnetic_core`, e.g.
    /// `"example-ee-core"`), not blank.
    pub core: String,
    /// Total air gap l_g along the magnetic path in m (finite, ≥ 0, < l_e of the core; 0 for an
    /// ungapped core).
    pub gap: f64,
    /// `true`: McLyman's fringing factor widens the gap cross-section
    /// (`jouleon_core::losses::fringing_factor`); `false`: no fringing.
    pub fringing: bool,
    /// Conductor of every turn (`jouleon_core::losses::Conductor`, dimensions in m).
    pub conductor: Conductor,
    /// Number of layers (≥ 1, ≤ turns); absent: from the window
    /// (`jouleon_core::losses::WindingDesign::layers`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<u32>,
    /// Dowell porosity η (dimensionless, (0, 1]); absent: from the layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub porosity: Option<f64>,
    /// Conductor resistivity at 20 °C in Ω·m (finite, > 0); absent: copper,
    /// `jouleon_core::losses::COPPER_RHO_20`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rho_20: Option<f64>,
    /// Initial relative permeability μ_r (dimensionless, ≥ 1); overrides the library
    /// material's value, required for an inline Steinmetz material.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mu_r: Option<f64>,
    /// Saturation flux density B_sat(T) table (T in °C, B_sat in T); overrides the library
    /// material's table, required for an inline Steinmetz material.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b_sat: Option<Vec<BsatPoint>>,
    /// Permeability roll-off with the DC field strength (since format version 12; H in A/m,
    /// `jouleon_core::losses::PermeabilityBias`); overrides the library material's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mu_bias: Option<PermeabilityBias>,
    /// Core-loss temperature factor (since format version 12; T in °C); overrides the
    /// material's, for the design and the mode-1 loss balance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steinmetz_t: Option<SteinmetzTemperature>,
}

impl InductorDesign {
    /// Structural checks: core id not blank, every number finite.
    pub fn validate(&self) -> Result<(), IoError> {
        let bad = |m: String| Err(IoError::Invalid(format!("study.inductor.design.{m}")));
        if self.core.trim().is_empty() {
            return bad("core is blank".into());
        }
        let mut numbers: Vec<(String, f64)> = vec![("gap".into(), self.gap)];
        match self.conductor {
            Conductor::Round { d, d_outer } => {
                numbers.push(("conductor.d".into(), d));
                numbers.push(("conductor.d_outer".into(), d_outer));
            }
            Conductor::Foil {
                thickness,
                width,
                insulation,
            } => {
                numbers.push(("conductor.thickness".into(), thickness));
                numbers.push(("conductor.width".into(), width));
                numbers.push(("conductor.insulation".into(), insulation));
            }
            Conductor::Litz {
                d_strand, d_outer, ..
            } => {
                numbers.push(("conductor.d_strand".into(), d_strand));
                numbers.push(("conductor.d_outer".into(), d_outer));
            }
        }
        for (name, x) in [
            ("porosity", self.porosity),
            ("rho_20", self.rho_20),
            ("mu_r", self.mu_r),
        ] {
            if let Some(x) = x {
                numbers.push((name.into(), x));
            }
        }
        for (k, p) in self.b_sat.iter().flatten().enumerate() {
            numbers.push((format!("b_sat[{k}].t"), p.t));
            numbers.push((format!("b_sat[{k}].b_sat"), p.b_sat));
        }
        if let Some(st) = &self.steinmetz_t {
            numbers.push(("steinmetz_t.ct0".into(), st.ct0));
            numbers.push(("steinmetz_t.ct1".into(), st.ct1));
            numbers.push(("steinmetz_t.ct2".into(), st.ct2));
        }
        match &self.mu_bias {
            Some(PermeabilityBias::Rolloff { h_half, exponent }) => {
                numbers.push(("mu_bias.h_half".into(), *h_half));
                numbers.push(("mu_bias.exponent".into(), *exponent));
            }
            Some(PermeabilityBias::Table { h, ratio }) => {
                for (k, (x, r)) in h.iter().zip(ratio).enumerate() {
                    numbers.push((format!("mu_bias.h[{k}]"), *x));
                    numbers.push((format!("mu_bias.ratio[{k}]"), *r));
                }
            }
            None => {}
        }
        match numbers.iter().find(|(_, x)| !x.is_finite()) {
            Some((name, x)) => bad(format!("{name} = {x} is not a finite number")),
            None => Ok(()),
        }
    }
}

/// Core material of an [`Inductor`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreMaterial {
    /// Steinmetz parameters given in the project: k in W/m³ (with f in Hz and B̂ in T), α, β
    /// dimensionless (`jouleon_core::losses::SteinmetzParams`, written flat next to `type`).
    Steinmetz {
        /// The Steinmetz parameters.
        #[serde(flatten)]
        steinmetz: SteinmetzParams,
        /// Range of the measurements the parameters were fitted to (since format version 6;
        /// f in Hz, B̂ in T, T in °C, every bound optional). Outside it the loss is still
        /// computed and a warning is returned.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fit_range: Option<SteinmetzFitRange>,
        /// Core-loss temperature factor c_T(T) = ct0 − ct1·T + ct2·T² (since format version
        /// 12; T in °C, `jouleon_core::losses::SteinmetzTemperature`); absent: c_T = 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        steinmetz_t: Option<SteinmetzTemperature>,
    },
    /// A material of the built-in `jouleon-library` (e.g. `"example-ferrite"`), resolved with
    /// `jouleon_library::find_magnetic_material` when evaluating.
    Library {
        /// Library id of the material, not blank.
        material: String,
    },
}

/// Winding resistance R(f, T) = R_dc,20 · (1 + α_T·(T − 20 °C)) · F_R(f) of an [`Inductor`]
/// (`jouleon_core::losses::WindingResistance`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Winding {
    /// DC resistance at 20 °C in Ω (finite, ≥ 0).
    pub r_dc_20: f64,
    /// Temperature coefficient of the resistivity at 20 °C in 1/K (finite). `None`: annealed
    /// copper, `jouleon_core::losses::COPPER_TC` (0.00393 1/K, IEC 60028).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_t: Option<f64>,
    /// AC resistance factor F_R(f) = R_ac/R_dc; absent means [`AcFactor::None`].
    #[serde(default)]
    pub ac_factor: AcFactor,
}

/// Source of the AC resistance factor F_R(f) of a [`Winding`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcFactor {
    /// No skin or proximity effect, F_R ≡ 1.
    #[default]
    None,
    /// Tabulated F_R(f) (`jouleon_core::losses::AcFactorTable`: frequencies in Hz, factors
    /// dimensionless), e.g. from a field-solver sweep.
    Table(AcFactorTable),
    /// Dowell's analytic factor (`jouleon_core::losses::DowellWinding`: `layers`, `thickness`
    /// in m, `porosity` dimensionless, `rho_20` in Ω·m).
    Dowell(DowellWinding),
    /// F_R(f) computed by a `jouleon-fem2d` eddy-current template on every evaluation
    /// (`rac_sweep`), then used as a table.
    Fem2d(Fem2dAcFactor),
}

/// A field-solver specification of F_R(f): the model, the frequencies and the refinement of
/// `jouleon_fem2d::templates::rac_sweep`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fem2dAcFactor {
    /// The planar eddy-current model of the winding.
    pub model: Fem2dWindingModel,
    /// Frequencies of the sweep in Hz (finite, > 0, strictly increasing, 1 to
    /// `jouleon_fem2d::templates::eddy::MAX_SWEEP_POINTS`). Between and outside them F_R is
    /// interpolated / clamped like any table (`AcFactorTable`).
    pub frequencies: Vec<f64>,
    /// Refinement level of `EddyCurrentModel::solve` (0 = base mesh).
    #[serde(default)]
    pub refinement: u32,
}

/// Eddy-current winding templates of `jouleon-fem2d` usable for F_R(f).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Fem2dWindingModel {
    /// `jouleon_fem2d::templates::foil_winding`: `layers` foils in a window with an ideal core
    /// (the 1-D field of Dowell's model).
    FoilWinding {
        /// Number of foil layers m (1 to `MAX_FOIL_LAYERS` = 32).
        layers: u32,
        /// Foil thickness in m (finite, > 0).
        thickness: f64,
        /// Insulation gap between foils in m (finite, ≥ 0).
        gap: f64,
        /// Foil width (window height) in m (finite, > 0).
        width: f64,
        /// Conductivity of the foil in S/m (finite, > 0; copper at 20 °C ≈ 5.8e7 S/m).
        sigma: f64,
        /// Relative permeability of the foil (finite, > 0; 1 for copper).
        mu_r: f64,
        /// Mesh fineness (dimensionless, (0, 16]; 1 is the template default).
        fineness: f64,
    },
}

/// Thermal path of an [`Inductor`]: one resistance from the winding to a reference node. The
/// coupling is one-way: the inductor loss does not heat the reference node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InductorThermal {
    /// Thermal resistance from the inductor (winding) to the reference node in K/W
    /// (finite, ≥ 0).
    pub r_th: f64,
    /// The reference node; absent means [`ThermalReference::Ambient`].
    #[serde(default)]
    pub reference: ThermalReference,
    /// Heat capacity of the inductor in J/K (finite, ≥ 0; since format version 12), used by
    /// the thermal long-term simulation (mode 4); absent: 0 (follows its loss instantly).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c_th: Option<f64>,
}

/// Reference node of an [`InductorThermal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalReference {
    /// The project's ambient temperature `thermal.t_ambient`.
    #[default]
    Ambient,
    /// The heat-sink temperature of a `shared_heatsink` thermal setup (as solved for the
    /// switches; analytic mode only).
    Heatsink,
}

impl Inductor {
    /// Structural checks (no physics): every number is finite and a library material id is
    /// not blank. Ranges are checked by `jouleon-core` / `jouleon-fem2d` when evaluating.
    pub fn validate(&self) -> Result<(), IoError> {
        let finite = |field: &str, x: f64| match x.is_finite() {
            true => Ok(()),
            false => Err(IoError::Invalid(format!(
                "study.inductor.{field} = {x} is not a finite number"
            ))),
        };
        let all_finite = |field: &str, xs: &[f64]| {
            xs.iter()
                .enumerate()
                .try_for_each(|(k, &x)| finite(&format!("{field}[{k}]"), x))
        };
        if let Some(l) = self.l {
            finite("l", l)?;
            // `l` is informational and no model reads it, so its range is checked here.
            if l <= 0.0 {
                return Err(IoError::Invalid(format!(
                    "study.inductor.l = {l} H must be > 0 (or left out)"
                )));
            }
        }
        finite("v_e", self.v_e)?;
        finite("a_e", self.a_e)?;
        match &self.core {
            CoreMaterial::Steinmetz {
                steinmetz: s,
                fit_range,
                steinmetz_t,
            } => {
                if let Some(st) = steinmetz_t {
                    finite("core.steinmetz_t.ct0", st.ct0)?;
                    finite("core.steinmetz_t.ct1", st.ct1)?;
                    finite("core.steinmetz_t.ct2", st.ct2)?;
                }
                finite("core.k", s.k)?;
                finite("core.alpha", s.alpha)?;
                finite("core.beta", s.beta)?;
                if let Some(r) = fit_range {
                    for (k, x) in [
                        ("f_min", r.f_min),
                        ("f_max", r.f_max),
                        ("b_peak_min", r.b_peak_min),
                        ("b_peak_max", r.b_peak_max),
                        ("t_min", r.t_min),
                        ("t_max", r.t_max),
                    ] {
                        if let Some(x) = x {
                            finite(&format!("core.fit_range.{k}"), x)?;
                        }
                    }
                }
            }
            CoreMaterial::Library { material } => {
                if material.trim().is_empty() {
                    return Err(IoError::Invalid(
                        "study.inductor.core.material is blank".into(),
                    ));
                }
            }
        }
        let w = &self.winding;
        finite("winding.r_dc_20", w.r_dc_20)?;
        if let Some(a) = w.alpha_t {
            finite("winding.alpha_t", a)?;
        }
        match &w.ac_factor {
            AcFactor::None => {}
            AcFactor::Table(t) => {
                all_finite("winding.ac_factor.frequencies", &t.frequencies)?;
                all_finite("winding.ac_factor.factors", &t.factors)?;
            }
            AcFactor::Dowell(d) => {
                finite("winding.ac_factor.thickness", d.thickness)?;
                finite("winding.ac_factor.porosity", d.porosity)?;
                finite("winding.ac_factor.rho_20", d.rho_20)?;
            }
            AcFactor::Fem2d(f) => {
                all_finite("winding.ac_factor.frequencies", &f.frequencies)?;
                let Fem2dWindingModel::FoilWinding {
                    thickness,
                    gap,
                    width,
                    sigma,
                    mu_r,
                    fineness,
                    ..
                } = &f.model;
                for (name, x) in [
                    ("thickness", thickness),
                    ("gap", gap),
                    ("width", width),
                    ("sigma", sigma),
                    ("mu_r", mu_r),
                    ("fineness", fineness),
                ] {
                    finite(&format!("winding.ac_factor.model.{name}"), *x)?;
                }
            }
        }
        if let Some(d) = &self.design {
            d.validate()?;
        }
        if let Some(c) = self.thermal.c_th {
            finite("thermal.c_th", c)?;
        }
        finite("thermal.r_th", self.thermal.r_th)
    }
}
