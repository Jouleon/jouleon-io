//! Inductors that saturate and capacitors whose capacitance depends on the voltage, as inputs of a
//! schematic (since project format version 20, jouleon/jouleon#423, #424).
//!
//! A symbol keeps its nominal value `l` or `c`; [`Saturation`] and [`CapacitorBias`] say how it changes.
//! The characteristic ψ(i) or q(v) itself, its integration and the losses are in `jouleon-core`
//! ([`ReactiveCurve`]).

use jouleon_core::circuit::ReactiveCurve;
use jouleon_core::losses::{AirGap, PermeabilityBias};
use jouleon_core::passives::{DcBiasDerating, MagneticPath};
use serde::{Deserialize, Serialize};

use super::SymbolData;
use crate::IoError;

/// Largest relative difference between the drawn value of a part and the value of its characteristic at
/// zero without a warning (dimensionless).
const NOMINAL_TOL: f64 = 0.2;

/// How the inductance of an inductor symbol depends on its current.
///
/// ```json
/// { "name": "L1", "kind": "inductor",
///   "params": { "l": 1e-5, "saturation": { "type": "soft_knee", "i_sat": 20, "drop": 0.2,
///                                          "l_min": 2e-6 } },
///   "position": { "x": 0, "y": 0 } }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Saturation {
    /// Values of a data sheet: the inductance `l` of the symbol has fallen by the fraction `drop` at the
    /// saturation current `i_sat` ([`ReactiveCurve::soft_saturation`], a common shape).
    SoftKnee {
        /// Saturation current in A (finite, > 0).
        i_sat: f64,
        /// Relative drop of the inductance at `i_sat` (0 < drop < 1 − l_min/l), usually 0.1 to 0.3.
        drop: f64,
        /// Inductance of the saturated coil in H (0 < l_min < l), about that of the winding without core.
        l_min: f64,
    },
    /// Curve of the incremental inductance over the bias current, as a bridge measures it and data
    /// sheets show it ([`ReactiveCurve::from_incremental`]).
    Incremental {
        /// Currents in A (≥ 0, strictly increasing).
        i: Vec<f64>,
        /// Incremental inductance dψ/di in H at `i` (> 0).
        l: Vec<f64>,
    },
    /// Curve of the apparent inductance ψ/i over the current, e.g. from the 2D field solution
    /// ([`ReactiveCurve::from_apparent`]).
    Apparent {
        /// Currents in A (≥ 0, strictly increasing).
        i: Vec<f64>,
        /// Apparent inductance ψ/i in H at `i` (> 0).
        l: Vec<f64>,
    },
    /// Flux linkage over the current: the half for i ≥ 0 of a symmetric characteristic, or the whole one
    /// if it starts at a negative current ([`ReactiveCurve::symmetric`], [`ReactiveCurve::new`]).
    Flux {
        /// Currents in A (strictly increasing).
        i: Vec<f64>,
        /// Flux linkage in Wb at `i` (strictly increasing).
        psi: Vec<f64>,
    },
    /// Core with turns and air gap ([`ReactiveCurve::from_magnetic_path`]).
    Core {
        /// Core cross-section, path length, permeability and gap in SI units.
        path: MagneticPath,
        /// Turns (≥ 1).
        turns: u32,
        /// Roll-off of the permeability; a material of which only the saturation flux density is known
        /// has [`PermeabilityBias::from_saturation`].
        bias: PermeabilityBias,
        /// End of the calculated table in A (finite, > 0), above the largest current of the run.
        i_max: f64,
    },
}

impl Saturation {
    /// Flux linkage over the current of an inductor with the nominal inductance `l` in H.
    ///
    /// Errors: those of the function of `jouleon-core` named at the variant.
    pub fn flux(&self, l: f64) -> jouleon_core::Result<ReactiveCurve> {
        match self {
            Saturation::SoftKnee { i_sat, drop, l_min } => {
                ReactiveCurve::soft_saturation(l, *i_sat, *drop, *l_min)
            }
            Saturation::Incremental { i, l } => ReactiveCurve::from_incremental(i, l),
            Saturation::Apparent { i, l } => ReactiveCurve::from_apparent(i, l),
            Saturation::Flux { i, psi } => curve(i, psi),
            Saturation::Core {
                path,
                turns,
                bias,
                i_max,
            } => ReactiveCurve::from_magnetic_path(path, *turns, bias, *i_max),
        }
    }
}

/// An inductor calculated from its core: the values of a schematic symbol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoreInductor {
    /// Inductance without current in H, for `l` of the symbol.
    pub l: f64,
    /// The characteristic ([`Saturation::Core`]).
    pub saturation: Saturation,
}

