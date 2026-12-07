//! Mapping of a boost study ([`Study::Boost`]) to the core: the rectifier is a synchronous
//! MOSFET (placement kind `mosfet`) or a boost diode (kind `diode`, the diode of a library
//! IGBT record), the low-side switch a MOSFET. Mode 1 is
//! `jouleon_core::topology::BoostOperatingPoint::losses_coupled*`, modes 2 and 3 the core's
//! `BoostTemplate`. Only data is mapped here.

use jouleon_core::circuit::templates::{BoostTemplate, PeriodicTemplate};
use jouleon_core::losses::MosfetParams;
use jouleon_core::thermal::Foster;
use jouleon_core::topology::{BoostOperatingPoint, BoostRectifier};
use jouleon_library::Library;

use super::{
    eta, invalid, library_igbt, library_mosfet, loss_total, options, per_device_r_th_ja, required,
    switch_result, two_device_thermal, DeviceResult, MosfetThermal, ProjectResult, TemplateSetup,
};
use crate::{IoError, PartKind, Project, Simulation, SimulationMode};

/// Core parameters and library junction-to-case models of the two devices of a boost study.
pub(crate) struct BoostParts {
    /// The high-side rectifier.
    pub rectifier: BoostRectifier,
    /// The low-side switch.
    pub low_side: MosfetParams,
    /// Library Z_th,jc of the rectifier.
    pub z_rectifier: Foster,
    /// Library Z_th,jc of the low-side switch.
    pub z_low_side: Foster,
}

impl BoostParts {
    /// Whether the rectifier is a diode (its recovery loss is reported as reverse recovery).
    pub(crate) fn is_diode(&self) -> bool {
        matches!(self.rectifier, BoostRectifier::Diode(_))
    }
}

/// Resolves the placements `high_side` (kind `mosfet` or `diode`) and `low_side` (`mosfet`).
pub(crate) fn parts(
    project: &Project,
    components: &Library,
    high_side: &str,
    low_side: &str,
) -> Result<BoostParts, IoError> {
    if high_side == low_side {
        return Err(invalid(format!(
            "study.high_side and study.low_side both use part \"{high_side}\""
        )));
    }
    let ls = library_mosfet(project, components, "study.low_side", low_side)?;
    let kind = project.part(high_side).map(|p| p.kind).ok_or_else(|| {
        invalid(format!(
            "study.high_side refers to unknown part \"{high_side}\""
        ))
    })?;
    let (rectifier, z_rectifier) = if kind == PartKind::Diode {
        let r = library_igbt(project, components, "study.high_side", high_side, kind)?;
        let d = r
            .diode_params()
            .map_err(|e| invalid(format!("library: {e}")))?;
        (BoostRectifier::Diode(d), r.diode.z_th_jc.clone())
    } else {
        let hs = library_mosfet(project, components, "study.high_side", high_side)?;
        (BoostRectifier::Synchronous(hs.electrical), hs.z_th_jc)
    };
    Ok(BoostParts {
        rectifier,
        low_side: ls.electrical,
        z_rectifier,
        z_low_side: ls.z_th_jc,
    })
}

/// Analytic mode: coupled losses with per-device paths or a shared heat sink.
pub(super) fn analytic(
    project: &Project,
    components: &Library,
    op: &BoostOperatingPoint,
    high_side: &str,
    low_side: &str,
) -> Result<ProjectResult, IoError> {
    let p = parts(project, components, high_side, low_side)?;
    let (thermal, t_a) = two_device_thermal(
        project,
        (high_side, &p.z_rectifier),
        (low_side, &p.z_low_side),
    )?;
    let calc = IoError::Calculation;
    let (losses, t_j, t_sink) = match thermal {
        MosfetThermal::PerDevice(r_th_ja) => {
            let r = op
                .losses_coupled(&p.rectifier, &p.low_side, r_th_ja, t_a)
                .map_err(calc)?;
            (r.losses, (r.t_j_high_side, r.t_j_low_side), None)
        }
        MosfetThermal::Shared(sink) => {
            let r = op
                .losses_coupled_shared_heatsink(&p.rectifier, &p.low_side, &sink, t_a, &options())
                .map_err(calc)?;
            let t = &r.temperatures;
            (r.losses, (t.t_j[0], t.t_j[1]), Some(t.t_sink))
        }
    };
    let rectifier = if p.is_diode() {
        // The core reports the diode's recovery loss as `switching`.
        DeviceResult {
            part: high_side.into(),
            conduction: losses.high_side.conduction,
            switching: 0.0,
            reverse_recovery: losses.high_side.switching,
            t_j: t_j.0,
            t_j_max: None,
        }
    } else {
        switch_result(high_side, &losses.high_side, t_j.0)
    };
    let total = loss_total(losses.total(), &None, Vec::new())?;
    Ok(ProjectResult {
        devices: vec![rectifier, switch_result(low_side, &losses.low_side, t_j.1)],
        total_loss: total.total,
        efficiency: eta(op.p_out(), total.total)?,
        t_sink,
        mode: SimulationMode::Analytic,
        periodic: None,
        inductor: None,
        warnings: total.warnings,
        clamp_loss: None,
    })
}

/// Switching / shooting modes: the core's `BoostTemplate` with a constant-current load and
/// the output capacitance `simulation.c_out`.
pub(super) fn template_setup(
    project: &Project,
    components: &Library,
    sim: &Simulation,
    op: &BoostOperatingPoint,
    high_side: &str,
    low_side: &str,
    t_ambient: f64,
) -> Result<TemplateSetup, IoError> {
    let p = parts(project, components, high_side, low_side)?;
    let r_th_ja = vec![
        per_device_r_th_ja(project, "study.high_side", high_side, &p.z_rectifier)?,
        per_device_r_th_ja(project, "study.low_side", low_side, &p.z_low_side)?,
    ];
    let c_out = required(sim.c_out, "c_out", "F", "boost")?;
    let t = BoostTemplate::from_operating_point(op, c_out, &p.rectifier, &p.low_side)
        .map_err(IoError::Calculation)?;
    Ok(TemplateSetup {
        template: PeriodicTemplate::Boost(t),
        r_th_ja,
        t_ambient,
        f_sw: op.f_sw,
        p_out: op.p_out(),
        ids: vec![
            (high_side.to_string(), p.is_diode()),
            (low_side.to_string(), false),
        ],
        inductor: None,
    })
}
