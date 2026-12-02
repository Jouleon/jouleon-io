//! Project parameters that sweeps, the optimizer and load profiles change (since format
//! version 8).
//!
//! [`ProjectParameter`] names one scalar input of a project (an operating-point value, the
//! ambient temperature, a heat-sink resistance, an inductor turn count or air gap);
//! [`set_parameter`] writes a value into a project. For the v2.3.0 templates (format v11) the
//! mapping comes from the template registry ([`crate::TemplateParameter::parameter`]). This is the one place that maps a
//! parameter to a project field: the app's sweep (`jouleon-ffi`), the AI tools, the optimizer
//! ([`crate::optimize`]) and the load profiles ([`crate::evaluate_mission`]) all use it. It only
//! stores the value; ranges are checked by `jouleon-core` when the project is evaluated.

use serde::{Deserialize, Serialize};

use crate::{set_template_value, IoError, Project, Study, TemplateTopology, ThermalSetup};

/// One scalar input of a project, in SI units (file name in snake case, e.g.
/// `"switching_frequency"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectParameter {
    /// Load current in A: buck, boost, full bridge, flyback and push-pull `i_out`, half
    /// bridge `i_l_avg`, B6 `i_peak`.
    LoadCurrent,
    /// Switching frequency `f_sw` in Hz (all topologies).
    SwitchingFrequency,
    /// Input / DC-link voltage in V: `v_in` (buck and the v2.3.0 templates), half bridge and
    /// B6 `v_dc`.
    InputVoltage,
    /// Output voltage `v_out` in V (every template except B6).
    OutputVoltage,
    /// Peak-to-peak ripple current `i_ripple` in A (buck, half bridge, boost, full bridge,
    /// push-pull). For a buck it replaces an inductance given instead (`l` is cleared).
    RippleCurrent,
    /// Modulation index `m`, dimensionless (B6).
    ModulationIndex,
    /// Power factor `cos_phi`, dimensionless (B6).
    PowerFactor,
    /// Ambient temperature `thermal.t_ambient` in °C (all topologies).
    AmbientTemperature,
    /// Output inductance `l` in H of a buck operating point; the ripple then follows from it
    /// (`i_ripple` is cleared).
    Inductance,
    /// Heat sink to ambient thermal resistance `thermal.r_sink_ambient` in K/W (shared heat
    /// sink only).
    SinkResistance,
    /// Number of turns `study.inductor.turns` of a buck inductor (integer ≥ 1).
    Turns,
    /// Air gap `study.inductor.design.gap` in m of a buck inductor with magnetics design
    /// inputs.
    AirGap,
    /// Phase shift `phase_shift` in rad (DAB, since format version 11).
    PhaseShift,
    /// Transformer turns ratio `n` = N_p/N_s, dimensionless (isolated templates, since format
    /// version 11).
    TurnsRatio,
    /// Series or leakage inductance in H referred to the primary (since format version 11):
    /// DAB `l_s`, full bridge and flyback `l_lk`, CLLC `l_r1`, bidirectional CLL `l_s`.
    SeriesInductance,
    /// Magnetizing inductance in H referred to the primary (since format version 11):
    /// flyback and CLLC `l_m`, bidirectional CLL `l_p`.
    MagnetizingInductance,
    /// Resonant capacitance in F on the primary side (since format version 11): CLLC `c_r1`,
    /// bidirectional CLL `c_s`.
    ResonantCapacitance,
}

impl ProjectParameter {
    /// Every parameter, in declaration order.
    pub const ALL: [ProjectParameter; 17] = [
        ProjectParameter::LoadCurrent,
        ProjectParameter::SwitchingFrequency,
        ProjectParameter::InputVoltage,
        ProjectParameter::OutputVoltage,
        ProjectParameter::RippleCurrent,
        ProjectParameter::ModulationIndex,
        ProjectParameter::PowerFactor,
        ProjectParameter::AmbientTemperature,
        ProjectParameter::Inductance,
        ProjectParameter::SinkResistance,
        ProjectParameter::Turns,
        ProjectParameter::AirGap,
        ProjectParameter::PhaseShift,
        ProjectParameter::TurnsRatio,
        ProjectParameter::SeriesInductance,
        ProjectParameter::MagnetizingInductance,
        ProjectParameter::ResonantCapacitance,
    ];