/// Inductor of `turns` (≥ 1) on the library core `core` of the library material `material` with the air
/// gap `gap`, calculated up to the current `i_max` in A (finite, > 0). The permeability falls as the data
/// of the material say; for a material without them, e.g. a ferrite, it follows from the saturation flux
/// density at the core temperature `t_core` in °C ([`PermeabilityBias::from_saturation`]).
///
/// Errors: [`IoError::Invalid`] for an unknown core or material or one without permeability,
/// [`IoError::Calculation`] for the ranges of `jouleon-core`.
pub fn inductor_from_core(
    core: &str,
    material: &str,
    turns: u32,
    gap: &AirGap,
    t_core: f64,
    i_max: f64,
) -> Result<CoreInductor, IoError> {
    let calc = IoError::Calculation;
    let library = |e: jouleon_library::LibraryError| IoError::Invalid(format!("library: {e}"));
    let geometry = jouleon_library::find_magnetic_core(core)
        .ok_or_else(|| IoError::Invalid(format!("unknown magnetic core \"{core}\"")))?
        .core_geometry()
        .map_err(library)?;
    let m = jouleon_library::find_magnetic_material(material)
        .ok_or_else(|| IoError::Invalid(format!("unknown magnetic material \"{material}\"")))?
        .design_material()
        .map_err(library)?;
    let bias = match &m.mu_bias {
        Some(b) => b.clone(),
        None => PermeabilityBias::from_saturation(m.mu_r, m.b_sat_at(t_core).map_err(calc)?)
            .map_err(calc)?,
    };
    let path = MagneticPath {
        a_e: geometry.a_e,
        l_e: geometry.l_e,
        mu_r: m.mu_r,
        l_g: gap.l_g,
        fringing_window: gap.fringing.then_some(geometry.h_w),
    };
    let l = path.inductance(turns).map_err(calc)?;
    let saturation = Saturation::Core {
        path,
        turns,
        bias,
        i_max,
    };
    saturation.flux(l).map_err(calc)?;
    Ok(CoreInductor { l, saturation })
}

/// How the capacitance of a capacitor symbol depends on its voltage.
///
/// ```json
/// { "name": "C1", "kind": "capacitor",
///   "params": { "c": 2.2e-5, "bias": { "type": "derating", "v": [0, 6, 12, 25],
///                                      "ratio": [1, 0.8, 0.5, 0.2] } },
///   "position": { "x": 0, "y": 0 } }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CapacitorBias {
    /// Derating of a class-2 ceramic capacitor over the DC voltage
    /// ([`ReactiveCurve::from_derating`]), relative to the capacitance `c` of the symbol.
    Derating {
        /// Voltages in V, starting at 0, strictly increasing.
        v: Vec<f64>,
        /// C(v)/c at `v` (dimensionless, > 0).
        ratio: Vec<f64>,
    },
    /// Curve of the incremental capacitance over the voltage, e.g. C_oss(v_DS)
    /// ([`ReactiveCurve::from_incremental`]), the same for both signs.
    Incremental {
        /// Voltages in V (≥ 0, strictly increasing).
        v: Vec<f64>,
        /// Incremental capacitance dq/dv in F at `v` (> 0).
        c: Vec<f64>,
    },
    /// Charge over the voltage: the half for v ≥ 0 of a symmetric characteristic, or the whole one if
    /// it starts at a negative voltage.
    Charge {
        /// Voltages in V (strictly increasing).
        v: Vec<f64>,
        /// Charge in C at `v` (strictly increasing).
        q: Vec<f64>,
    },
}

impl CapacitorBias {
    /// Charge over the voltage of a capacitor with the nominal capacitance `c` in F.
    ///
    /// Errors: those of the function of `jouleon-core` named at the variant.
    pub fn charge(&self, c: f64) -> jouleon_core::Result<ReactiveCurve> {
        match self {
            CapacitorBias::Derating { v, ratio } => {
                let d = DcBiasDerating {
                    v: v.clone(),
                    ratio: ratio.clone(),
                };
                ReactiveCurve::from_derating(c, &d)
            }
            CapacitorBias::Incremental { v, c } => ReactiveCurve::from_incremental(v, c),
            CapacitorBias::Charge { v, q } => curve(v, q),
        }
    }
}

fn curve(x: &[f64], y: &[f64]) -> jouleon_core::Result<ReactiveCurve> {
    if x.first().is_some_and(|&x| x < 0.0) {
        ReactiveCurve::new(x.to_vec(), y.to_vec())
    } else {
        ReactiveCurve::symmetric(x, y)
    }
}

impl SymbolData {
    /// A linear inductor of `l` in H with the initial current `i0` in A.
    pub fn inductor(l: f64, i0: f64) -> Self {
        SymbolData::Inductor {
            l,
            i0,
            saturation: None,
        }
    }

    /// A linear capacitor of `c` in F with the initial voltage `v0` in V.
    pub fn capacitor(c: f64, v0: f64) -> Self {
        SymbolData::Capacitor { c, v0, bias: None }
    }

    /// Characteristic of an inductor that saturates (flux linkage in Wb over the current in A) or of a
    /// capacitor whose capacitance depends on the voltage (charge in C over the voltage in V); `None`
    /// for every other symbol.
    ///
    /// Errors: those of [`Saturation::flux`] and [`CapacitorBias::charge`].
    pub fn characteristic(&self) -> jouleon_core::Result<Option<ReactiveCurve>> {
        match self {
            SymbolData::Inductor {
                l,
                saturation: Some(s),
                ..
            } => s.flux(*l).map(Some),
            SymbolData::Capacitor {
                c, bias: Some(b), ..
            } => b.charge(*c).map(Some),
            _ => Ok(None),
        }
    }

    /// Warning if the drawn value and the characteristic `curve` do not fit together.
    pub(super) fn nominal_differs(&self, curve: &ReactiveCurve) -> Option<String> {
        let (nominal, what, unit) = match self {
            SymbolData::Inductor { l, .. } => (*l, "inductance", "H"),
            SymbolData::Capacitor { c, .. } => (*c, "capacitance", "F"),
            _ => return None,
        };
        let at_zero = curve.incremental(0.0);
        ((at_zero / nominal - 1.0).abs() > NOMINAL_TOL).then(|| {
            format!(
                "the drawn {what} is {}, but its characteristic starts at {}; the simulation uses the \
                 characteristic",
                crate::workspace::format_quantity(nominal, unit),
                crate::workspace::format_quantity(at_zero, unit)
            )
        })
    }
}
