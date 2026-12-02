//! Stored schematics of the converter template studies (project format v11).
//!
//! Every template study (buck, half bridge, B6 and the v2.3.0 templates) may store a
//! schematic in `study.schematic`; [`template_schematic`] lays it out from the study (one
//! submodule per template, a fixed hand-placed arrangement with the operating-point values
//! and the study's parts). The stored schematic is data: the study is still calculated from
//! its operating point by the converter templates of `jouleon-core`.
//!
//! Buck, half bridge and B6 are laid out (V23-IO-01), boost, DAB, full bridge and flyback by
//! their topology tasks (V23-CORE-02 … 05); push-pull, CLLC and bidirectional CLL are stubs
//! so far ([`IoError::Unsupported`]).
//!
//! The symbol values come from the circuit that `jouleon-core` builds for the template
//! (`from_operating_point`, junction temperature [`SCHEMATIC_T_J`]), so the stored schematic
//! and the mode-3 template are the same circuit; the layout only places symbols and wires.
//! A MOSFET / IGBT symbol references its study part in `Symbol::part`.
//!
//! - [`template_schematic`]: from the study alone (default simulation inputs, ideal
//!   placeholder values for the parts);
//! - [`project_template_schematic`]: from a project (its `simulation.c_out` / `f_out`, the
//!   library parts' values);
//! - `Project::refresh_template_schematic`: stores the latter in `study.schematic`, to be
//!   called when the operating point, the parts or the simulation inputs change (the FFI does
//!   it on creating and saving a project);
//! - `Project::to_circuit_project`: the own-circuit project made from a template project.

mod b6;
mod bidirectional_cll;
pub mod boost;
mod buck;
mod cllc;
mod dab;
mod flyback;
mod full_bridge;
mod half_bridge;
mod layout;
mod project;
mod push_pull;

use super::Schematic;
use crate::{IoError, Study};

pub use layout::{DEFAULT_C_OUT, DEFAULT_F_OUT, SCHEMATIC_T_J};
pub use project::project_template_schematic;

/// The schematic of the template study `study`, laid out from its operating point and parts.
///
/// # Errors
///
/// [`IoError::Invalid`] for an own-circuit study (its schematic is the study itself),
/// [`IoError::Calculation`] for an operating point the core rejects,
/// [`IoError::Unsupported`] while the template's layout is not implemented.
///
/// This variant has no simulation inputs and no library: the buck / half-bridge output
/// capacitor is [`DEFAULT_C_OUT`], the B6 output frequency [`DEFAULT_F_OUT`], and the device
/// symbols carry ideal placeholder values (their `part` reference is set). Use
/// [`project_template_schematic`] for the values of a project.
pub fn template_schematic(study: &Study) -> Result<Schematic, IoError> {
    match study {
        Study::Buck { .. } | Study::HalfBridge { .. } | Study::B6 { .. } => {
            project::lay_out(study, &layout::Context::bare()).map(|l| l.schematic)
        }
        Study::Boost { .. } => boost::schematic(study),
        Study::Dab { .. } => dab::schematic(study),
        Study::FullBridge { .. } => full_bridge::schematic(study),
        Study::Flyback { .. } => flyback::schematic(study),
        Study::PushPull { .. } => push_pull::schematic(study),
        Study::Cllc { .. } => cllc::schematic(study),
        Study::BidirectionalCll { .. } => bidirectional_cll::schematic(study),
        Study::Circuit { .. } => Err(IoError::Invalid(
            "an own-circuit study has no template schematic; its schematic is the study".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{template_default_study, TemplateTopology};

    #[test]
    fn every_template_has_a_schematic_entry() {
        for t in TemplateTopology::ALL {
            match template_schematic(&template_default_study(t)) {
                Ok(s) => assert!(!s.symbols.is_empty(), "{t}"),
                Err(e) => assert!(matches!(e, IoError::Unsupported(_)), "{t}: {e}"),
            }
        }
    }
}