    /// The file name of the parameter (e.g. `"switching_frequency"`).
    pub fn name(self) -> &'static str {
        match self {
            ProjectParameter::LoadCurrent => "load_current",
            ProjectParameter::SwitchingFrequency => "switching_frequency",
            ProjectParameter::InputVoltage => "input_voltage",
            ProjectParameter::OutputVoltage => "output_voltage",
            ProjectParameter::RippleCurrent => "ripple_current",
            ProjectParameter::ModulationIndex => "modulation_index",
            ProjectParameter::PowerFactor => "power_factor",
            ProjectParameter::AmbientTemperature => "ambient_temperature",
            ProjectParameter::Inductance => "inductance",
            ProjectParameter::SinkResistance => "sink_resistance",
            ProjectParameter::Turns => "turns",
            ProjectParameter::AirGap => "air_gap",
            ProjectParameter::PhaseShift => "phase_shift",
            ProjectParameter::TurnsRatio => "turns_ratio",
            ProjectParameter::SeriesInductance => "series_inductance",
            ProjectParameter::MagnetizingInductance => "magnetizing_inductance",
            ProjectParameter::ResonantCapacitance => "resonant_capacitance",
        }
    }

    /// The parameter with this file name, `None` for an unknown name.
    pub fn from_name(name: &str) -> Option<ProjectParameter> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    /// SI unit symbol of the parameter: `"A"`, `"Hz"`, `"V"`, `"1"` (dimensionless and the
    /// turn count), `"°C"`, `"H"`, `"K/W"`, `"m"`, `"rad"`, `"F"`.
    pub fn unit(self) -> &'static str {
        match self {
            ProjectParameter::LoadCurrent | ProjectParameter::RippleCurrent => "A",
            ProjectParameter::SwitchingFrequency => "Hz",
            ProjectParameter::InputVoltage | ProjectParameter::OutputVoltage => "V",
            ProjectParameter::ModulationIndex
            | ProjectParameter::PowerFactor
            | ProjectParameter::Turns
            | ProjectParameter::TurnsRatio => "1",
            ProjectParameter::AmbientTemperature => "°C",
            ProjectParameter::Inductance
            | ProjectParameter::SeriesInductance
            | ProjectParameter::MagnetizingInductance => "H",
            ProjectParameter::PhaseShift => "rad",
            ProjectParameter::ResonantCapacitance => "F",
            ProjectParameter::SinkResistance => "K/W",
            ProjectParameter::AirGap => "m",
        }
    }

    /// `true` for a parameter that only takes integer values ([`ProjectParameter::Turns`]).
    pub fn is_integer(self) -> bool {
        self == ProjectParameter::Turns
    }
}

impl std::fmt::Display for ProjectParameter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

fn topology(study: &Study) -> &'static str {
    TemplateTopology::of(study).map_or("circuit", TemplateTopology::name)
}

/// Sets the project field selected by `param` to `value` (unit of [`ProjectParameter::unit`]).
///
/// Only stores the value (no range check besides finiteness and, for
/// [`ProjectParameter::Turns`], an integer in 1 … 2³²−1); `jouleon-core` checks the ranges
/// when the project is evaluated.
///
/// # Errors
///
/// [`IoError::Invalid`] for a non-finite value, a parameter that the project does not have
/// (e.g. `modulation_index` of a buck, `sink_resistance` of a per-device thermal setup, `turns`
/// without an inductor, `air_gap` without magnetics design inputs) or a turn count that is not
/// a positive integer. On error `project` is unchanged.
pub fn set_parameter(
    project: &mut Project,
    param: ProjectParameter,
    value: f64,
) -> Result<(), IoError> {
    if !value.is_finite() {
        return Err(IoError::Invalid(format!(
            "parameter {param} = {value} is not a finite number"
        )));
    }
    let missing = |what: &str| {
        Err(IoError::Invalid(format!(
            "parameter {param} does not exist for {what}"
        )))
    };
    use ProjectParameter as P;
    match param {
        P::AmbientTemperature => {
            match &mut project.thermal {
                ThermalSetup::PerDevice { t_ambient, .. }
                | ThermalSetup::SharedHeatsink { t_ambient, .. } => *t_ambient = value,
            }
            return Ok(());
        }
        P::SinkResistance => {
            return match &mut project.thermal {
                ThermalSetup::SharedHeatsink { r_sink_ambient, .. } => {
                    *r_sink_ambient = value;
                    Ok(())
                }
                ThermalSetup::PerDevice { .. } => missing("a per_device thermal setup"),
            };
        }
        P::Turns | P::AirGap => return set_inductor(project, param, value),
        _ => {}
    }
    let topo = topology(&project.study);
    let field: &mut f64 = match &mut project.study {
        Study::Buck {
            operating_point: o, ..
        } => match param {
            P::LoadCurrent => &mut o.i_out,
            P::SwitchingFrequency => &mut o.f_sw,
            P::InputVoltage => &mut o.v_in,
            P::OutputVoltage => &mut o.v_out,
            P::RippleCurrent => {
                o.l = None;
                o.i_ripple.insert(value)
            }
            P::Inductance => {
                o.i_ripple = None;
                o.l.insert(value)
            }
            _ => return missing(&format!("a {topo} study")),
        },
        Study::HalfBridge {
            operating_point: o, ..
        } => match param {
            P::LoadCurrent => &mut o.i_l_avg,
            P::SwitchingFrequency => &mut o.f_sw,
            P::InputVoltage => &mut o.v_dc,
            P::OutputVoltage => &mut o.v_out,
            P::RippleCurrent => &mut o.i_ripple,
            _ => return missing(&format!("a {topo} study")),
        },
        Study::B6 {
            operating_point: o, ..
        } => match param {
            P::LoadCurrent => &mut o.i_peak,
            P::SwitchingFrequency => &mut o.f_sw,
            P::InputVoltage => &mut o.v_dc,
            P::ModulationIndex => &mut o.m,
            P::PowerFactor => &mut o.cos_phi,
            _ => return missing(&format!("a {topo} study")),
        },
        Study::Circuit { .. } => return missing(&format!("a {topo} study")),
        // The v2.3.0 templates: the registry names the field of each parameter.
        study => {
            let key = TemplateTopology::of(study)
                .and_then(|t| {
                    t.info()
                        .parameters
                        .iter()
                        .find(|p| p.parameter == Some(param))
                })
                .map(|p| p.key);
            return match key {
                Some(key) => set_template_value(study, key, Some(value)),
                None => missing(&format!("a {topo} study")),
            };
        }
    };
    *field = value;
    Ok(())
}

