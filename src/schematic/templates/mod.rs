//! Stored schematics of the converter template studies (project format v11).
//!
//! Every template study (buck, half bridge, B6 and the v2.3.0 templates) may store a
//! schematic in `study.schematic`; [`template_schematic`] lays it out from the study (one
//! submodule per template, a fixed hand-placed arrangement with the operating-point values
//! and the study's parts). The stored schematic is data: the study is still calculated from
//! its operating point by the converter templates of `jouleon-core`.
//!
//! Boost, DAB, full bridge, flyback and push-pull are laid out (V23-CORE-02 … 07); buck,
//! half bridge and B6 (V23-IO-01) and the resonant templates are stubs so far
//! ([`IoError::Unsupported`]).

mod b6;
mod bidirectional_cll;
pub mod boost;
mod buck;
mod cllc;
mod dab;
mod flyback;
mod full_bridge;
mod half_bridge;
mod push_pull;

use super::Schematic;
use crate::{IoError, Study};

/// The schematic of the template study `study`, laid out from its operating point and parts.
///
/// # Errors
///
/// [`IoError::Invalid`] for an own-circuit study (its schematic is the study itself),
/// [`IoError::Unsupported`] while the template's layout is not implemented.
pub fn template_schematic(study: &Study) -> Result<Schematic, IoError> {
    match study {
        Study::Buck { .. } => buck::schematic(study),
        Study::HalfBridge { .. } => half_bridge::schematic(study),
        Study::B6 { .. } => b6::schematic(study),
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
