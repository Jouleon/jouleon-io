//! Magnetics design of a project's buck inductor (since format version 8): maps the
//! [`crate::InductorDesign`] inputs with the inductor's turns, material and winding to
//! `jouleon_core::losses::MagneticDesign` and the buck operating point to its triangular
//! `Excitation`, then calls the core's designer (`MagneticDesign::evaluate`,
//! `propose_design`). Only data mapping; every formula lives in `jouleon-core`.

use jouleon_core::losses::{
    AcResistanceFactor, AirGap, DesignMaterial, DesignProposal, DesignTarget, Excitation,
    FieldSolverOverrides, MagneticDesign, MagneticDesignResult, WindingDesign, COPPER_RHO_20,
    COPPER_TC,
};

use crate::evaluate::inductor_params;
use crate::{CoreMaterial, Inductor, IoError, Project, ProjectDocument, Study, ThermalSetup};

/// The core's design inputs of a project's buck inductor: the design, the excitation of the
/// operating point and the ambient temperature in °C.
pub type MagneticsDesignInputs = (MagneticDesign, Excitation, f64);

/// Maps the buck inductor of `project` to the core's designer inputs:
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
/// - excitation: triangle at f_sw with I_dc = I_out, ΔI = i_ripple and D = V_out/V_in
///   (`BuckOperatingPoint::duty`), ambient = `thermal.t_ambient`.
///
/// # Errors
///
/// [`IoError::Invalid`] for a project without a buck inductor with `design`, an unknown core
/// or material id, or a material without μ_r / B_sat; [`IoError::Calculation`] for invalid
/// operating points and the F_R field solve.
pub fn magnetics_design_inputs(project: &Project) -> Result<MagneticsDesignInputs, IoError> {
    let Study::Buck {
        operating_point,
        inductor: Some(inductor),
        ..
    } = &project.study
    else {
        return Err(IoError::Invalid(
            "magnetics design needs a buck study with an inductor (study.inductor)".into(),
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
            let base = DesignMaterial {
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
            };
            base
        }
        CoreMaterial::Steinmetz { steinmetz, .. } => DesignMaterial {
            mu_r: design.mu_r.ok_or_else(|| missing("mu_r", "inline"))?,
            b_sat: design
                .b_sat
                .clone()
                .ok_or_else(|| missing("b_sat", "inline"))?,
            steinmetz: *steinmetz,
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
    let op = operating_point.operating_point()?;
    let excitation = Excitation::Triangle {
        f: op.f_sw,
        i_dc: op.i_out,
        delta_i: op.i_ripple,
        duty: op.duty(),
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

/// Evaluates the magnetics design of the project's buck inductor
/// ([`magnetics_design_inputs`], then `MagneticDesign::evaluate` of the core): inductance from
/// the reluctance model, flux densities, B_sat margin, core and winding loss and McLyman's
/// surface temperature rise.
///
/// # Errors
///
/// Those of [`magnetics_design_inputs`] and [`IoError::Calculation`] for the core's errors.
pub fn evaluate_magnetics_design(doc: &ProjectDocument) -> Result<MagneticDesignResult, IoError> {
    doc.validate()?;
    let (design, excitation, t_a) = magnetics_design_inputs(&doc.project)?;
    design
        .evaluate(&excitation, t_a)
        .map_err(IoError::Calculation)
}

/// Turns / gap proposal for the project's buck inductor (`jouleon_core::losses::propose_design`)
/// with the core, material, conductor and fringing setting of its design inputs and the
/// requirements `target` (its `t_ambient` in °C is used as given).
///
/// # Errors
///
/// Those of [`magnetics_design_inputs`] and [`IoError::Calculation`] for the core's errors.
pub fn propose_magnetics_design(
    doc: &ProjectDocument,
    target: &DesignTarget,
) -> Result<DesignProposal, IoError> {
    doc.validate()?;
    let (design, excitation, _) = magnetics_design_inputs(&doc.project)?;
    jouleon_core::losses::propose_design(
        &design.core,
        &design.material,
        &design.winding,
        design.gap.fringing,
        design.overrides.ac_factor,
        &excitation,
        target,
    )
    .map_err(IoError::Calculation)
}
