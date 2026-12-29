//! Project-level use of the template schematics: laying out from a project (library parts,
//! simulation inputs), storing it in the study, and turning a template project into an
//! own-circuit project. Data only, no physics.

use jouleon_library::Library;

use super::layout::{default_h_max, Context, Laid};
use super::{
    b6, bidirectional_cll, boost, buck, cllc, dab, flyback, full_bridge, half_bridge, push_pull,
};
use crate::schematic::Schematic;
use crate::{
    CircuitAnalysis, CircuitAnalysisMode, IoError, Project, ProjectDocument, Simulation, Study,
    ThermalSetup,
};

/// Lays out the template study of `study` for `ctx`: every template study, the layouts that
/// are not implemented yet give their [`IoError::Unsupported`].
///
/// Buck, half bridge and B6 take the simulation inputs and the library values of `ctx`. The
/// boost, DAB, full-bridge, flyback, push-pull, CLLC and bidirectional-CLL layouts draw ideal
/// devices that name their parts (a circuit run takes the datasheet models from the parts)
/// with `simulation.c_out` where the template has an output capacitor and the project sets it,
/// else with their own drawing values; with a project the boost rectifier is drawn as a diode for
/// a diode placement ([`boost::schematic_for_project`]); the resonant layouts follow the power
/// direction of the operating point (the receiving bridge as ideal diodes without parts).
/// Their period is 1/f_sw.
pub(super) fn lay_out(study: &Study, ctx: &Context<'_>) -> Result<Laid, IoError> {
    let switched = |schematic: Schematic, f_sw: f64| Laid {
        schematic,
        period: 1.0 / f_sw,
        h_max: default_h_max(ctx, f_sw),
    };
    match study {
        Study::Buck { .. } => buck::schematic(study, ctx),
        Study::HalfBridge { .. } => half_bridge::schematic(study, ctx),
        Study::B6 { .. } => b6::schematic(study, ctx),
        Study::Boost {
            operating_point: op,
            ..
        } => {
            let s = match ctx.project() {
                Some(p) => boost::schematic_for_project(p)?,
                None => boost::schematic(study)?,
            };
            Ok(switched(s, op.f_sw))
        }
        Study::Dab {
            operating_point: op,
            ..
        } => Ok(switched(dab::schematic(study)?, op.f_sw)),
        Study::FullBridge {
            operating_point: op,
            ..
        } => Ok(switched(
            full_bridge::schematic(study, ctx.c_out_set)?,
            op.f_sw,
        )),
        Study::Flyback {
            operating_point: op,
            ..
        } => Ok(switched(flyback::schematic(study, ctx.c_out_set)?, op.f_sw)),
        Study::PushPull {
            operating_point: op,
            ..
        } => Ok(switched(
            push_pull::schematic(study, ctx.c_out_set)?,
            op.f_sw,
        )),
        Study::Cllc {
            operating_point: op,
            ..
        } => Ok(switched(cllc::schematic(study)?, op.f_sw)),
        Study::BidirectionalCll {
            operating_point: op,
            ..
        } => Ok(switched(bidirectional_cll::schematic(study)?, op.f_sw)),
        Study::Circuit { .. } => Err(IoError::Invalid(
            "an own-circuit study has no template schematic; its schematic is the study".into(),
        )),
    }
}

fn laid(project: &Project, components: &Library) -> Result<Laid, IoError> {
    let ctx = Context::with(&project.simulation, Some((project, components)));
    lay_out(&project.study, &ctx)
}

/// The schematic of the template study of `project`: like
/// [`template_schematic`](super::template_schematic), but with the project's
/// `simulation.c_out` (every template with an output capacitor) and `simulation.f_out` (B6)
/// where set, the boost
/// rectifier drawn as a diode for a diode placement, and (buck, half bridge, B6) with the
/// MOSFET / IGBT / diode values of the project's library parts (`components` are the
/// project's embedded components, searched before the built-in library) at
/// [`SCHEMATIC_T_J`](super::SCHEMATIC_T_J). A part that does not resolve gives an ideal
/// placeholder.
///
/// # Errors
///
/// As [`template_schematic`](super::template_schematic).
pub fn project_template_schematic(
    project: &Project,
    components: &Library,
) -> Result<Schematic, IoError> {
    laid(project, components).map(|l| l.schematic)
}

