//! Filter inductor and output capacitor of the template studies (since format version 15 for
//! every topology with a plain filter inductor; jouleon/jouleon#398, #399): maps the operating
//! point to the core's `InductorWaveform` and `CapacitorCurrent` and adds the losses to a
//! [`ProjectResult`]. Only data mapping; every formula lives in `jouleon-core`.

use jouleon_core::circuit::templates::{FullBridgeTemplate, PeriodicResult, PushPullTemplate};
use jouleon_core::losses::{LossBalance, LossTotal};
use jouleon_core::passives::CapacitorCurrent;
use jouleon_core::topology::InductorWaveform;
use serde::{Deserialize, Serialize};

use crate::evaluate::{
    eta, inductor_fit_range, inductor_params, inductor_result_of, inductor_t_ref,
    study_output_power, ProjectResult,
};
use crate::{Inductor, IoError, PartKind, Project, Simulation, Study};

/// Output capacitor part of a [`ProjectResult`]: the core's `CapacitorCurrent` of the operating
/// point (analytic) or `PeriodicResult::capacitor` of the simulated circuit.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CapacitorResult {
    /// RMS current of the output capacitor in A.
    pub i_rms: f64,
    /// Loss ESR·I_rms² in W with `simulation.esr`; 0 without an ESR.
    pub p_esr: f64,
    /// Peak-to-peak output voltage ripple in V with the output capacitance and the ESR; `None`
    /// in the analytic mode without `simulation.c_out` (full bridge and push-pull use the
    /// core's nominal value then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v_ripple: Option<f64>,
}

impl Study {
    /// The filter inductor of the study ([`Inductor`]); `None` when it has none or the topology
    /// has no plain filter inductor.
    pub fn inductor(&self) -> Option<&Inductor> {
        match self {
            Study::Buck { inductor, .. }
            | Study::HalfBridge { inductor, .. }
            | Study::Boost { inductor, .. }
            | Study::FullBridge { inductor, .. }
            | Study::PushPull { inductor, .. } => inductor.as_ref(),
            _ => None,
        }
    }

    /// The place of the filter inductor: `None` for a topology without a plain filter inductor
    /// (B6, DAB, flyback, resonant converters, own circuit).
    pub fn inductor_slot(&mut self) -> Option<&mut Option<Inductor>> {
        match self {
            Study::Buck { inductor, .. }
            | Study::HalfBridge { inductor, .. }
            | Study::Boost { inductor, .. }
            | Study::FullBridge { inductor, .. }
            | Study::PushPull { inductor, .. } => Some(inductor),
            _ => None,
        }
    }
}

/// `true` when the boost study `high_side` is a MOSFET (synchronous rectifier, forced CCM).
fn synchronous(project: &Project, high_side: &str) -> bool {
    project.part(high_side).map(|p| p.kind) != Some(PartKind::Diode)
}

/// Inductance and current of the study's filter inductor at the operating point (the core's
/// `inductor_waveform` of the topology), also when the study describes no inductor.
///
/// # Errors
///
/// [`IoError::Invalid`] for a study without a plain filter inductor, [`IoError::Calculation`]
/// for an operating point the core rejects (e.g. without ripple current).
pub fn study_inductor_waveform(project: &Project) -> Result<InductorWaveform, IoError> {
    match &project.study {
        Study::Buck {
            operating_point: op,
            ..
        } => op.operating_point()?.inductor_waveform(),
        Study::HalfBridge {
            operating_point: op,
            ..
        } => op.inductor_waveform(),
        Study::Boost {
            operating_point: op,
            high_side,
            ..
        } => op.inductor_waveform(synchronous(project, high_side)),
        Study::FullBridge {
            operating_point: op,
            ..
        } => op.inductor_waveform(),
        Study::PushPull {
            operating_point: op,
            ..
        } => op.inductor_waveform(),
        _ => {
            return Err(IoError::Invalid(
                "the study has no filter inductor (buck, half bridge, boost, full bridge and \
                 push-pull have one)"
                    .into(),
            ))
        }
    }
    .map_err(IoError::Calculation)
}

/// Current of the study's output capacitor at the operating point; `None` for a topology
/// without one (B6, DAB, resonant converters, own circuit).
///
/// # Errors
///
/// [`IoError::Calculation`] for an operating point the core rejects.
pub fn study_capacitor_current(project: &Project) -> Result<Option<CapacitorCurrent>, IoError> {
    match &project.study {
        Study::Buck {
            operating_point: op,
            ..
        } => op.operating_point()?.output_capacitor_current(),
        Study::HalfBridge {
            operating_point: op,
            ..
        } => op.output_capacitor_current(),
        Study::Boost {
            operating_point: op,
            high_side,
            ..
        } => op.output_capacitor_current(synchronous(project, high_side)),
        Study::FullBridge {
            operating_point: op,
            ..
        } => op.output_capacitor_current(),
        Study::PushPull {
            operating_point: op,
            ..
        } => op.output_capacitor_current(),
        Study::Flyback {
            operating_point: op,
            ..
        } => op.output_capacitor_current(),
        _ => return Ok(None),
    }
    .map(Some)
    .map_err(IoError::Calculation)
}

