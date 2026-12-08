//! Transformer design of a project (since format version 12): the optional `transformer`
//! section maps to `jouleon_core::losses::TransformerDesign` with a library core and material;
//! [`evaluate_transformer`] calls the core's `TransformerDesign::evaluate`. Only data
//! mapping; every formula lives in `jouleon-core`.

use jouleon_core::losses::{
    AirGap, PermeabilityBias, SteinmetzTemperature, TransformerDesign, TransformerDesignResult,
    TransformerExcitation, TransformerOverrides, TransformerWinding, WindingSection,
};
use serde::{Deserialize, Serialize};

use crate::{IoError, ProjectDocument, ThermalSetup};

/// The `transformer` section of a project (since format version 12): a multi-winding
/// transformer on a library core with a library material.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectTransformer {
    /// Library id of the core shape (`jouleon_library::find_magnetic_core`), not blank.
    pub core: String,
    /// Library id of the core material (`jouleon_library::find_magnetic_material`; needs μ_r
    /// and B_sat), not blank.
    pub material: String,
    /// Total air gap in m (finite, ≥ 0, < l_e).
    #[serde(default)]
    pub gap: f64,
    /// McLyman fringing factor on the gap (default off).
    #[serde(default)]
    pub fringing: bool,
    /// Windings (`jouleon_core::losses::TransformerWinding`: turns, conductor in m, ρ20 in
    /// Ω·m, α_T in 1/K, signed current ratio); winding 0 is the primary.
    pub windings: Vec<TransformerWinding>,
    /// Winding build from the core outwards (`WindingSection`; insulation in m).
    pub sections: Vec<WindingSection>,
    /// Operating point (`TransformerExcitation`: f in Hz, V in V, I in A).
    pub excitation: TransformerExcitation,
    /// F_R tables per winding and a leakage inductance in H that override the analytic models.
    #[serde(default)]
    pub overrides: TransformerOverrides,
    /// Ambient temperature in °C; absent: the project's `thermal.t_ambient`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_ambient: Option<f64>,
    /// Core-loss temperature factor overriding the material's (T in °C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steinmetz_t: Option<SteinmetzTemperature>,
}

impl ProjectTransformer {
    /// Structural checks: ids not blank, every number finite.
    pub fn validate(&self) -> Result<(), IoError> {
        let bad = |m: String| Err(IoError::Invalid(format!("transformer.{m}")));
        if self.core.trim().is_empty() || self.material.trim().is_empty() {
            return bad("core and material must not be blank".into());
        }
        let v = serde_json::to_value(self).map_err(|e| IoError::Invalid(e.to_string()))?;
        // serde_json writes a non-finite f64 as null; any null here is a non-finite number.
        fn find_null(v: &serde_json::Value, path: &str) -> Option<String> {
            match v {
                serde_json::Value::Null => Some(path.to_string()),
                serde_json::Value::Array(a) => a
                    .iter()
                    .enumerate()
                    .find_map(|(k, x)| find_null(x, &format!("{path}[{k}]"))),
                serde_json::Value::Object(o) => o
                    .iter()
                    .find_map(|(k, x)| find_null(x, &format!("{path}.{k}"))),
                _ => None,
            }
        }
        match find_null(&v, "") {
            Some(p) => bad(format!(
                "{}: not a finite number",
                p.trim_start_matches('.')
            )),
            None => Ok(()),
        }
    }

    /// The core's design (library core and material resolved).
    ///
    /// # Errors
    ///
    /// [`IoError::Invalid`] for unknown or incomplete library records.
    pub fn to_core(&self) -> Result<TransformerDesign, IoError> {
        let core = jouleon_library::find_magnetic_core(&self.core)
            .ok_or_else(|| {
                IoError::Invalid(format!(
                    "transformer.core: unknown magnetic core \"{}\"",
                    self.core
                ))
            })?
            .core_geometry()
            .map_err(|e| IoError::Invalid(format!("library: {e}")))?;
        let mut material = jouleon_library::find_magnetic_material(&self.material)
            .ok_or_else(|| {
                IoError::Invalid(format!(
                    "transformer.material: unknown magnetic material \"{}\"",
                    self.material
                ))
            })?
            .design_material()
            .map_err(|e| IoError::Invalid(format!("library: {e}")))?;
        if self.steinmetz_t.is_some() {
            material.steinmetz_t = self.steinmetz_t;
        }
        // A transformer core carries no DC flux: roll-off and bias factor do not apply.
        material.mu_bias = None::<PermeabilityBias>;
        material.bias_loss = None;
        Ok(TransformerDesign {
            core,
            material,
            gap: AirGap {
                l_g: self.gap,
                fringing: self.fringing,
            },
            windings: self.windings.clone(),
            sections: self.sections.clone(),
            overrides: self.overrides.clone(),
        })
    }
}

