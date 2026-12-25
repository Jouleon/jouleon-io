//! Magnetics design of a project's filter inductor (since format version 8): maps the
//! [`crate::InductorDesign`] inputs with the inductor's turns, material and winding to
//! `jouleon_core::losses::MagneticDesign` and the operating point to its triangular
//! `Excitation` ([`study_inductor_waveform`]), then calls the core's designer (`MagneticDesign::evaluate`,
//! `propose_design`). Only data mapping; every formula lives in `jouleon-core`.

use jouleon_core::losses::{
    AcResistanceFactor, AirGap, DesignLimits, DesignMaterial, DesignProposal, DesignTarget,
    Excitation, FieldSolverOverrides, MagneticDesign, MagneticDesignResult, WindingDesign,
    COPPER_RHO_20, COPPER_TC,
};

use crate::evaluate::{inductor_fit_range, inductor_params};
use crate::passives::study_inductor_waveform;
use crate::{CoreMaterial, Inductor, IoError, Project, ProjectDocument, Study, ThermalSetup};

/// The core's design inputs of a project's inductor: the design, the excitation of the
/// operating point and the ambient temperature in °C.
pub type MagneticsDesignInputs = (MagneticDesign, Excitation, f64);

/// Maps the filter inductor of `project` to the core's designer inputs:
///
/// - core geometry: `jouleon_library::find_magnetic_core(design.core)`;
/// - material: the library material of `inductor.core` (`MagneticMaterial::design_material`,
///   μ_r and B_sat(T) overridden by `design.mu_r` / `design.b_sat` when given), or for an inline
///   Steinmetz material its parameters with `design.mu_r` and `design.b_sat` (both required);
/// - winding: `inductor.turns`, `design.conductor`, `layers`, `porosity`, `rho_20` (default
///   `COPPER_RHO_20`), `winding.alpha_t` (default `COPPER_TC`);
/// - gap: `design.gap`, `design.fringing`;
/// - F_R(f): a tabulated or field-solver factor of `inductor.winding` overrides Dowell
///   (`FieldSolverOverrides::ac_factor`), otherwise the designer's Dowell model of its layout;
/// - excitation: the triangular current of the operating point (buck: f_sw, I_dc = I_out,
///   ΔI = i_ripple, D = V_out/V_in; other topologies: [`study_inductor_waveform`], in DCM a
///   triangle with a zero-current interval), ambient = `thermal.t_ambient`.
///
/// # Errors
///
/// [`IoError::Invalid`] for a project without an inductor with `design`, an unknown core
/// or material id, or a material without μ_r / B_sat; [`IoError::Calculation`] for invalid
/// operating points and the F_R field solve.
pub fn magnetics_design_inputs(project: &Project) -> Result<MagneticsDesignInputs, IoError> {
    let Some(inductor) = project.study.inductor() else {
        return Err(IoError::Invalid(
            "magnetics design needs a study with an inductor (study.inductor of a buck, half \
             bridge, boost, full bridge or push-pull)"
                .into(),
        ));
    };
    let design = design_of(inductor)?;
    let core = jouleon_library::find_magnetic_core(&design.core)
        .ok_or_else(|| {
            IoError::Invalid(format!(
                "study.inductor.design.core: unknown magnetic core \"{}\"",
                design.core
            ))
        })?
        .core_geometry()
        .map_err(|e| IoError::Invalid(format!("library: {e}")))?;
    let material = match &inductor.core {
        CoreMaterial::Library { material } => {
            let m = jouleon_library::find_magnetic_material(material).ok_or_else(|| {
                IoError::Invalid(format!(
                    "study.inductor.core.material: unknown magnetic material \"{material}\""
                ))
            })?;
            DesignMaterial {
                mu_r: design
                    .mu_r
                    .or(m.mu_r)
                    .ok_or_else(|| missing("mu_r", material))?,
                b_sat: match &design.b_sat {
                    Some(b) => b.clone(),
                    None if !m.b_sat.is_empty() => m.b_sat.clone(),
                    None => return Err(missing("b_sat", material)),
                },
                steinmetz: m
                    .steinmetz_params()
                    .map_err(|e| IoError::Invalid(format!("library: {e}")))?,
                mu_bias: design.mu_bias.clone().or(m.mu_bias),
                steinmetz_t: design.steinmetz_t.or(m.steinmetz_t),
                bias_loss: m.bias_loss,
            }
        }
        CoreMaterial::Steinmetz {
            steinmetz,
            steinmetz_t,
            ..
        } => DesignMaterial {
            mu_r: design.mu_r.ok_or_else(|| missing("mu_r", "inline"))?,
            b_sat: design
                .b_sat
                .clone()
                .ok_or_else(|| missing("b_sat", "inline"))?,
            steinmetz: *steinmetz,
            mu_bias: design.mu_bias.clone(),
            steinmetz_t: design.steinmetz_t.or(*steinmetz_t),
            bias_loss: None,
        },
    };
    let ac_factor = match &inductor.winding.ac_factor {
        crate::AcFactor::Table(_) | crate::AcFactor::Fem2d(_) => {
            match inductor_params(inductor)?.winding.ac_factor {
                AcResistanceFactor::Table(t) => Some(t),
                _ => None,
            }
        }
        crate::AcFactor::None | crate::AcFactor::Dowell(_) => None,
    };
    let magnetic = MagneticDesign {
        core,
        material,
        gap: AirGap {
            l_g: design.gap,
            fringing: design.fringing,
        },
        winding: WindingDesign {
            turns: inductor.turns,
            conductor: design.conductor,
            layers: design.layers,
            porosity: design.porosity,
            rho_20: design.rho_20.unwrap_or(COPPER_RHO_20),
            alpha_t: inductor.winding.alpha_t.unwrap_or(COPPER_TC),
        },
        overrides: FieldSolverOverrides {
            ac_factor,
            inductance: None,
        },
    };
    let excitation = match &project.study {
        // Also without ripple (i_ripple = 0), where the inductance is undefined.
        Study::Buck {
            operating_point, ..
        } => {
            let op = operating_point.operating_point()?;
            Excitation::Triangle {
                f: op.f_sw,
                i_dc: op.i_out,
                delta_i: op.i_ripple,
                duty: op.duty(),
            }
        }
        _ => study_inductor_waveform(project)?.excitation,
    };
    Ok((magnetic, excitation, t_ambient(project)))
}

