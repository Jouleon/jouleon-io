//! Evaluation of a project's study: resolve parts in `jouleon-library`, map the thermal setup
//! to `jouleon-core` types and call the core's coupled loss functions.
//!
//! This module only maps data. Every loss, temperature and thermal-network formula lives in
//! `jouleon-core`; the totals are the core's own `total()` values.

use jouleon_core::coupling::FixedPointOptions;
use jouleon_core::losses::{DiodeParams, IgbtParams, Losses};
use jouleon_core::thermal::{Foster, HeatsinkDevice, SharedHeatsink, ThermalPath};
use jouleon_library::{IgbtRecord, Switch};
use serde::{Deserialize, Serialize};

use crate::{IoError, JunctionCase, PartKind, PartRef, Project, Study, ThermalSetup};

/// Result of [`evaluate`] for one placed device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceResult {
    /// [`PartRef::id`] of the placement.
    pub part: String,
    /// Conduction loss in W.
    pub conduction: f64,
    /// Switching (turn-on + turn-off) loss in W; 0 for a diode.
    pub switching: f64,
    /// Reverse-recovery loss in W; 0 for a switch (the MOSFET models of buck and half bridge
    /// do not include reverse recovery).
    pub reverse_recovery: f64,
    /// Junction temperature in °C at the electro-thermal steady state.
    pub t_j: f64,
}

/// Result of [`evaluate`] for a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectResult {
    /// One entry per device of the study, in study order: buck / half bridge high side, low
    /// side; B6 the six IGBTs, then the six diodes (order of [`Study::B6`]).
    pub devices: Vec<DeviceResult>,
    /// Total loss of the study's devices in W (the core's `total()` of the topology result).
    pub total_loss: f64,
    /// Efficiency P_out / (P_out + P_loss), dimensionless. `None` while `jouleon-core` does
    /// not define the output power of the topology (it does not for any topology yet; this
    /// crate does not compute it itself).
    pub efficiency: Option<f64>,
    /// Heat-sink temperature in °C for a shared heat sink, `None` for per-device paths.
    pub t_sink: Option<f64>,
}

/// Evaluates the study of `project` at its electro-thermal steady state.
///
/// Parts are resolved in the built-in `jouleon-library`: `mosfet` placements by
/// `jouleon_library::find`, `igbt` and `diode` placements by `jouleon_library::find_igbt` (a
/// `diode` placement uses the antiparallel diode of that IGBT record). The junction-to-case
/// model is the placement's `junction_case` override or else the library part's Z_th,jc.
///
/// Supported combinations and the core function called:
///
/// - buck, per-device thermal: `BuckOperatingPoint::losses_coupled` with
///   R_th,ja = `ThermalPath::r_th_ja` (Z_th,jc + `r_case_ambient`);
/// - half bridge, per-device thermal: `HalfBridgeOperatingPoint::losses_coupled`, same mapping;
/// - B6, shared heat sink holding exactly the 12 devices of the study:
///   `B6OperatingPoint::losses_coupled` with default `FixedPointOptions`.
///
/// # Errors
///
/// - [`IoError::Invalid`]: [`Project::validate`] fails, a library id is unknown, a placement's
///   kind does not fit its role in the study or the library record, a device has no thermal
///   entry, a role uses one placement twice, B6 placements use different library parts, or a
///   library record lacks loss data.
/// - [`IoError::Unsupported`]: buck / half bridge on a shared heat sink, B6 with per-device
///   paths or with extra devices on the heat sink (not offered by `jouleon-core` yet).
/// - [`IoError::Calculation`]: the core rejects the values or does not converge.
///
/// Never panics.
pub fn evaluate(project: &Project) -> Result<ProjectResult, IoError> {
    project.validate()?;
    match &project.study {
        Study::Buck {
            operating_point: op,
            high_side,
            low_side,
        } => {
            let (hs, ls, r_th_ja, t_a) = mosfet_pair(project, high_side, low_side)?;
            let r = op
                .losses_coupled(&hs.electrical, &ls.electrical, r_th_ja, t_a)
                .map_err(IoError::Calculation)?;
            Ok(ProjectResult {
                devices: vec![
                    switch_result(high_side, &r.losses.high_side, r.t_j_high_side),
                    switch_result(low_side, &r.losses.low_side, r.t_j_low_side),
                ],
                total_loss: r.losses.total(),
                efficiency: None,
                t_sink: None,
            })
        }
        Study::HalfBridge {
            operating_point: op,
            high_side,
            low_side,
        } => {
            let (hs, ls, r_th_ja, t_a) = mosfet_pair(project, high_side, low_side)?;
            let r = op
                .losses_coupled(&hs.electrical, &ls.electrical, r_th_ja, t_a)
                .map_err(IoError::Calculation)?;
            Ok(ProjectResult {
                devices: vec![
                    switch_result(high_side, &r.losses.high_side.losses, r.t_j_high_side),
                    switch_result(low_side, &r.losses.low_side.losses, r.t_j_low_side),
                ],
                total_loss: r.losses.total(),
                efficiency: None,
                t_sink: None,
            })
        }
        Study::B6 {
            operating_point: op,
            igbts,
            diodes,
        } => {
            let (igbt, diode, sink, t_a) = b6_setup(project, igbts, diodes)?;
            let r = op
                .losses_coupled(&igbt, &diode, &sink, t_a, &FixedPointOptions::default())
                .map_err(IoError::Calculation)?;
            let ids = igbts.iter().chain(diodes.iter());
            let devices = ids
                .zip(r.devices.iter().zip(&r.temperatures.t_j))
                .enumerate()
                .map(|(k, (id, (l, &t_j)))| {
                    if k < igbts.len() {
                        switch_result(id, l, t_j)
                    } else {
                        // The core reports the diode's recovery loss as `switching`.
                        DeviceResult {
                            part: id.clone(),
                            conduction: l.conduction,
                            switching: 0.0,
                            reverse_recovery: l.switching,
                            t_j,
                        }
                    }
                })
                .collect();
            Ok(ProjectResult {
                devices,
                total_loss: r.total(),
                efficiency: None,
                t_sink: Some(r.temperatures.t_sink),
            })
        }
    }
}

