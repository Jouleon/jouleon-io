//! Evaluation glue of the resonant converter studies ([`Study::Cllc`],
//! [`Study::BidirectionalCll`]): resolve the eight MOSFET placements and the thermal setup and
//! call `jouleon_core::topology::{CllcOperatingPoint, BidirectionalCllOperatingPoint}`
//! (analytic mode, exact steady state of the ideal switched circuit with the on-resistances) or the core's `CllcTemplate` /
//! `BidirectionalCllTemplate` (switching / shooting modes). This module only maps data; every
//! formula is in `jouleon-core`.

use jouleon_core::circuit::templates::{
    BidirectionalCllTemplate, CllcTemplate, PeriodicTemplate, TemplateDevice,
};
use jouleon_core::coupling::FixedPointOptions;
use jouleon_core::losses::MosfetParams;
use jouleon_core::thermal::{HeatsinkDevice, SharedHeatsink, ThermalPath};
use jouleon_core::topology::{
    BidirectionalCllOperatingPoint, CllcOperatingPoint, ResonantExactLosses,
    ResonantExactSharedHeatsinkResult, ResonantExactThermalResult, ResonantSteadyState,
};
use jouleon_library::{Library, Switch};

use crate::evaluate::{
    eta, junction_case, library_mosfet, options, per_device_r_th_ja, switch_result, ProjectResult,
};
use crate::{IoError, Project, SimulationMode, Study, ThermalSetup};

/// The operating point of a resonant study.
#[derive(Clone, Copy)]
pub(crate) enum ResonantOp<'a> {
    Cllc(&'a CllcOperatingPoint),
    BidirectionalCll(&'a BidirectionalCllOperatingPoint),
}

/// The resonant study's operating point and its eight placement ids in core position order
/// (primary a upper, a lower, b upper, b lower, then the secondary bridge in the same order);
/// `None` for other studies.
pub(crate) fn resonant_study(study: &Study) -> Option<(ResonantOp<'_>, Vec<String>)> {
    match study {
        Study::Cllc {
            operating_point,
            primary,
            secondary,
            ..
        } => Some((
            ResonantOp::Cllc(operating_point),
            primary.iter().chain(secondary).cloned().collect(),
        )),
        Study::BidirectionalCll {
            operating_point,
            primary,
            secondary,
            ..
        } => Some((
            ResonantOp::BidirectionalCll(operating_point),
            primary.iter().chain(secondary).cloned().collect(),
        )),
        _ => None,
    }
}

impl ResonantOp<'_> {
    /// Exact steady state with the path resistances of the bridges in Ω (primary, secondary).
    fn steady_state(self, r_1: f64, r_2: f64) -> jouleon_core::Result<ResonantSteadyState> {
        match self {
            ResonantOp::Cllc(o) => o.steady_state(r_1, r_2),
            ResonantOp::BidirectionalCll(o) => o.steady_state(r_1, r_2),
        }
    }

    /// Power into V_2 in W with ideal switches, signed: > 0 forward, < 0 reverse. The
    /// on-resistances lower it, near the resonance by several per cent ([`output_power`]).
    pub(crate) fn p_out(self) -> jouleon_core::Result<f64> {
        Ok(self.steady_state(0.0, 0.0)?.p_out)
    }

    /// Switching frequency in Hz.
    pub(crate) fn f_sw(self) -> f64 {
        match self {
            ResonantOp::Cllc(o) => o.f_sw,
            ResonantOp::BidirectionalCll(o) => o.f_sw,
        }
    }

    /// Mode-1 losses of the eight switches (position order) at junction temperatures `t_j` (°C).
    pub(crate) fn losses(
        self,
        switches: &[MosfetParams],
        t_j: &[f64],
    ) -> jouleon_core::Result<ResonantExactLosses> {
        match self {
            ResonantOp::Cllc(o) => o.exact_losses(switches, t_j),
            ResonantOp::BidirectionalCll(o) => o.exact_losses(switches, t_j),
        }
    }

    fn losses_coupled(
        self,
        switches: &[MosfetParams],
        r_th_ja: &[f64],
        t_a: f64,
        options: &FixedPointOptions,
    ) -> jouleon_core::Result<ResonantExactThermalResult> {
        match self {
            ResonantOp::Cllc(o) => o.exact_losses_coupled(switches, r_th_ja, t_a, options),
            ResonantOp::BidirectionalCll(o) => {
                o.exact_losses_coupled(switches, r_th_ja, t_a, options)
            }
        }
    }

    fn losses_coupled_shared_heatsink(
        self,
        switches: &[MosfetParams],
        sink: &SharedHeatsink,
        t_a: f64,
        options: &FixedPointOptions,
    ) -> jouleon_core::Result<ResonantExactSharedHeatsinkResult> {
        match self {
            ResonantOp::Cllc(o) => {
                o.exact_losses_coupled_shared_heatsink(switches, sink, t_a, options)
            }
            ResonantOp::BidirectionalCll(o) => {
                o.exact_losses_coupled_shared_heatsink(switches, sink, t_a, options)
            }
        }
    }

    /// The core template with `devices` (defaults of `from_operating_point`).
    fn template(self, devices: Vec<TemplateDevice>) -> jouleon_core::Result<PeriodicTemplate> {
        Ok(match self {
            ResonantOp::Cllc(o) => {
                PeriodicTemplate::Cllc(CllcTemplate::from_operating_point(o, devices)?)
            }
            ResonantOp::BidirectionalCll(o) => PeriodicTemplate::BidirectionalCll(
                BidirectionalCllTemplate::from_operating_point(o, devices)?,
            ),
        })
    }
}