fn design_of(inductor: &Inductor) -> Result<&crate::InductorDesign, IoError> {
    inductor.design.as_ref().ok_or_else(|| {
        IoError::Invalid(
            "the inductor has no magnetics design inputs (study.inductor.design)".into(),
        )
    })
}

fn missing(field: &str, material: &str) -> IoError {
    IoError::Invalid(format!(
        "magnetics design: material \"{material}\" has no {field}; give \
         study.inductor.design.{field}"
    ))
}

fn t_ambient(project: &Project) -> f64 {
    match &project.thermal {
        ThermalSetup::PerDevice { t_ambient, .. }
        | ThermalSetup::SharedHeatsink { t_ambient, .. } => *t_ambient,
    }
}

/// Evaluates the magnetics design of the project's inductor
/// ([`magnetics_design_inputs`], then `MagneticDesign::evaluate_with_fit_range` of the core
/// with the material's Steinmetz fit range, [`inductor_fit_range`]): inductance from the
/// reluctance model, flux densities, B_sat margin, core and winding loss, McLyman's surface
/// temperature rise and the validity warnings (`MagneticDesignResult::warnings`).
///
/// # Errors
///
/// Those of [`magnetics_design_inputs`] and [`IoError::Calculation`] for the core's errors.
pub fn evaluate_magnetics_design(doc: &ProjectDocument) -> Result<MagneticDesignResult, IoError> {
    doc.validate()?;
    let (design, excitation, t_a) = magnetics_design_inputs(&doc.project)?;
    let fit_range = project_fit_range(&doc.project)?;
    design
        .evaluate_with_fit_range(&excitation, t_a, fit_range.as_ref())
        .map_err(IoError::Calculation)
}

/// Steinmetz fit range of the inductor's material ([`inductor_fit_range`]); `None` without an
/// inductor.
fn project_fit_range(
    project: &Project,
) -> Result<Option<jouleon_core::losses::SteinmetzFitRange>, IoError> {
    project
        .study
        .inductor()
        .map_or(Ok(None), inductor_fit_range)
}