fn switch_result(id: &str, l: &Losses, t_j: f64) -> DeviceResult {
    DeviceResult {
        part: id.into(),
        conduction: l.conduction,
        switching: l.switching,
        reverse_recovery: 0.0,
        t_j,
    }
}

fn invalid(m: String) -> IoError {
    IoError::Invalid(m)
}

/// The placement `id` (validated to exist), checked to be of `kind` for `role`.
fn placement<'a>(
    project: &'a Project,
    role: &str,
    id: &str,
    kind: PartKind,
) -> Result<&'a PartRef, IoError> {
    let p = project
        .part(id)
        .ok_or_else(|| invalid(format!("{role} refers to unknown part \"{id}\"")))?;
    if p.kind != kind {
        return Err(invalid(format!(
            "{role}: part \"{id}\" is of kind {:?}, the study needs {kind:?}",
            p.kind
        )));
    }
    Ok(p)
}

/// Library MOSFET of a `mosfet` placement.
fn library_mosfet(project: &Project, role: &str, id: &str) -> Result<Switch, IoError> {
    let p = placement(project, role, id, PartKind::Mosfet)?;
    match jouleon_library::find(&p.library_id) {
        Some(s) => Ok(s),
        None if jouleon_library::find_igbt(&p.library_id).is_some() => Err(invalid(format!(
            "{role}: part \"{id}\" has kind mosfet but library part \"{}\" is an IGBT",
            p.library_id
        ))),
        None => Err(invalid(format!(
            "{role}: part \"{id}\": unknown library part \"{}\"",
            p.library_id
        ))),
    }
}

/// Library IGBT record of an `igbt` or `diode` placement.
fn library_igbt(
    project: &Project,
    role: &str,
    id: &str,
    kind: PartKind,
) -> Result<IgbtRecord, IoError> {
    let p = placement(project, role, id, kind)?;
    match jouleon_library::find_igbt(&p.library_id) {
        Some(r) => Ok(r),
        None if jouleon_library::find(&p.library_id).is_some() => Err(invalid(format!(
            "{role}: part \"{id}\" has kind {kind:?} but library part \"{}\" is a MOSFET",
            p.library_id
        ))),
        None => Err(invalid(format!(
            "{role}: part \"{id}\": unknown library part \"{}\"",
            p.library_id
        ))),
    }
}

/// Junction-to-case model: the project override, or else the library model.
fn junction_case(over: &Option<JunctionCase>, library: &Foster) -> Result<Foster, IoError> {
    match over {
        None => Ok(library.clone()),
        Some(JunctionCase::Foster(f)) => Ok(f.clone()),
        Some(JunctionCase::Cauer(c)) => c.to_foster().map_err(IoError::Calculation),
    }
}