/// Field path of switch position `k` for messages.
fn role(k: usize) -> String {
    if k < 4 {
        format!("study.primary[{k}]")
    } else {
        format!("study.secondary[{}]", k - 4)
    }
}

/// The library MOSFETs of the eight positions (distinct placements required).
pub(crate) fn resonant_switches(
    project: &Project,
    components: &Library,
    ids: &[String],
) -> Result<Vec<Switch>, IoError> {
    for (k, id) in ids.iter().enumerate() {
        if let Some(j) = ids[..k].iter().position(|x| x == id) {
            return Err(IoError::Invalid(format!(
                "{} and {} both use part \"{id}\"",
                role(j),
                role(k)
            )));
        }
    }
    ids.iter()
        .enumerate()
        .map(|(k, id)| library_mosfet(project, components, &role(k), id))
        .collect()
}

/// Thermal setup of the eight switches.
pub(crate) enum ResonantThermal {
    /// R_th,ja in K/W per position.
    PerDevice(Vec<f64>),
    /// All eight switches on one heat sink, device k = position k.
    Shared(SharedHeatsink),
}

/// The thermal setup of the eight switches (`ids`, library Z_th,jc of `switches`) and T_a.
pub(crate) fn resonant_thermal(
    project: &Project,
    ids: &[String],
    switches: &[Switch],
) -> Result<(ResonantThermal, f64), IoError> {
    match &project.thermal {
        ThermalSetup::PerDevice { t_ambient, devices } => {
            let r = ids
                .iter()
                .zip(switches)
                .enumerate()
                .map(|(k, (id, s))| {
                    let d = devices.iter().find(|d| &d.part == id).ok_or_else(|| {
                        IoError::Invalid(format!("{}: part \"{id}\" has no thermal entry", role(k)))
                    })?;
                    let path = ThermalPath {
                        junction_case: junction_case(&d.junction_case, &s.z_th_jc)?,
                        r_case_sink: d.r_case_ambient,
                        r_sink_ambient: 0.0,
                    };
                    Ok(path.r_th_ja())
                })
                .collect::<Result<Vec<f64>, IoError>>()?;
            Ok((ResonantThermal::PerDevice(r), *t_ambient))
        }
        ThermalSetup::SharedHeatsink {
            t_ambient,
            r_sink_ambient,
            devices: mounts,
        } => {
            if mounts.len() != ids.len() {
                return Err(IoError::Unsupported(format!(
                    "resonant converter heat sink with {} devices: jouleon-core needs exactly \
                     the {} switches of the study on it",
                    mounts.len(),
                    ids.len()
                )));
            }
            let devices = ids
                .iter()
                .zip(switches)
                .enumerate()
                .map(|(k, (id, s))| {
                    let m = mounts.iter().find(|m| &m.part == id).ok_or_else(|| {
                        IoError::Invalid(format!("{}: part \"{id}\" has no thermal entry", role(k)))
                    })?;
                    Ok(HeatsinkDevice {
                        junction_case: junction_case(&m.junction_case, &s.z_th_jc)?,
                        r_case_sink: m.r_case_sink,
                    })
                })
                .collect::<Result<Vec<_>, IoError>>()?;
            let sink = SharedHeatsink {
                devices,
                r_sink_ambient: *r_sink_ambient,
            };
            Ok((ResonantThermal::Shared(sink), *t_ambient))
        }
    }
}