/// Turns / gap proposal for the project's inductor
/// ([`propose_magnetics_design_with_t_max`] without a temperature limit).
///
/// # Errors
///
/// Those of [`propose_magnetics_design_with_t_max`].
pub fn propose_magnetics_design(
    doc: &ProjectDocument,
    target: &DesignTarget,
) -> Result<DesignProposal, IoError> {
    propose_magnetics_design_with_t_max(doc, target, None)
}

/// Turns / gap proposal for the project's inductor
/// (`jouleon_core::losses::propose_design_with_limits`) with the core, material, conductor and
/// fringing setting of its design inputs, the requirements `target` (its `t_ambient` in °C is
/// used as given), the highest component temperature `t_max` in °C (`None`: no limit; finite,
/// > −273.15) and the material's Steinmetz fit range for the warnings ([`inductor_fit_range`]).
///
/// # Errors
///
/// Those of [`magnetics_design_inputs`] and [`IoError::Calculation`] for the core's errors.
pub fn propose_magnetics_design_with_t_max(
    doc: &ProjectDocument,
    target: &DesignTarget,
    t_max: Option<f64>,
) -> Result<DesignProposal, IoError> {
    doc.validate()?;
    let (design, excitation, _) = magnetics_design_inputs(&doc.project)?;
    let limits = DesignLimits {
        t_max,
        fit_range: project_fit_range(&doc.project)?,
    };
    jouleon_core::losses::propose_design_with_limits(
        &design.core,
        &design.material,
        &design.winding,
        design.gap.fringing,
        design.overrides.ac_factor,
        &excitation,
        target,
        &limits,
    )
    .map_err(IoError::Calculation)
}