/// [`set_parameter`] for the inductor parameters of a buck study.
fn set_inductor(project: &mut Project, param: ProjectParameter, value: f64) -> Result<(), IoError> {
    let Study::Buck {
        inductor: Some(l), ..
    } = &mut project.study
    else {
        return Err(IoError::Invalid(format!(
            "parameter {param} needs a buck study with an inductor (study.inductor)"
        )));
    };
    match param {
        ProjectParameter::Turns => {
            if !(value.fract() == 0.0 && value >= 1.0 && value <= f64::from(u32::MAX)) {
                return Err(IoError::Invalid(format!(
                    "parameter turns = {value} must be an integer >= 1"
                )));
            }
            l.turns = value as u32;
            Ok(())
        }
        _ => match &mut l.design {
            Some(d) => {
                d.gap = value;
                Ok(())
            }
            None => Err(IoError::Invalid(format!(
                "parameter {param} needs magnetics design inputs (study.inductor.design)"
            ))),
        },
    }
}

/// A copy of `project` with [`set_parameter`] applied.
///
/// # Errors
///
/// As [`set_parameter`].
pub fn with_parameter(
    project: &Project,
    param: ProjectParameter,
    value: f64,
) -> Result<Project, IoError> {
    let mut p = project.clone();
    set_parameter(&mut p, param, value)?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_match_serde() {
        for p in ProjectParameter::ALL {
            assert_eq!(ProjectParameter::from_name(p.name()), Some(p));
            assert_eq!(
                serde_json::to_value(p).unwrap(),
                serde_json::Value::from(p.name())
            );
        }
        assert_eq!(ProjectParameter::from_name("f_sw"), None);
    }

    /// The registry links of every template agree with `set_parameter`: setting a linked
    /// parameter changes exactly the registry field (explicit mapping for buck, half bridge
    /// and B6, registry mapping for the v2.3.0 templates).
    #[test]
    fn registry_links_match_set_parameter() {
        use crate::{template_default_project, template_value};
        for t in TemplateTopology::ALL {
            let project = template_default_project(t);
            for p in t.info().parameters {
                let Some(param) = p.parameter else { continue };
                let x = 0.123;
                let q = with_parameter(&project, param, x).unwrap();
                assert_eq!(template_value(&q.study, p.key), Some(x), "{t}.{}", p.key);
            }
            for param in ProjectParameter::ALL {
                let linked = t
                    .info()
                    .parameters
                    .iter()
                    .any(|p| p.parameter == Some(param));
                let other = matches!(
                    param,
                    ProjectParameter::AmbientTemperature
                        | ProjectParameter::SinkResistance
                        | ProjectParameter::Turns
                        | ProjectParameter::AirGap
                );
                if !linked && !other {
                    assert!(
                        with_parameter(&project, param, 1.0).is_err(),
                        "{t} must not take {param}"
                    );
                }
            }
        }
    }
}