/// Power into V_2 in W of a resonant study at the junction temperatures `t_j` (°C, position order), signed:
/// > 0 forward, < 0 reverse; `None` where there is none.
pub(crate) fn output_power(project: &Project, components: &Library, t_j: &[f64]) -> Option<f64> {
    let (op, ids) = resonant_study(&project.study)?;
    let switches = resonant_switches(project, components, &ids).ok()?;
    let params: Vec<MosfetParams> = switches.into_iter().map(|s| s.electrical).collect();
    Some(op.losses(&params, t_j).ok()?.state.p_out)
}

/// Analytic mode (mode 1, exact steady state of the switched circuit) of a resonant study. The
/// efficiency is P/(P + P_loss) with the power P that the receiving source absorbs.
pub(crate) fn analytic(
    project: &Project,
    components: &Library,
    op: ResonantOp<'_>,
    ids: &[String],
) -> Result<ProjectResult, IoError> {
    let switches = resonant_switches(project, components, ids)?;
    let (thermal, t_a) = resonant_thermal(project, ids, &switches)?;
    let params: Vec<MosfetParams> = switches.iter().map(|s| s.electrical.clone()).collect();
    let calc = IoError::Calculation;
    let (losses, t_j, t_sink) = match thermal {
        ResonantThermal::PerDevice(r) => {
            let res = op
                .losses_coupled(&params, &r, t_a, &options())
                .map_err(calc)?;
            (res.losses, res.t_j, None)
        }
        ResonantThermal::Shared(sink) => {
            let res = op
                .losses_coupled_shared_heatsink(&params, &sink, t_a, &options())
                .map_err(calc)?;
            let t = res.temperatures;
            (res.losses, t.t_j, Some(t.t_sink))
        }
    };
    let devices = ids
        .iter()
        .zip(losses.switches.iter().zip(&t_j))
        .map(|(id, (s, &t))| switch_result(id, &s.losses, t, s.turn_on))
        .collect();
    let total = losses.total();
    Ok(ProjectResult {
        devices,
        total_loss: total,
        efficiency: eta(Ok(losses.state.p_received), total)?,
        t_sink,
        mode: SimulationMode::Analytic,
        periodic: None,
        inductor: None,
        capacitor: None,
        warnings: Vec::new(),
        clamp_loss: None,
    })
}

/// The resonant study as the core's periodic template: (template, R_th,ja per device in K/W,
/// |P| with ideal switches in W; the switching / shooting result takes its efficiency from the
/// simulated power instead).
pub(crate) fn template(
    project: &Project,
    components: &Library,
    op: ResonantOp<'_>,
    ids: &[String],
) -> Result<(PeriodicTemplate, Vec<f64>, jouleon_core::Result<f64>), IoError> {
    let switches = resonant_switches(project, components, ids)?;
    let r_th_ja = ids
        .iter()
        .zip(&switches)
        .enumerate()
        .map(|(k, (id, s))| per_device_r_th_ja(project, &role(k), id, &s.z_th_jc))
        .collect::<Result<Vec<f64>, IoError>>()?;
    let devices = switches
        .iter()
        .map(|s| TemplateDevice::Mosfet {
            params: s.electrical.clone(),
            body_diode: None,
        })
        .collect();
    let t = op.template(devices).map_err(IoError::Calculation)?;
    Ok((t, r_th_ja, op.p_out().map(f64::abs)))
}