/// One-line English text of a magnetics designer validity warning for display (tools, app);
/// loss-model warnings use [`crate::loss_warning_message`], the numbers are the core's in SI
/// units (°C, K).
pub fn design_warning_message(w: &jouleon_core::losses::DesignWarning) -> String {
    use jouleon_core::losses::DesignWarning;
    match w {
        DesignWarning::Loss { warning } => crate::loss_warning_message(warning),
        DesignWarning::BsatOutsideTable { t, t_min, t_max } => format!(
            "core temperature {t:.1} °C is outside the B_sat(T) table of the material              ({t_min} … {t_max} °C); B_sat is held at the end value"
        ),
        DesignWarning::PermeabilityDrop { ratio } => format!(
            "the permeability at the peak current has dropped to {:.0} % of its initial value; \
             the inductance is far below L(0)",
            100.0 * ratio
        ),
        DesignWarning::TemperatureRiseAboveModelRange {
            delta_t,
            delta_t_max,
        } => format!(
            "temperature rise {delta_t:.1} K exceeds {delta_t_max} K, the range of McLyman's              surface model; the temperature is extrapolated"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evaluate_document;
    use jouleon_core::losses::{DesignWarning, LossWarning};

    const EXAMPLE: &str =
        include_str!("../tests/shared/examples/projects/buck-inductor-design.jouleon");

    /// Review #201 finding 9: the stored loss balance (mode 1) and the design inputs of the
    /// example model the same inductor. Hand values: round wire d = 2.1 mm (2.2 mm insulated),
    /// A_cu = π·d²/4 = 3.464 mm², N = 10, MLT = 56 mm (example-ee-core):
    /// R_dc,20 = ρ20·N·MLT/A_cu = 2.788 mΩ; I_rms = √(20² + 4²/12) A = 20.033 A →
    /// J_rms = 5.78 A/mm² (≤ 6 A/mm²); ⌊20 mm/2.2 mm⌋ = 9 per layer → 2 layers of 5 turns,
    /// Dowell h = (√π/2)·d, η = 5·h/h_w (Dowell 1966, sec. 5).
    #[test]
    fn example_design_and_loss_balance_describe_the_same_inductor() {
        let doc = ProjectDocument::from_json(EXAMPLE).unwrap();
        let r = evaluate_magnetics_design(&doc).unwrap();
        let d = 2.1e-3;
        let a_cu = std::f64::consts::PI / 4.0 * d * d;
        let r_dc_20 = 1.0 / 58e6 * 10.0 * 0.056 / a_cu;
        let i_rms = (400.0f64 + 16.0 / 12.0).sqrt();
        assert!((r.layout.r_dc_20 / r_dc_20 - 1.0).abs() < 1e-12);
        assert!((r.j_rms / (i_rms / a_cu) - 1.0).abs() < 1e-9, "{}", r.j_rms);
        assert!(r.j_rms <= 6e6);
        let h = std::f64::consts::PI.sqrt() / 2.0 * d;
        assert_eq!((r.layout.layers, r.layout.turns_per_layer), (2, 5));
        assert!((r.layout.dowell.thickness / h - 1.0).abs() < 1e-15);
        assert!((r.layout.porosity / (5.0 * h / 0.02) - 1.0).abs() < 1e-15);
        let Study::Buck {
            inductor: Some(l), ..
        } = &doc.project.study
        else {
            unreachable!()
        };
        assert!((l.winding.r_dc_20 / r_dc_20 - 1.0).abs() < 1e-12);
        // The stored Dowell factor is the designer's (same layers, foil, porosity, ρ20).
        let stored = inductor_params(l).unwrap().winding;
        let (f_r, _) = stored.f_r(200e3, r.t).unwrap();
        assert!((f_r / r.f_r_fundamental - 1.0).abs() < 1e-12, "{f_r}");
        // Mode 1 with the stored R_th (McLyman-equivalent ΔT/P of the design point) gives the
        // same temperature and losses within the differences of the two models (L from the
        // stored ripple vs the reluctance model, harmonic count).
        let m1 = evaluate_document(&doc).unwrap().inductor.unwrap();
        assert!(
            (m1.t_winding - r.t).abs() < 0.5,
            "{} vs {}",
            m1.t_winding,
            r.t
        );
        assert!((m1.p_winding / r.p_winding - 1.0).abs() < 0.01);
        assert!((m1.p_core / r.p_core - 1.0).abs() < 0.01);
        // Validity: only the DC bias (I_dc = 20 A ≫ ΔI/2 = 2 A) is flagged; the point is inside
        // the material's fit range, the B_sat table and McLyman's ΔT range.
        assert_eq!(r.warnings.len(), 1, "{:?}", r.warnings);
        assert!(matches!(
            r.warnings[0],
            DesignWarning::Loss {
                warning: LossWarning::DcBiasNotModelled { .. }
            }
        ));
    }

    #[test]
    fn design_warning_texts_name_the_values() {
        let w = DesignWarning::BsatOutsideTable {
            t: 130.0,
            t_min: 25.0,
            t_max: 100.0,
        };
        let m = design_warning_message(&w);
        assert!(m.contains("130.0 °C") && m.contains("25 … 100 °C"), "{m}");
        let w = DesignWarning::TemperatureRiseAboveModelRange {
            delta_t: 72.5,
            delta_t_max: 50.0,
        };
        assert!(design_warning_message(&w).contains("72.5 K exceeds 50 K"));
        let l = LossWarning::FluxDensityAboveSaturation {
            b_max: 0.5,
            b_sat: 0.4,
        };
        assert_eq!(
            design_warning_message(&DesignWarning::Loss { warning: l }),
            crate::loss_warning_message(&l)
        );
    }

    /// The temperature limit rejects exactly the candidates above it.
    #[test]
    fn proposal_temperature_limit() {
        let doc = ProjectDocument::from_json(EXAMPLE).unwrap();
        let target = DesignTarget {
            l_target: 11.25e-6,
            k_sat: 0.8,
            fill_limit: 0.5,
            n_max: 30,
            gapped: true,
            t_ambient: 40.0,
        };
        let all = propose_magnetics_design(&doc, &target).unwrap();
        let t_max = 70.0;
        let hot = all.candidates.iter().filter(|c| c.result.t > t_max).count();
        assert!(hot > 0 && hot < all.candidates.len(), "{hot}");
        let limited = propose_magnetics_design_with_t_max(&doc, &target, Some(t_max)).unwrap();
        assert_eq!(limited.candidates.len(), all.candidates.len() - hot);
        assert!(limited.candidates.iter().all(|c| c.result.t <= t_max));
        assert!(propose_magnetics_design_with_t_max(&doc, &target, Some(f64::NAN)).is_err());
    }
}
