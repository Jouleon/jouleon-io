//! Evaluation glue of the dual active bridge study ([`Study::Dab`]): resolve the eight
//! MOSFET placements and the thermal setup and call `jouleon_core::topology::DabOperatingPoint`
//! (analytic mode) or `jouleon_core::circuit::templates::DabTemplate` (switching / shooting
//! modes). This module only maps data; every formula is in `jouleon-core`.

use jouleon_core::circuit::templates::{DabTemplate, PeriodicTemplate, TemplateDevice};
use jouleon_core::losses::MosfetParams;
use jouleon_core::thermal::{HeatsinkDevice, SharedHeatsink, ThermalPath};
use jouleon_core::topology::DabOperatingPoint;
use jouleon_library::{Library, Switch};

use crate::evaluate::{
    eta, junction_case, library_mosfet, options, per_device_r_th_ja, switch_result, ProjectResult,
};
use crate::{IoError, Project, SimulationMode, ThermalSetup};

/// Placement ids of the eight switches in core position order (primary a upper, a lower,
/// b upper, b lower, then the secondary bridge in the same order).
pub(crate) fn dab_ids(primary: &[String; 4], secondary: &[String; 4]) -> Vec<String> {
    primary.iter().chain(secondary).cloned().collect()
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
pub(crate) fn dab_switches(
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
pub(crate) enum DabThermal {
    /// R_th,ja in K/W per position.
    PerDevice(Vec<f64>),
    /// All eight switches on one heat sink, device k = position k.
    Shared(SharedHeatsink),
}

/// The thermal setup of the eight switches (`ids`, library Z_th,jc of `switches`) and T_a.
pub(crate) fn dab_thermal(
    project: &Project,
    ids: &[String],
    switches: &[Switch],
) -> Result<(DabThermal, f64), IoError> {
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
            Ok((DabThermal::PerDevice(r), *t_ambient))
        }
        ThermalSetup::SharedHeatsink {
            t_ambient,
            r_sink_ambient,
            devices: mounts,
        } => {
            if mounts.len() != ids.len() {
                return Err(IoError::Unsupported(format!(
                    "DAB heat sink with {} devices: jouleon-core needs exactly the {} switches \
                     of the study on it",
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
            Ok((DabThermal::Shared(sink), *t_ambient))
        }
    }
}

/// Analytic mode (mode 1) of a DAB study.
pub(crate) fn analytic(
    project: &Project,
    components: &Library,
    op: &DabOperatingPoint,
    primary: &[String; 4],
    secondary: &[String; 4],
) -> Result<ProjectResult, IoError> {
    let ids = dab_ids(primary, secondary);
    let switches = dab_switches(project, components, &ids)?;
    let (thermal, t_a) = dab_thermal(project, &ids, &switches)?;
    let params: Vec<MosfetParams> = switches.iter().map(|s| s.electrical.clone()).collect();
    let calc = IoError::Calculation;
    let (losses, t_j, t_sink) = match thermal {
        DabThermal::PerDevice(r) => {
            let res = op
                .losses_coupled(&params, &r, t_a, &options())
                .map_err(calc)?;
            (res.losses, res.t_j, None)
        }
        DabThermal::Shared(sink) => {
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
        efficiency: eta(op.p_out(), total)?,
        t_sink,
        mode: SimulationMode::Analytic,
        periodic: None,
        inductor: None,
        capacitor: None,
        warnings: Vec::new(),
        clamp_loss: None,
    })
}

/// The DAB study as the core's periodic template: (template, R_th,ja per device in K/W,
/// placement ids in device order).
pub(crate) fn template(
    project: &Project,
    components: &Library,
    op: &DabOperatingPoint,
    primary: &[String; 4],
    secondary: &[String; 4],
) -> Result<(PeriodicTemplate, Vec<f64>, Vec<String>), IoError> {
    let ids = dab_ids(primary, secondary);
    let switches = dab_switches(project, components, &ids)?;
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
    let t = DabTemplate::from_operating_point(op, devices).map_err(IoError::Calculation)?;
    Ok((PeriodicTemplate::Dab(t), r_th_ja, ids))
}