type MosfetPair = (Switch, Switch, (f64, f64), f64);

/// Both MOSFETs of a buck / half bridge with their R_th,ja in K/W and T_a in °C.
fn mosfet_pair(project: &Project, high_side: &str, low_side: &str) -> Result<MosfetPair, IoError> {
    if high_side == low_side {
        return Err(invalid(format!(
            "study.high_side and study.low_side both use part \"{high_side}\""
        )));
    }
    let hs = library_mosfet(project, "study.high_side", high_side)?;
    let ls = library_mosfet(project, "study.low_side", low_side)?;
    let ThermalSetup::PerDevice { t_ambient, devices } = &project.thermal else {
        return Err(IoError::Unsupported(
            "buck and half bridge on a shared heat sink (jouleon-core offers per-device \
             thermal paths only for these topologies)"
                .into(),
        ));
    };
    let r_th_ja = |role: &str, id: &str, lib: &Foster| -> Result<f64, IoError> {
        let d = devices
            .iter()
            .find(|d| d.part == id)
            .ok_or_else(|| invalid(format!("{role}: part \"{id}\" has no thermal entry")))?;
        let path = ThermalPath {
            junction_case: junction_case(&d.junction_case, lib)?,
            r_case_sink: d.r_case_ambient,
            r_sink_ambient: 0.0,
        };
        Ok(path.r_th_ja())
    };
    let r = (
        r_th_ja("study.high_side", high_side, &hs.z_th_jc)?,
        r_th_ja("study.low_side", low_side, &ls.z_th_jc)?,
    );
    Ok((hs, ls, r, *t_ambient))
}

type B6Setup = (IgbtParams, DiodeParams, SharedHeatsink, f64);

/// Device parameters and the 12-device heat sink of a B6 study.
fn b6_setup(
    project: &Project,
    igbts: &[String; 6],
    diodes: &[String; 6],
) -> Result<B6Setup, IoError> {
    let ThermalSetup::SharedHeatsink {
        t_ambient,
        r_sink_ambient,
        devices: mounts,
    } = &project.thermal
    else {
        return Err(IoError::Unsupported(
            "B6 with per-device thermal paths (jouleon-core offers the B6 on a shared heat \
             sink only)"
                .into(),
        ));
    };
    if mounts.len() != igbts.len() + diodes.len() {
        return Err(IoError::Unsupported(format!(
            "B6 heat sink with {} devices: jouleon-core needs exactly the 12 devices of the \
             study on it",
            mounts.len()
        )));
    }
    let mut records: Vec<(IgbtRecord, &str)> = Vec::with_capacity(12);
    for (k, id) in igbts.iter().enumerate() {
        let role = format!("study.igbts[{k}]");
        records.push((library_igbt(project, &role, id, PartKind::Igbt)?, id));
    }
    for (k, id) in diodes.iter().enumerate() {
        let role = format!("study.diodes[{k}]");
        records.push((library_igbt(project, &role, id, PartKind::Diode)?, id));
    }
    for group in [&records[..6], &records[6..]] {
        if let Some((r, id)) = group.iter().find(|(r, _)| r.id != group[0].0.id) {
            return Err(invalid(format!(
                "B6 part \"{id}\" uses library part \"{}\" but \"{}\" uses \"{}\": the core \
                 model needs identical devices",
                r.id, group[0].1, group[0].0.id
            )));
        }
    }
    let lib = |e: jouleon_library::LibraryError| invalid(format!("library: {e}"));
    let igbt = records[0].0.igbt_params().map_err(lib)?;
    let diode = records[6].0.diode_params().map_err(lib)?;
    let devices = records
        .iter()
        .enumerate()
        .map(|(k, (r, id))| {
            let m = mounts
                .iter()
                .find(|m| m.part == *id)
                .ok_or_else(|| invalid(format!("B6 part \"{id}\" has no thermal entry")))?;
            let lib_z = if k < 6 {
                &r.igbt.z_th_jc
            } else {
                &r.diode.z_th_jc
            };
            Ok(HeatsinkDevice {
                junction_case: junction_case(&m.junction_case, lib_z)?,
                r_case_sink: m.r_case_sink,
            })
        })
        .collect::<Result<Vec<_>, IoError>>()?;
    let sink = SharedHeatsink {
        devices,
        r_sink_ambient: *r_sink_ambient,
    };
    Ok((igbt, diode, sink, *t_ambient))
}
