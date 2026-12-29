//! Data mapping of the flyback and push-pull studies (V23-CORE-05): part resolution, thermal
//! network of the study's devices and the mode-1 evaluation. Every loss and temperature
//! formula is in `jouleon-core` (`topology::flyback`, `topology::push_pull`,
//! `coupling::solve_network_coupled`); this module only maps data.

use jouleon_core::losses::{DiodeParams, Losses, MosfetParams};
use jouleon_core::thermal::{Foster, HeatsinkDevice, SharedHeatsink, ThermalNetwork, ThermalPath};
use jouleon_core::topology::FlybackOperatingPoint;
use jouleon_library::Library;

use crate::evaluate::{
    diode_result, junction_case, library_igbt, library_mosfet, switch_result, DeviceResult,
    ProjectResult,
};
use crate::{IoError, PartKind, Project, PushPullPoint, SimulationMode, ThermalSetup};

/// A resolved device of the study: placement id, whether it is a diode position (its
/// second loss term is reverse recovery), and its junction-to-case model (library).
pub(crate) struct Placed {
    pub id: String,
    pub is_diode: bool,
    pub z_th_jc: Foster,
}

/// The primary MOSFET of the placement `id` for `role`.
pub(crate) fn switch(
    project: &Project,
    components: &Library,
    role: &str,
    id: &str,
) -> Result<(MosfetParams, Placed), IoError> {
    let s = library_mosfet(project, components, role, id)?;
    Ok((
        s.electrical,
        Placed {
            id: id.into(),
            is_diode: false,
            z_th_jc: s.z_th_jc,
        },
    ))
}

/// The rectifier of the placement `id` for `role`: a `diode` placement (its library diode)
/// or a `mosfet` placement as synchronous rectifier
/// (`DiodeParams::synchronous_rectifier` of the core).
pub(crate) fn rectifier(
    project: &Project,
    components: &Library,
    role: &str,
    id: &str,
) -> Result<(DiodeParams, Placed), IoError> {
    let kind = project
        .part(id)
        .ok_or_else(|| IoError::Invalid(format!("{role} refers to unknown part \"{id}\"")))?
        .kind;
    let placed = |z: Foster| Placed {
        id: id.into(),
        is_diode: true,
        z_th_jc: z,
    };
    match kind {
        PartKind::Mosfet => {
            let s = library_mosfet(project, components, role, id)?;
            Ok((
                DiodeParams::synchronous_rectifier(&s.electrical),
                placed(s.z_th_jc),
            ))
        }
        _ => {
            let r = library_igbt(project, components, role, id, PartKind::Diode)?;
            let d = r
                .diode_params()
                .map_err(|e| IoError::Invalid(format!("library: {e}")))?;
            Ok((d, placed(r.diode.z_th_jc)))
        }
    }
}

/// Steady-state thermal network of `devices` (node k = junction of device k) and T_a in °C:
/// per-device paths R_th,jc + r_case_ambient to ambient, or one shared heat sink with
/// exactly these devices (`SharedHeatsink::network` of the core). Returns the heat-sink node
/// for a shared sink.
pub(crate) fn network(
    project: &Project,
    devices: &[Placed],
) -> Result<(ThermalNetwork, f64, Option<usize>), IoError> {
    let no_entry = |id: &str| IoError::Invalid(format!("part \"{id}\" has no thermal entry"));
    for (k, d) in devices.iter().enumerate() {
        if devices[..k].iter().any(|o| o.id == d.id) {
            return Err(IoError::Invalid(format!(
                "part \"{}\" is placed in two positions of the study",
                d.id
            )));
        }
    }
    match &project.thermal {
        ThermalSetup::PerDevice {
            t_ambient,
            devices: entries,
        } => {
            let mut net = ThermalNetwork::new(devices.len());
            for (k, d) in devices.iter().enumerate() {
                let e = entries
                    .iter()
                    .find(|e| e.part == d.id)
                    .ok_or_else(|| no_entry(&d.id))?;
                let path = ThermalPath {
                    junction_case: junction_case(&e.junction_case, &d.z_th_jc)?,
                    r_case_sink: e.r_case_ambient,
                    r_sink_ambient: 0.0,
                };
                net.add_resistance(Some(k), None, path.r_th_ja())
                    .map_err(IoError::Calculation)?;
            }
            Ok((net, *t_ambient, None))
        }
        ThermalSetup::SharedHeatsink {
            t_ambient,
            r_sink_ambient,
            devices: mounts,
        } => {
            if mounts.len() != devices.len() {
                return Err(IoError::Unsupported(format!(
                    "heat sink with {} devices: the study needs exactly its {} devices on it",
                    mounts.len(),
                    devices.len()
                )));
            }
            let devs = devices
                .iter()
                .map(|d| {
                    let m = mounts
                        .iter()
                        .find(|m| m.part == d.id)
                        .ok_or_else(|| no_entry(&d.id))?;
                    Ok(HeatsinkDevice {
                        junction_case: junction_case(&m.junction_case, &d.z_th_jc)?,
                        r_case_sink: m.r_case_sink,
                    })
                })
                .collect::<Result<Vec<_>, IoError>>()?;
            let sink = SharedHeatsink {
                devices: devs,
                r_sink_ambient: *r_sink_ambient,
            };
            let net = sink.network().map_err(IoError::Calculation)?;
            Ok((net, *t_ambient, Some(sink.sink_node())))
        }
    }
}