/// `true` for the topologies of [`study_capacitor_current`].
fn has_output_capacitor(study: &Study) -> bool {
    matches!(
        study,
        Study::Buck { .. }
            | Study::HalfBridge { .. }
            | Study::Boost { .. }
            | Study::FullBridge { .. }
            | Study::PushPull { .. }
            | Study::Flyback { .. }
    )
}

/// Element names of the filter inductor and the output capacitor in the core's template
/// circuit of `study`.
fn element_names(study: &Study) -> (&'static str, &'static str) {
    match study {
        Study::FullBridge { .. } | Study::PushPull { .. } => ("L_out", "C_out"),
        _ => ("L", "C"),
    }
}

/// Checks the inductor's data before a simulation runs (thermal reference, material, F_R).
pub(crate) fn check_inductor(project: &Project, t_ambient: f64) -> Result<(), IoError> {
    if let Some(l) = project.study.inductor() {
        inductor_t_ref(l, t_ambient, None)?;
        inductor_params(l)?;
        inductor_fit_range(l)?;
    }
    Ok(())
}

/// Output capacitance in F of the analytic mode: `simulation.c_out` where it is set and
/// positive, else the nominal value of the template that has one.
fn analytic_c_out(project: &Project, sim: &Simulation) -> Option<f64> {
    sim.c_out
        .filter(|&c| c > 0.0)
        .or_else(|| match &project.study {
            Study::FullBridge {
                operating_point: op,
                ..
            } => FullBridgeTemplate::nominal_c_out(op).ok(),
            Study::PushPull {
                operating_point: op,
                ..
            } => PushPullTemplate::nominal_c_out(op).ok(),
            _ => None,
        })
}

/// Adds the filter inductor (unless `result` already holds it) and the output capacitor to an
/// evaluated study: their results, the total loss, the efficiency and the warnings. `periodic`
/// is the simulated circuit of modes 2 and 3, `t_ambient` the ambient temperature in °C.
pub(crate) fn add_passives(
    project: &Project,
    sim: &Simulation,
    t_ambient: f64,
    result: &mut ProjectResult,
    periodic: Option<&PeriodicResult>,
) -> Result<(), IoError> {
    let calc = IoError::Calculation;
    let (l_name, c_name) = element_names(&project.study);
    let mut added = None;
    if let (Some(l), None) = (project.study.inductor(), &result.inductor) {
        let t_ref = inductor_t_ref(l, t_ambient, result.t_sink)?;
        let (params, fit) = (inductor_params(l)?, inductor_fit_range(l)?);
        let w = match periodic {
            Some(r) => {
                r.inductor_losses_coupled(l_name, &params, l.thermal.r_th, t_ref, fit.as_ref())
            }
            None => study_inductor_waveform(project)?.losses_coupled(
                &params,
                l.thermal.r_th,
                t_ref,
                fit.as_ref(),
            ),
        }
        .map_err(calc)?;
        let r = inductor_result_of(l, &w, t_ref)?;
        result.warnings.extend(r.warnings.iter().copied());
        added = Some(w.losses.losses);
        result.inductor = Some(r);
    }
    let esr = sim.esr.unwrap_or(0.0);
    result.capacitor = match periodic {
        Some(r) if has_output_capacitor(&project.study) => {
            let c = r.capacitor(c_name, esr).map_err(calc)?;
            Some(CapacitorResult {
                i_rms: c.i_rms,
                p_esr: c.p_esr,
                v_ripple: Some(c.v_ripple),
            })
        }
        Some(_) => None,
        None => match study_capacitor_current(project)? {
            Some(i) => Some(CapacitorResult {
                i_rms: i.i_rms().map_err(calc)?,
                p_esr: i.esr_loss(esr).map_err(calc)?,
                v_ripple: analytic_c_out(project, sim)
                    .map(|c| i.voltage_ripple(c, esr))
                    .transpose()
                    .map_err(calc)?,
            }),
            None => None,
        },
    };
    let p_esr = result.capacitor.map_or(0.0, |c| c.p_esr);
    // `total_loss` so far: semiconductors, clamp and a buck's analytic inductor. Checked here
    // (finite, ≥ 0) also when nothing is added.
    let parts = LossTotal::new(result.total_loss, added.as_ref(), Vec::new()).map_err(calc)?;
    if added.is_none() && p_esr == 0.0 {
        return Ok(());
    }
    result.total_loss = LossBalance::new(parts, p_esr).map_err(calc)?.total;
    if let Some(p_out) = study_output_power(project) {
        result.efficiency = eta(Ok(p_out), result.total_loss)?;
    }
    Ok(())
}