/// Evaluates the project's `transformer` section: `TransformerDesign::evaluate` with the
/// library material's Steinmetz fit range and the ambient temperature of the section or the
/// project.
///
/// # Errors
///
/// [`IoError::Invalid`] for a project without a transformer or invalid library records,
/// [`IoError::Calculation`] for the core's errors.
pub fn evaluate_transformer(doc: &ProjectDocument) -> Result<TransformerDesignResult, IoError> {
    let p = &doc.project;
    let t = p
        .transformer
        .as_ref()
        .ok_or_else(|| IoError::Invalid("the project has no transformer section".into()))?;
    t.validate()?;
    let design = t.to_core()?;
    let fit =
        jouleon_library::find_magnetic_material(&t.material).and_then(|m| m.core_fit_range().ok());
    let t_amb = t.t_ambient.unwrap_or(match &p.thermal {
        ThermalSetup::PerDevice { t_ambient, .. }
        | ThermalSetup::SharedHeatsink { t_ambient, .. } => *t_ambient,
    });
    design
        .evaluate(&t.excitation, t_amb, fit.as_ref())
        .map_err(IoError::Calculation)
}

/// A two-winding example: `example-ee-core`, `example-ferrite`, 8 : 4 turns of round wire,
/// non-interleaved (P | S), 100 kHz full-bridge excitation. Used by the app as the starting
/// point of the transformer designer.
pub fn example_transformer() -> ProjectTransformer {
    use jouleon_core::losses::{Conductor, COPPER_RHO_20, COPPER_TC};
    let wire = |d: f64| Conductor::Round {
        d,
        d_outer: d * 1.1,
    };
    ProjectTransformer {
        core: "example-ee-core".into(),
        material: "example-ferrite".into(),
        gap: 0.0,
        fringing: false,
        windings: vec![
            TransformerWinding {
                turns: 8,
                conductor: wire(1.0e-3),
                rho_20: COPPER_RHO_20,
                alpha_t: COPPER_TC,
                current_ratio: 1.0,
            },
            TransformerWinding {
                turns: 4,
                conductor: wire(1.4e-3),
                rho_20: COPPER_RHO_20,
                alpha_t: COPPER_TC,
                current_ratio: -2.0,
            },
        ],
        sections: vec![
            WindingSection {
                winding: 0,
                turns: 8,
                layers: 1,
                insulation: 0.2e-3,
            },
            WindingSection {
                winding: 1,
                turns: 4,
                layers: 1,
                insulation: 0.0,
            },
        ],
        excitation: TransformerExcitation::Rectangular {
            f: 100e3,
            v: 48.0,
            i: 5.0,
            duty: 0.8,
        },
        overrides: TransformerOverrides::default(),
        t_ambient: None,
        steinmetz_t: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_evaluates_and_round_trips() {
        let t = example_transformer();
        t.validate().unwrap();
        let d = t.to_core().unwrap();
        let r = d.evaluate(&t.excitation, 25.0, None).unwrap();
        assert_eq!(r.windings.len(), 2);
        assert!(r.p_total > 0.0 && r.l_leak > 0.0 && r.l_m > 0.0);
        let s = serde_json::to_string(&t).unwrap();
        let back: ProjectTransformer = serde_json::from_str(&s).unwrap();
        assert_eq!(back, t);
        let mut bad = t.clone();
        bad.gap = f64::NAN;
        assert!(bad.validate().is_err());
    }
}
