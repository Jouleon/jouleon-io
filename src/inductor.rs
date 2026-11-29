//! The buck inductor of a project (since format version 5): core, winding and thermal path.
//!
//! These types store inputs only. [`crate::evaluate`] maps them to
//! `jouleon_core::losses::InductorParams` (an F_R(f) given as a field-solver template is
//! re-computed with `jouleon_fem2d::templates::rac_sweep` on every evaluation) and calls
//! `jouleon_core::topology::BuckOperatingPoint::inductor_losses_coupled`; every loss and
//! temperature formula lives in `jouleon-core` / `jouleon-fem2d`.

use jouleon_core::losses::{AcFactorTable, DowellWinding, SteinmetzFitRange, SteinmetzParams};
use serde::{Deserialize, Serialize};

use crate::IoError;

/// Inductor of a buck study (the output inductor between switch node and output).
///
/// The inductor current is the operating point's I_out plus its triangular ripple `i_ripple`
/// (continuous conduction); the flux swing follows from the voltages, N and A_e
/// (`BuckOperatingPoint::inductor_flux_swing`).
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
        }
        finite("v_e", self.v_e)?;
        finite("a_e", self.a_e)?;
        match &self.core {
            CoreMaterial::Steinmetz {
                steinmetz: s,
                fit_range,
            } => {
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
        finite("thermal.r_th", self.thermal.r_th)
    }
}