/// Coupled mode-1 evaluation: `loss_at(t_j)` returns the per-device losses (study order) at
/// the junction temperatures; solved by the core's `solve_network_coupled`. Returns the
/// device results (with T_j) and the heat-sink temperature.
fn coupled(
    project: &Project,
    devices: &[Placed],
    mut loss_at: impl FnMut(&[f64]) -> jouleon_core::Result<Vec<Losses>>,
) -> Result<(Vec<DeviceResult>, Option<f64>), IoError> {
    let (net, t_a, sink) = network(project, devices)?;
    let nodes: Vec<usize> = (0..devices.len()).collect();
    let r = jouleon_core::coupling::solve_network_coupled(
        &net,
        &nodes,
        |t| Ok(loss_at(t)?.iter().map(Losses::total).collect()),
        t_a,
        &jouleon_core::coupling::FixedPointOptions::default(),
    )
    .map_err(IoError::Calculation)?;
    let t_j = r.node_temperatures[..devices.len()].to_vec();
    let losses = loss_at(&t_j).map_err(IoError::Calculation)?;
    let results = devices
        .iter()
        .zip(&losses)
        .zip(&t_j)
        .map(|((d, l), &t)| match d.is_diode {
            true => diode_result(&d.id, l, t),
            false => switch_result(&d.id, l, t, None),
        })
        .collect();
    Ok((results, sink.map(|s| r.node_temperatures[s])))
}

fn result(
    devices: Vec<DeviceResult>,
    total: f64,
    p_out: jouleon_core::Result<f64>,
    t_sink: Option<f64>,
    clamp_loss: Option<f64>,
) -> Result<ProjectResult, IoError> {
    let p_out = p_out.map_err(IoError::Calculation)?;
    Ok(ProjectResult {
        devices,
        total_loss: total,
        efficiency: jouleon_core::topology::efficiency(p_out, total).ok(),
        t_sink,
        mode: SimulationMode::Analytic,
        periodic: None,
        inductor: None,
        capacitor: None,
        warnings: Vec::new(),
        clamp_loss,
    })
}

/// Resolved parts of a flyback study: switch, rectifier and their placements.
pub(crate) fn flyback_parts(
    project: &Project,
    components: &Library,
    switch_id: &str,
    rectifier_id: &str,
) -> Result<(MosfetParams, DiodeParams, Vec<Placed>), IoError> {
    let (s, ps) = switch(project, components, "study.switch", switch_id)?;
    let (r, pr) = rectifier(project, components, "study.rectifier", rectifier_id)?;
    Ok((s, r, vec![ps, pr]))
}

/// Mode 1 of a flyback study (`FlybackOperatingPoint::losses` of the core, coupled).
pub(crate) fn analytic_flyback(
    project: &Project,
    components: &Library,
    op: &FlybackOperatingPoint,
    switch_id: &str,
    rectifier_id: &str,
) -> Result<ProjectResult, IoError> {
    let (s, r, placed) = flyback_parts(project, components, switch_id, rectifier_id)?;
    let (mut devices, t_sink) = coupled(project, &placed, |t| {
        let l = op.losses(&s, &r, (t[0], t[1]))?;
        Ok(vec![l.switch, l.rectifier])
    })?;
    devices[0].turn_on = op.turn_on_basis(&s, &r).map_err(IoError::Calculation)?;
    // The core's total (semiconductors + clamp) at the final junction temperatures.
    let l = op
        .losses(&s, &r, (devices[0].t_j, devices[1].t_j))
        .map_err(IoError::Calculation)?;
    result(devices, l.total(), op.p_out(), t_sink, Some(l.p_clamp))
}

/// Resolved parts of a push-pull study: switches a, b, rectifiers a, b and the placements in
/// that order.
pub(crate) type PushPullParts = ([MosfetParams; 2], [DiodeParams; 2], Vec<Placed>);

/// The resolved parts ([`PushPullParts`]) of a push-pull study.
pub(crate) fn push_pull_parts(
    project: &Project,
    components: &Library,
    switches: &[String; 2],
    rectifiers: &[String; 2],
) -> Result<PushPullParts, IoError> {
    let (s0, p0) = switch(project, components, "study.switches[0]", &switches[0])?;
    let (s1, p1) = switch(project, components, "study.switches[1]", &switches[1])?;
    let (r0, p2) = rectifier(project, components, "study.rectifier[0]", &rectifiers[0])?;
    let (r1, p3) = rectifier(project, components, "study.rectifier[1]", &rectifiers[1])?;
    Ok(([s0, s1], [r0, r1], vec![p0, p1, p2, p3]))
}

/// Mode 1 of a push-pull study ([`PushPullPoint::losses`], coupled).
pub(crate) fn analytic_push_pull(
    project: &Project,
    components: &Library,
    op: &PushPullPoint,
    switches: &[String; 2],
    rectifiers: &[String; 2],
) -> Result<ProjectResult, IoError> {
    let (s, r, placed) = push_pull_parts(project, components, switches, rectifiers)?;
    let losses = |t: &[f64]| op.losses(&s, &r, [t[0], t[1], t[2], t[3]]);
    let (mut devices, t_sink) = coupled(project, &placed, |t| {
        let l = losses(t)?;
        Ok(vec![
            l.switches[0],
            l.switches[1],
            l.rectifiers[0],
            l.rectifiers[1],
        ])
    })?;
    let basis = op.turn_on_basis([&s[0], &s[1]], [&r[0], &r[1]]);
    let basis = basis.map_err(IoError::Calculation)?;
    for (d, b) in devices.iter_mut().zip(basis) {
        d.turn_on = b;
    }
    let t: Vec<f64> = devices.iter().map(|d| d.t_j).collect();
    let l = losses(&t).map_err(IoError::Calculation)?;
    let clamp = op.leakage().and_then(|l| op.clamp_loss(l));
    let clamp = clamp.map_err(IoError::Calculation)?;
    result(devices, l.total() + clamp, op.p_out(), t_sink, Some(clamp))
}