impl Project {
    /// Lays out the template study's schematic ([`project_template_schematic`]) and stores it
    /// in `study.schematic`. A no-op for an own-circuit study.
    ///
    /// Call it when the operating point, the parts or the simulation inputs `c_out` /
    /// `f_out` change; the stored schematic is data and is not refreshed by itself.
    ///
    /// # Errors
    ///
    /// As [`project_template_schematic`]; the stored schematic stays as it was on an error.
    pub fn refresh_template_schematic(&mut self, components: &Library) -> Result<(), IoError> {
        if matches!(self.study, Study::Circuit { .. }) {
            return Ok(());
        }
        let s = project_template_schematic(self, components)?;
        if let Some(slot) = self.study.template_schematic_mut() {
            *slot = Some(s);
        }
        Ok(())
    }

    /// The own-circuit project made from this template project, for "edit as my own
    /// circuit": the study is [`Study::Circuit`] holding the template's schematic
    /// ([`project_template_schematic`]) with a periodic-steady-state analysis (Newton
    /// shooting) over the template period (1/f_sw, B6: 1/f_out) with the template's step
    /// limit (`simulation.h_max`, else 1/(100·f_sw)); the name, units and the thermal setup
    /// of the parts that the schematic references are kept. The simulation section is the
    /// default (the circuit study has its own analysis), no load profile, no optimizer.
    ///
    /// A B6 IGBT symbol carries its antiparallel diode, which the circuit run puts on the
    /// IGBT's thermal entry (case): the separate diode placements and their thermal entries
    /// are not carried over.
    ///
    /// # Errors
    ///
    /// [`IoError::Invalid`] for an own-circuit project, [`IoError::Unsupported`] for a
    /// template without a layout, [`IoError::Calculation`] for an operating point the core
    /// rejects.
    pub fn to_circuit_project(&self, components: &Library) -> Result<Project, IoError> {
        let l = laid(self, components)?;
        let used = |id: &str| {
            l.schematic
                .symbols
                .iter()
                .any(|s| s.part.as_deref() == Some(id))
        };
        let thermal = match &self.thermal {
            ThermalSetup::PerDevice { t_ambient, devices } => ThermalSetup::PerDevice {
                t_ambient: *t_ambient,
                devices: devices.iter().filter(|d| used(&d.part)).cloned().collect(),
            },
            ThermalSetup::SharedHeatsink {
                t_ambient,
                r_sink_ambient,
                devices,
            } => ThermalSetup::SharedHeatsink {
                t_ambient: *t_ambient,
                r_sink_ambient: *r_sink_ambient,
                devices: devices.iter().filter(|d| used(&d.part)).cloned().collect(),
            },
        };
        Ok(Project {
            name: self.name.clone(),
            units: self.units,
            parts: self.parts.iter().filter(|p| used(&p.id)).cloned().collect(),
            thermal,
            study: Study::Circuit {
                analysis: CircuitAnalysis {
                    mode: CircuitAnalysisMode::PeriodicShooting,
                    t_stop: l.period,
                    h_max: l.h_max,
                    period: Some(l.period),
                    dc_start: false,
                    controller: None,
                    emc: None,
                    passives: Vec::new(),
                    junction_over_time: None,
                    frequency_response: None,
                },
                schematic: l.schematic,
                junction_temperature: None,
            },
            simulation: Simulation::default(),
            load_profile: None,
            optimizer: None,
            transformer: None,
            sweep: None,
        })
    }
}

impl ProjectDocument {
    /// [`Project::refresh_template_schematic`] with the document's embedded components.
    ///
    /// # Errors
    ///
    /// As [`Project::refresh_template_schematic`].
    pub fn refresh_template_schematic(&mut self) -> Result<(), IoError> {
        let components = self.components.clone();
        self.project.refresh_template_schematic(&components)
    }

    /// [`Project::to_circuit_project`] with the document's embedded components, which the new
    /// document keeps (so that a part from the datasheet import still resolves).
    ///
    /// # Errors
    ///
    /// As [`Project::to_circuit_project`].
    pub fn to_circuit_document(&self) -> Result<ProjectDocument, IoError> {
        Ok(ProjectDocument {
            project: self.project.to_circuit_project(&self.components)?,
            components: self.components.clone(),
        })
    }
}
