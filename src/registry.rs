//! Template registry (since format version 11): one [`TemplateInfo`] per converter template
//! with its operating-point parameters, part roles and simulation modes.
//!
//! The registry is data only: keys, SI units, valid ranges, defaults and translation keys. The
//! app builds its project forms from it instead of one hand-written form per topology, the AI
//! tools list it, and [`template_default_project`] builds a new project from it. The ranges
//! are informative (form hints); `jouleon-core` checks the physical validity when it
//! calculates.
//!
//! # Keys
//!
//! - A parameter `key` is the name of the field in `study.operating_point` of the project file
//!   (e.g. `"phase_shift"`); [`template_value`] / [`set_template_value`] read and write it.
//! - A role `key` is the name of the part-reference field of the study (e.g. `"primary"`);
//!   [`template_parts`] / [`set_template_parts`] read and write it. A role with `positions`
//!   holds one part id per position (a JSON array in that order), a role without holds one id.
//! - Translation keys are dotted: `template.<topology>.name`, `template.<topology>.<parameter>`,
//!   `template.<topology>.role.<role>`, `template.group.<group>`. The app's ARB key is the
//!   lowerCamelCase of the dotted key without dots and underscores
//!   (`template.dab.phase_shift` → `templateDabPhaseShift`).
//!
//! # Conventions of the v2.3.0 templates
//!
//! - `n` is the turns ratio N_p/N_s (primary over secondary turns) in every isolated template.
//! - Inductances and capacitances on the primary side are given as they are; `…referred to the
//!   primary` is stated on the field where a value is referred.
//! - A full-bridge role lists its switches as leg a upper, leg a lower, leg b upper, leg b
//!   lower (the position order of the B6 study).
//!
//! The topology tasks V23-CORE-02 … 06 refine the entries of their topology (fields, ranges,
//! defaults, modes) and set [`TemplateInfo::implemented`] when the model exists.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_6};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::schematic::Schematic;
use crate::{
    DeviceToAmbient, HeatsinkMount, IoError, PartKind, PartRef, Project, ProjectParameter,
    Simulation, SimulationMode, Study, ThermalSetup, UnitSystem,
};

/// A converter template: the template studies of a project file (every [`Study`] variant
/// except `circuit`). Serialised as the study's `type` tag (e.g. `"full_bridge"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateTopology {
    /// Synchronous buck converter ([`Study::Buck`]).
    Buck,
    /// Synchronous DC-DC half bridge ([`Study::HalfBridge`]).
    HalfBridge,
    /// Three-phase B6 inverter ([`Study::B6`]).
    B6,
    /// Synchronous or asynchronous boost converter ([`Study::Boost`], format v11).
    Boost,
    /// Dual active bridge with single phase shift ([`Study::Dab`], format v11).
    Dab,
    /// Isolated phase-shifted full bridge ([`Study::FullBridge`], format v11).
    FullBridge,
    /// Flyback converter ([`Study::Flyback`], format v11).
    Flyback,
    /// Push-pull converter ([`Study::PushPull`], format v11).
    PushPull,
    /// Symmetric bidirectional CLLC resonant converter ([`Study::Cllc`], format v11).
    Cllc,
    /// Bidirectional CLL resonant converter after Hillers/Christen/Biela 2012
    /// ([`Study::BidirectionalCll`], format v11).
    BidirectionalCll,
}

impl TemplateTopology {
    /// Every template, in registry order (the order of [`templates`]).
    pub const ALL: [TemplateTopology; 10] = [
        TemplateTopology::Buck,
        TemplateTopology::HalfBridge,
        TemplateTopology::B6,
        TemplateTopology::Boost,
        TemplateTopology::Dab,
        TemplateTopology::FullBridge,
        TemplateTopology::Flyback,
        TemplateTopology::PushPull,
        TemplateTopology::Cllc,
        TemplateTopology::BidirectionalCll,
    ];

    /// The study's `type` tag in the project file (e.g. `"full_bridge"`).
    pub fn name(self) -> &'static str {
        self.info().key
    }

    /// The template with this `type` tag, `None` for an unknown name or `"circuit"`.
    pub fn from_name(name: &str) -> Option<TemplateTopology> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    /// The template of `study`, `None` for an own-circuit study.
    pub fn of(study: &Study) -> Option<TemplateTopology> {
        Some(match study {
            Study::Buck { .. } => TemplateTopology::Buck,
            Study::HalfBridge { .. } => TemplateTopology::HalfBridge,
            Study::B6 { .. } => TemplateTopology::B6,
            Study::Boost { .. } => TemplateTopology::Boost,
            Study::Dab { .. } => TemplateTopology::Dab,
            Study::FullBridge { .. } => TemplateTopology::FullBridge,
            Study::Flyback { .. } => TemplateTopology::Flyback,
            Study::PushPull { .. } => TemplateTopology::PushPull,
            Study::Cllc { .. } => TemplateTopology::Cllc,
            Study::BidirectionalCll { .. } => TemplateTopology::BidirectionalCll,
            Study::Circuit { .. } => return None,
        })
    }

    /// The registry entry of the template.
    pub fn info(self) -> &'static TemplateInfo {
        &TEMPLATES[self as usize]
    }
}

impl std::fmt::Display for TemplateTopology {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Group of a template in the "new project" dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateGroup {
    /// Non-isolated DC-DC converters (buck, boost, half bridge).
    NonIsolated,
    /// Isolated (transformer) DC-DC converters, hard or soft switched.
    Isolated,
    /// Resonant isolated DC-DC converters.
    Resonant,
    /// DC-AC inverters.
    Inverter,
}

impl TemplateGroup {
    /// Translation key `template.group.<group>`.
    pub fn label_key(self) -> &'static str {
        match self {
            TemplateGroup::NonIsolated => "template.group.non_isolated",
            TemplateGroup::Isolated => "template.group.isolated",
            TemplateGroup::Resonant => "template.group.resonant",
            TemplateGroup::Inverter => "template.group.inverter",
        }
    }
}

/// One scalar operating-point input of a template.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TemplateParameter {
    /// Field name in `study.operating_point` (e.g. `"phase_shift"`).
    pub key: &'static str,
    /// Formula symbol for labels, language neutral (e.g. `"φ"`, `"V_in"`).
    pub symbol: &'static str,
    /// SI unit symbol: `"V"`, `"A"`, `"Hz"`, `"H"`, `"F"`, `"rad"`, `"1"` (dimensionless).
    pub unit: &'static str,
    /// Lower bound of the valid range in [`Self::unit`] (`-inf` for none).
    pub min: f64,
    /// `true` if [`Self::min`] itself is valid.
    pub min_inclusive: bool,
    /// Upper bound of the valid range in [`Self::unit`] (`inf` for none).
    pub max: f64,
    /// `true` if [`Self::max`] itself is valid.
    pub max_inclusive: bool,
    /// Value of a new project in [`Self::unit`]; `None`: absent (only for optional fields).
    pub default: Option<f64>,
    /// `true` if the field may be absent (e.g. the buck's `i_ripple` when `l` is given).
    pub optional: bool,
    /// Translation key `template.<topology>.<key>`.
    pub label_key: &'static str,
    /// The [`ProjectParameter`] that sweeps, the optimizer and load profiles use for this
    /// field, `None` if it has none.
    pub parameter: Option<ProjectParameter>,
    /// The allowed values of an enum parameter (e.g. the power `direction`); empty for a
    /// numeric parameter. An enum parameter is a string in `study.operating_point`, has no
    /// unit or range ([`Self::unit`] is empty, [`Self::default`] is `None`), is
    /// [`Self::optional`] when its default is omitted from the file, and is read and written
    /// by [`template_choice`] / [`set_template_choice`].
    pub choices: &'static [TemplateChoice],
    /// Default of an enum parameter: the key of one of [`Self::choices`]; `None` for a numeric
    /// parameter.
    pub default_choice: Option<&'static str>,
}

/// One allowed value of an enum parameter of a template ([`TemplateParameter::choices`]).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TemplateChoice {
    /// The value in `study.operating_point` (e.g. `"reverse"`).
    pub key: &'static str,
    /// Translation key `template.<topology>.<parameter>.<key>`.
    pub label_key: &'static str,
}

impl TemplateParameter {
    /// `true` if this is an enum parameter ([`Self::choices`] is not empty).
    pub fn is_choice(&self) -> bool {
        !self.choices.is_empty()
    }

    /// `true` if `x` (in [`Self::unit`]) is finite and inside the stated range.
    pub fn in_range(&self, x: f64) -> bool {
        let above = if self.min_inclusive {
            x >= self.min
        } else {
            x > self.min
        };
        let below = if self.max_inclusive {
            x <= self.max
        } else {
            x < self.max
        };
        x.is_finite() && above && below
    }
}

/// One part-reference field of a template study (switch positions of one kind).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TemplateRole {
    /// Field name in the study (e.g. `"primary"`).
    pub key: &'static str,
    /// Position names, in array order; empty: the field holds a single part id.
    pub positions: &'static [&'static str],
    /// Device classes a placement of this role may have; the first one is the default.
    pub kinds: &'static [PartKind],
    /// Library id of the parts of a new project (an `example-*` part).
    pub default_library_id: &'static str,
    /// Translation key `template.<topology>.role.<key>`.
    pub label_key: &'static str,
}

impl TemplateRole {
    /// Number of part ids of the role (1 for a single-part role).
    pub fn count(&self) -> usize {
        self.positions.len().max(1)
    }

    /// Placement ids of a new project: `<key>` for a single part, `<key>_<position>` else. The
    /// devices of the B6 are `igbt_<position>` and `diode_<position>`, as in all its files.
    pub fn default_part_ids(&self) -> Vec<String> {
        let device = match self.key {
            "igbts" => "igbt",
            "diodes" => "diode",
            key => key,
        };
        if self.positions.is_empty() {
            vec![device.to_string()]
        } else {
            self.positions
                .iter()
                .map(|p| format!("{device}_{p}"))
                .collect()
        }
    }
}

/// Registry entry of one converter template.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TemplateInfo {
    /// The template.
    pub topology: TemplateTopology,
    /// The study's `type` tag in the project file (e.g. `"full_bridge"`).
    pub key: &'static str,
    /// Group in the "new project" dialog.
    pub group: TemplateGroup,
    /// Translation key `template.<topology>.name`.
    pub label_key: &'static str,
    /// Name of a new project (English; the app may replace it with a translated one).
    pub default_name: &'static str,
    /// `true` if `jouleon-core` calculates the study; `false` while its topology task is
    /// open (evaluating it returns [`IoError::Unsupported`]).
    pub implemented: bool,
    /// Id of the task that implements the template, `None` once done.
    pub task: Option<&'static str>,
    /// Simulation modes the template offers (planned ones while not implemented).
    pub modes: &'static [SimulationMode],
    /// Operating-point inputs, in form order.
    pub parameters: &'static [TemplateParameter],
    /// Part roles, in the device order of the results.
    pub roles: &'static [TemplateRole],
}

impl TemplateInfo {
    /// The parameter with this key.
    pub fn parameter(&self, key: &str) -> Option<&'static TemplateParameter> {
        // `self` may be a copy; look the entry up in the static table to return `'static`.
        self.topology
            .info()
            .parameters
            .iter()
            .find(|p| p.key == key)
    }

    /// The role with this key.
    pub fn role(&self, key: &str) -> Option<&'static TemplateRole> {
        self.topology.info().roles.iter().find(|r| r.key == key)
    }
}

/// The registry, in the order of [`TemplateTopology::ALL`].
pub fn templates() -> &'static [TemplateInfo] {
    &TEMPLATES
}

/// The registry entry of `topology` (same as [`TemplateTopology::info`]).
pub fn template_info(topology: TemplateTopology) -> &'static TemplateInfo {
    topology.info()
}

// ---------------------------------------------------------------------------------------------
// Registry data
// ---------------------------------------------------------------------------------------------

/// (min, min_inclusive, max, max_inclusive).
type Range = (f64, bool, f64, bool);
const INF: f64 = f64::INFINITY;
const POSITIVE: Range = (0.0, false, INF, false);
const NON_NEGATIVE: Range = (0.0, true, INF, false);
const ANY: Range = (-INF, false, INF, false);
const UNIT_INTERVAL: Range = (0.0, true, 1.0, true);
const SIGNED_UNIT: Range = (-1.0, true, 1.0, true);
const HALF_PI: Range = (-FRAC_PI_2, true, FRAC_PI_2, true);

macro_rules! param {
    ($t:literal, $key:literal, $sym:literal, $unit:literal, $range:expr, $default:expr, $param:expr) => {
        TemplateParameter {
            key: $key,
            symbol: $sym,
            unit: $unit,
            min: $range.0,
            min_inclusive: $range.1,
            max: $range.2,
            max_inclusive: $range.3,
            default: Some($default),
            optional: false,
            label_key: concat!("template.", $t, ".", $key),
            parameter: $param,
            choices: &[],
            default_choice: None,
        }
    };
}

/// An enum parameter whose default is omitted from the file: `$choices` are the keys in form
/// order, the first is the default.
macro_rules! choice_param {
    ($t:literal, $key:literal, $sym:literal, [$first:literal $(, $more:literal)*]) => {
        TemplateParameter {
            key: $key,
            symbol: $sym,
            unit: "",
            min: -INF,
            min_inclusive: false,
            max: INF,
            max_inclusive: false,
            default: None,
            optional: true,
            label_key: concat!("template.", $t, ".", $key),
            parameter: None,
            choices: &[
                TemplateChoice { key: $first, label_key: concat!("template.", $t, ".", $key, ".", $first) },
                $(TemplateChoice { key: $more, label_key: concat!("template.", $t, ".", $key, ".", $more) },)*
            ],
            default_choice: Some($first),
        }
    };
}

macro_rules! role {
    ($t:literal, $key:literal, $positions:expr, $kinds:expr, $lib:literal) => {
        TemplateRole {
            key: $key,
            positions: $positions,
            kinds: $kinds,
            default_library_id: $lib,
            label_key: concat!("template.", $t, ".role.", $key),
        }
    };
}

use PartKind::{Diode, Igbt, Mosfet};
use ProjectParameter as P;
use SimulationMode::{Analytic, Shooting, Switching};

const ALL_MODES: &[SimulationMode] = &[Analytic, Switching, Shooting];
const MOSFET: &[PartKind] = &[Mosfet];
const RECTIFIER: &[PartKind] = &[Mosfet, Diode];
const BRIDGE: &[&str] = &["a_upper", "a_lower", "b_upper", "b_lower"];
const B6_POSITIONS: &[&str] = &[
    "a_upper", "a_lower", "b_upper", "b_lower", "c_upper", "c_lower",
];

// One line per parameter and role, so that each topology task edits only its own lines.
#[rustfmt::skip]
static TEMPLATES: [TemplateInfo; 10] = [
    TemplateInfo {
        topology: TemplateTopology::Buck,
        key: "buck",
        group: TemplateGroup::NonIsolated,
        label_key: "template.buck.name",
        default_name: "Buck 48→12 V, 20 A",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        parameters: &[
            param!("buck", "v_in", "V_in", "V", POSITIVE, 48.0, Some(P::InputVoltage)),
            param!("buck", "v_out", "V_out", "V", POSITIVE, 12.0, Some(P::OutputVoltage)),
            param!("buck", "i_out", "I_out", "A", NON_NEGATIVE, 20.0, Some(P::LoadCurrent)),
            TemplateParameter { optional: true, ..param!("buck", "i_ripple", "ΔI_L", "A", NON_NEGATIVE, 4.0, Some(P::RippleCurrent)) },
            TemplateParameter { optional: true, default: None, ..param!("buck", "l", "L", "H", POSITIVE, 0.0, Some(P::Inductance)) },
            param!("buck", "f_sw", "f_sw", "Hz", POSITIVE, 200e3, Some(P::SwitchingFrequency)),
        ],
        roles: &[
            role!("buck", "high_side", &[], MOSFET, "example-si-100v"),
            role!("buck", "low_side", &[], MOSFET, "example-si-100v"),
        ],
    },
    TemplateInfo {
        topology: TemplateTopology::HalfBridge,
        key: "half_bridge",
        group: TemplateGroup::NonIsolated,
        label_key: "template.half_bridge.name",
        default_name: "Half bridge 800 V, D = 0.5",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        parameters: &[
            param!("half_bridge", "v_dc", "V_dc", "V", POSITIVE, 800.0, Some(P::InputVoltage)),
            param!("half_bridge", "v_out", "V_out", "V", POSITIVE, 400.0, Some(P::OutputVoltage)),
            param!("half_bridge", "i_l_avg", "I_L,avg", "A", ANY, 20.0, Some(P::LoadCurrent)),
            param!("half_bridge", "i_ripple", "ΔI_L", "A", NON_NEGATIVE, 8.0, Some(P::RippleCurrent)),
            param!("half_bridge", "f_sw", "f_sw", "Hz", POSITIVE, 50e3, Some(P::SwitchingFrequency)),
        ],
        roles: &[
            role!("half_bridge", "high_side", &[], MOSFET, "example-sic-1200v"),
            role!("half_bridge", "low_side", &[], MOSFET, "example-sic-1200v"),
        ],
    },
    TemplateInfo {
        topology: TemplateTopology::B6,
        key: "b6",
        group: TemplateGroup::Inverter,
        label_key: "template.b6.name",
        default_name: "B6 600 V, 100 A peak, shared heat sink",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        parameters: &[
            param!("b6", "v_dc", "V_dc", "V", POSITIVE, 600.0, Some(P::InputVoltage)),
            param!("b6", "i_peak", "Î", "A", NON_NEGATIVE, 100.0, Some(P::LoadCurrent)),
            param!("b6", "m", "m", "1", UNIT_INTERVAL, 0.9, Some(P::ModulationIndex)),
            param!("b6", "cos_phi", "cos φ", "1", SIGNED_UNIT, 0.85, Some(P::PowerFactor)),
            param!("b6", "f_sw", "f_sw", "Hz", NON_NEGATIVE, 10e3, Some(P::SwitchingFrequency)),
        ],
        roles: &[
            role!("b6", "igbts", B6_POSITIONS, &[Igbt], "example-igbt-1200v"),
            role!("b6", "diodes", B6_POSITIONS, &[Diode], "example-igbt-1200v"),
        ],
    },
    TemplateInfo {
        topology: TemplateTopology::Boost,
        key: "boost",
        group: TemplateGroup::NonIsolated,
        label_key: "template.boost.name",
        default_name: "Boost 12→48 V, 5 A",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        parameters: &[
            param!("boost", "v_in", "V_in", "V", POSITIVE, 12.0, Some(P::InputVoltage)),
            param!("boost", "v_out", "V_out", "V", POSITIVE, 48.0, Some(P::OutputVoltage)),
            param!("boost", "i_out", "I_out", "A", NON_NEGATIVE, 5.0, Some(P::LoadCurrent)),
            param!("boost", "i_ripple", "ΔI_L", "A", NON_NEGATIVE, 4.0, Some(P::RippleCurrent)),
            param!("boost", "f_sw", "f_sw", "Hz", POSITIVE, 200e3, Some(P::SwitchingFrequency)),
        ],
        roles: &[
            role!("boost", "high_side", &[], RECTIFIER, "example-si-100v"),
            role!("boost", "low_side", &[], MOSFET, "example-si-100v"),
        ],
    },
    TemplateInfo {
        topology: TemplateTopology::Dab,
        key: "dab",
        group: TemplateGroup::Isolated,
        label_key: "template.dab.name",
        default_name: "DAB 800→400 V, 100 kHz",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        parameters: &[
            param!("dab", "v_in", "V_1", "V", POSITIVE, 800.0, Some(P::InputVoltage)),
            param!("dab", "v_out", "V_2", "V", POSITIVE, 400.0, Some(P::OutputVoltage)),
            param!("dab", "n", "n", "1", POSITIVE, 2.0, Some(P::TurnsRatio)),
            param!("dab", "l_s", "L_s", "H", POSITIVE, 60e-6, Some(P::SeriesInductance)),
            param!("dab", "phase_shift", "φ", "rad", HALF_PI, FRAC_PI_6, Some(P::PhaseShift)),
            param!("dab", "f_sw", "f_sw", "Hz", POSITIVE, 100e3, Some(P::SwitchingFrequency)),
        ],
        roles: &[
            role!("dab", "primary", BRIDGE, MOSFET, "example-sic-1200v"),
            role!("dab", "secondary", BRIDGE, MOSFET, "example-gan-650v"),
        ],
    },
    TemplateInfo {
        topology: TemplateTopology::FullBridge,
        key: "full_bridge",
        group: TemplateGroup::Isolated,
        label_key: "template.full_bridge.name",
        default_name: "Phase-shifted full bridge 400→48 V, 20 A",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        parameters: &[
            param!("full_bridge", "v_in", "V_in", "V", POSITIVE, 400.0, Some(P::InputVoltage)),
            param!("full_bridge", "v_out", "V_out", "V", POSITIVE, 48.0, Some(P::OutputVoltage)),
            param!("full_bridge", "i_out", "I_out", "A", NON_NEGATIVE, 20.0, Some(P::LoadCurrent)),
            param!("full_bridge", "n", "n", "1", POSITIVE, 4.0, Some(P::TurnsRatio)),
            param!("full_bridge", "l_lk", "L_lk", "H", NON_NEGATIVE, 5e-6, Some(P::SeriesInductance)),
            param!("full_bridge", "i_ripple", "ΔI_L", "A", NON_NEGATIVE, 4.0, Some(P::RippleCurrent)),
            param!("full_bridge", "f_sw", "f_sw", "Hz", POSITIVE, 100e3, Some(P::SwitchingFrequency)),
        ],
        roles: &[
            role!("full_bridge", "primary", BRIDGE, MOSFET, "example-gan-650v"),
            role!("full_bridge", "rectifier", BRIDGE, RECTIFIER, "example-si-100v"),
        ],
    },
    TemplateInfo {
        topology: TemplateTopology::Flyback,
        key: "flyback",
        group: TemplateGroup::Isolated,
        label_key: "template.flyback.name",
        default_name: "Flyback 48→12 V, 2 A",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        parameters: &[
            param!("flyback", "v_in", "V_in", "V", POSITIVE, 48.0, Some(P::InputVoltage)),
            param!("flyback", "v_out", "V_out", "V", POSITIVE, 12.0, Some(P::OutputVoltage)),
            param!("flyback", "i_out", "I_out", "A", NON_NEGATIVE, 2.0, Some(P::LoadCurrent)),
            param!("flyback", "n", "n", "1", POSITIVE, 2.0, Some(P::TurnsRatio)),
            param!("flyback", "l_m", "L_m", "H", POSITIVE, 100e-6, Some(P::MagnetizingInductance)),
            param!("flyback", "l_lk", "L_lk", "H", NON_NEGATIVE, 1e-6, Some(P::SeriesInductance)),
            param!("flyback", "v_clamp", "V_cl", "V", POSITIVE, 60.0, None),
            param!("flyback", "f_sw", "f_sw", "Hz", POSITIVE, 100e3, Some(P::SwitchingFrequency)),
            // Format 22: capacitive turn-on loss; unset (0) = left out (old result).
            TemplateParameter { optional: true, default: None, ..param!("flyback", "c_oss", "C_oss", "F", NON_NEGATIVE, 0.0, None) },
        ],
        roles: &[
            role!("flyback", "switch", &[], MOSFET, "example-si-100v"),
            role!("flyback", "rectifier", &[], RECTIFIER, "example-si-100v"),
        ],
    },
    TemplateInfo {
        topology: TemplateTopology::PushPull,
        key: "push_pull",
        group: TemplateGroup::Isolated,
        label_key: "template.push_pull.name",
        default_name: "Push-pull 24→12 V, 10 A",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        parameters: &[
            param!("push_pull", "v_in", "V_in", "V", POSITIVE, 24.0, Some(P::InputVoltage)),
            param!("push_pull", "v_out", "V_out", "V", POSITIVE, 12.0, Some(P::OutputVoltage)),
            param!("push_pull", "i_out", "I_out", "A", NON_NEGATIVE, 10.0, Some(P::LoadCurrent)),
            param!("push_pull", "n", "n", "1", POSITIVE, 1.5, Some(P::TurnsRatio)),
            param!("push_pull", "i_ripple", "ΔI_L", "A", NON_NEGATIVE, 2.0, Some(P::RippleCurrent)),
            param!("push_pull", "f_sw", "f_sw", "Hz", POSITIVE, 100e3, Some(P::SwitchingFrequency)),
            // Format 22: leakage referred to one primary half; unset = assumed by the core.
            TemplateParameter { optional: true, default: None, ..param!("push_pull", "l_lk", "L_lk", "H", POSITIVE, 0.0, Some(P::SeriesInductance)) },
        ],
        roles: &[
            role!("push_pull", "switches", &["a", "b"], MOSFET, "example-si-100v"),
            role!("push_pull", "rectifier", &["a", "b"], RECTIFIER, "example-si-100v"),
        ],
    },
    TemplateInfo {
        topology: TemplateTopology::Cllc,
        key: "cllc",
        group: TemplateGroup::Resonant,
        label_key: "template.cllc.name",
        default_name: "CLLC 400 V ↔ 380 V, 140 kHz",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        // Defaults: symmetric 400 V tank (f_r = 150 kHz), 380 V at 140 kHz: about 7 kW
        // below resonance, where the power is insensitive to the tank ((f/P)·dP/df ≈ 12;
        // 400 V ↔ 400 V at f_r has no defined power between two stiff voltages).
        parameters: &[
            param!("cllc", "v_in", "V_1", "V", POSITIVE, 400.0, Some(P::InputVoltage)),
            param!("cllc", "v_out", "V_2", "V", POSITIVE, 380.0, Some(P::OutputVoltage)),
            param!("cllc", "n", "n", "1", POSITIVE, 1.0, Some(P::TurnsRatio)),
            choice_param!("cllc", "direction", "→", ["forward", "reverse"]),
            param!("cllc", "l_r1", "L_r1", "H", POSITIVE, 30e-6, Some(P::SeriesInductance)),
            param!("cllc", "c_r1", "C_r1", "F", POSITIVE, 37.5e-9, Some(P::ResonantCapacitance)),
            param!("cllc", "l_r2", "L_r2", "H", POSITIVE, 30e-6, None),
            param!("cllc", "c_r2", "C_r2", "F", POSITIVE, 37.5e-9, None),
            param!("cllc", "l_m", "L_m", "H", POSITIVE, 150e-6, Some(P::MagnetizingInductance)),
            param!("cllc", "f_sw", "f_sw", "Hz", POSITIVE, 140e3, Some(P::SwitchingFrequency)),
            // v2.11.0 (#246): ZVS transition of the driving bridge; unset (0) = ideal (old result).
            TemplateParameter { optional: true, default: None, ..param!("cllc", "c_oss", "C_oss", "F", NON_NEGATIVE, 0.0, None) },
            TemplateParameter { optional: true, default: None, ..param!("cllc", "t_dead", "t_dead", "s", NON_NEGATIVE, 0.0, None) },
        ],
        roles: &[
            role!("cllc", "primary", BRIDGE, MOSFET, "example-gan-650v"),
            role!("cllc", "secondary", BRIDGE, MOSFET, "example-gan-650v"),
        ],
    },
    TemplateInfo {
        topology: TemplateTopology::BidirectionalCll,
        key: "bidirectional_cll",
        group: TemplateGroup::Resonant,
        label_key: "template.bidirectional_cll.name",
        default_name: "Bidirectional CLL 450 V ↔ 36 V, 102 kHz",
        implemented: true,
        task: None,
        modes: ALL_MODES,
        // Defaults: the tank of Hillers, Christen, Biela, EPE-PEMC 2012
        // (DOI 10.1109/EPEPEMC.2012.6397282): V_dc = 450 V, V_bat = 17–56 V (nominal 36 V),
        // n = 12.5, L_s = L_p = 172 µH, C_s = 7.5 nF (f_r = 140 kHz). Between two stiff DC
        // voltages the power at f_r with M = n·V_bat/V_dc = 1 is undefined, so f_sw =
        // 102 kHz gives the paper's nominal 1.65 kW where the power is
        // insensitive to the tank ((f/P)·dP/df ≈ 3).
        parameters: &[
            param!("bidirectional_cll", "v_in", "V_dc", "V", POSITIVE, 450.0, Some(P::InputVoltage)),
            param!("bidirectional_cll", "v_out", "V_bat", "V", POSITIVE, 36.0, Some(P::OutputVoltage)),
            param!("bidirectional_cll", "n", "n", "1", POSITIVE, 12.5, Some(P::TurnsRatio)),
            choice_param!("bidirectional_cll", "direction", "→", ["forward", "reverse"]),
            param!("bidirectional_cll", "c_s", "C_s", "F", POSITIVE, 7.5e-9, Some(P::ResonantCapacitance)),
            param!("bidirectional_cll", "l_s", "L_s", "H", POSITIVE, 172e-6, Some(P::SeriesInductance)),
            param!("bidirectional_cll", "l_p", "L_p", "H", POSITIVE, 172e-6, Some(P::MagnetizingInductance)),
            param!("bidirectional_cll", "f_sw", "f_sw", "Hz", POSITIVE, 102e3, Some(P::SwitchingFrequency)),
            // v2.11.0 (#246): ZVS transition of the driving bridge; unset (0) = ideal (old result).
            TemplateParameter { optional: true, default: None, ..param!("bidirectional_cll", "c_oss", "C_oss", "F", NON_NEGATIVE, 0.0, None) },
            TemplateParameter { optional: true, default: None, ..param!("bidirectional_cll", "t_dead", "t_dead", "s", NON_NEGATIVE, 0.0, None) },
        ],
        roles: &[
            role!("bidirectional_cll", "primary", BRIDGE, MOSFET, "example-gan-650v"),
            role!("bidirectional_cll", "secondary", BRIDGE, MOSFET, "example-si-100v"),
        ],
    },
];

// ---------------------------------------------------------------------------------------------
// Generic access to template studies
// ---------------------------------------------------------------------------------------------

fn not_a_template() -> IoError {
    IoError::Invalid("an own-circuit study is not a converter template".into())
}

/// The study as a JSON object (its file shape).
fn study_object(study: &Study) -> Result<Map<String, Value>, IoError> {
    match serde_json::to_value(study)? {
        Value::Object(m) => Ok(m),
        _ => Err(IoError::Invalid("study is not a JSON object".into())),
    }
}

/// `true` if `x` (a JSON value) is a finite number.
fn number(x: &Value) -> Option<f64> {
    x.as_f64().filter(|x| x.is_finite())
}

/// The operating-point field `key` of a template study in its registry unit; `None` if the
/// study is an own circuit, has no such parameter, or the (optional) field is absent.
pub fn template_value(study: &Study, key: &str) -> Option<f64> {
    let info = TemplateTopology::of(study)?.info();
    info.parameter(key)?;
    let obj = study_object(study).ok()?;
    obj.get("operating_point")?.get(key).and_then(number)
}

/// Every numeric operating-point parameter of a template study in registry order, with its
/// value (`None` for an absent optional field); enum parameters are left out
/// ([`template_choices`]); empty for an own-circuit study.
pub fn template_values(study: &Study) -> Vec<(&'static str, Option<f64>)> {
    let Some(t) = TemplateTopology::of(study) else {
        return Vec::new();
    };
    let op = study_object(study)
        .ok()
        .and_then(|mut o| o.remove("operating_point"));
    t.info()
        .parameters
        .iter()
        .filter(|p| !p.is_choice())
        .map(|p| {
            (
                p.key,
                op.as_ref().and_then(|o| o.get(p.key)).and_then(number),
            )
        })
        .collect()
}

/// The enum operating-point field `key` of a template study: the key of the chosen
/// [`TemplateChoice`], the parameter's default while the field is absent. `None` if the study
/// is an own circuit, has no such enum parameter, or the stored value is not one of its
/// choices.
pub fn template_choice(study: &Study, key: &str) -> Option<&'static str> {
    let p = TemplateTopology::of(study)?.info().parameter(key)?;
    if !p.is_choice() {
        return None;
    }
    let obj = study_object(study).ok()?;
    match obj.get("operating_point")?.get(key) {
        None => p.default_choice,
        Some(Value::String(s)) => p.choices.iter().find(|c| c.key == s).map(|c| c.key),
        Some(_) => None,
    }
}

/// Every enum operating-point parameter of a template study in registry order with its
/// chosen value ([`template_choice`]); empty for an own-circuit study or a template without
/// enum parameters.
pub fn template_choices(study: &Study) -> Vec<(&'static str, &'static str)> {
    let Some(t) = TemplateTopology::of(study) else {
        return Vec::new();
    };
    t.info()
        .parameters
        .iter()
        .filter(|p| p.is_choice())
        .filter_map(|p| template_choice(study, p.key).map(|c| (p.key, c)))
        .collect()
}

/// Sets the enum operating-point field `key` of a template study to the choice `choice`.
///
/// # Errors
///
/// [`IoError::Invalid`] for an own-circuit study, an unknown key, a numeric parameter, a
/// value that is not one of the parameter's choices, or a study variant that does not store
/// the field. On error `study` is unchanged.
pub fn set_template_choice(study: &mut Study, key: &str, choice: &str) -> Result<(), IoError> {
    let t = TemplateTopology::of(study).ok_or_else(not_a_template)?;
    let p = t
        .info()
        .parameter(key)
        .filter(|p| p.is_choice())
        .ok_or_else(|| {
            IoError::Invalid(format!(
                "the {t} study has no enum operating-point field \"{key}\""
            ))
        })?;
    let c = p.choices.iter().find(|c| c.key == choice).ok_or_else(|| {
        let allowed: Vec<&str> = p.choices.iter().map(|c| c.key).collect();
        IoError::Invalid(format!(
            "study.operating_point.{key} = \"{choice}\" is not one of {}",
            allowed.join(", ")
        ))
    })?;
    let mut obj = study_object(study)?;
    let op = obj
        .get_mut("operating_point")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| IoError::Invalid(format!("the {t} study has no operating point")))?;
    op.insert(key.into(), Value::from(c.key));
    let new: Study = serde_json::from_value(Value::Object(obj))?;
    // A variant that does not know the field would drop it silently.
    if template_choice(&new, key) != Some(c.key) {
        return Err(IoError::Invalid(format!(
            "the {t} study does not store study.operating_point.{key} = \"{choice}\""
        )));
    }
    *study = new;
    Ok(())
}

/// Sets the operating-point field `key` of a template study to `value` (registry unit);
/// `None` removes an optional field. Stores only (no range check besides finiteness).
///
/// # Errors
///
/// [`IoError::Invalid`] for an own-circuit study, an unknown key, a non-finite value or
/// `None` for a required field. On error `study` is unchanged.
pub fn set_template_value(study: &mut Study, key: &str, value: Option<f64>) -> Result<(), IoError> {
    let t = TemplateTopology::of(study).ok_or_else(not_a_template)?;
    let p = t.info().parameter(key).ok_or_else(|| {
        IoError::Invalid(format!(
            "the {t} study has no operating-point field \"{key}\""
        ))
    })?;
    let mut obj = study_object(study)?;
    let op = obj
        .get_mut("operating_point")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| IoError::Invalid(format!("the {t} study has no operating point")))?;
    match value {
        Some(x) if x.is_finite() => {
            op.insert(key.into(), Value::from(x));
        }
        Some(x) => {
            return Err(IoError::Invalid(format!(
                "study.operating_point.{key} = {x} is not a finite number"
            )))
        }
        None if p.optional => {
            op.remove(key);
        }
        None => {
            return Err(IoError::Invalid(format!(
                "study.operating_point.{key} of the {t} study is required"
            )))
        }
    }
    *study = serde_json::from_value(Value::Object(obj))?;
    Ok(())
}

/// The part ids of every role of a template study, in registry order (one id per position);
/// empty for an own-circuit study.
pub fn template_parts(study: &Study) -> Vec<(&'static str, Vec<String>)> {
    let Some(t) = TemplateTopology::of(study) else {
        return Vec::new();
    };
    let obj = study_object(study).unwrap_or_default();
    t.info()
        .roles
        .iter()
        .map(|r| {
            let ids = match obj.get(r.key) {
                Some(Value::String(s)) => vec![s.clone()],
                Some(Value::Array(a)) => a
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            };
            (r.key, ids)
        })
        .collect()
}

/// Sets the part ids of the role `role` of a template study ([`TemplateRole::count`] ids, in
/// position order). Only stores the ids; [`Project::validate`] checks that they resolve.
///
/// # Errors
///
/// [`IoError::Invalid`] for an own-circuit study, an unknown role or a wrong number of ids.
/// On error `study` is unchanged.
pub fn set_template_parts(study: &mut Study, role: &str, ids: Vec<String>) -> Result<(), IoError> {
    let t = TemplateTopology::of(study).ok_or_else(not_a_template)?;
    let r = t
        .info()
        .role(role)
        .ok_or_else(|| IoError::Invalid(format!("the {t} study has no part role \"{role}\"")))?;
    if ids.len() != r.count() {
        return Err(IoError::Invalid(format!(
            "study.{role} of the {t} study needs {} part id(s), got {}",
            r.count(),
            ids.len()
        )));
    }
    let mut obj = study_object(study)?;
    let v = if r.positions.is_empty() {
        Value::from(ids[0].clone())
    } else {
        Value::from(ids)
    };
    obj.insert(role.into(), v);
    *study = serde_json::from_value(Value::Object(obj))?;
    Ok(())
}

/// The study of a new project of `topology`: the registry defaults and the default placement
/// ids of every role ([`TemplateRole::default_part_ids`]), no stored schematic.
pub fn template_default_study(topology: TemplateTopology) -> Study {
    let info = topology.info();
    let mut obj = Map::new();
    obj.insert("type".into(), Value::from(info.key));
    let op: Map<String, Value> = info
        .parameters
        .iter()
        .filter_map(|p| p.default.map(|x| (p.key.to_string(), Value::from(x))))
        .collect();
    obj.insert("operating_point".into(), Value::Object(op));
    for r in info.roles {
        let ids = r.default_part_ids();
        let v = if r.positions.is_empty() {
            Value::from(ids[0].clone())
        } else {
            Value::from(ids)
        };
        obj.insert(r.key.into(), v);
    }
    // The registry and the `Study` variant are one contract; the registry test checks that
    // every default study deserialises, so this cannot fail for a consistent registry.
    serde_json::from_value(Value::Object(obj)).unwrap_or_else(|e| {
        unreachable!("registry entry {topology} does not match its Study variant: {e}")
    })
}

/// The cooling of [`template_default_project`]. The heat sink of the B6 has the example values of
/// the stored project `tests/data/v3_b6_shared_heatsink.jouleon`: 0.05 K/W case to sink and sink
/// to ambient. The junction-to-case resistance is the one of the library part, so that another
/// part brings its own.
fn default_thermal(topology: TemplateTopology, parts: &[PartRef]) -> ThermalSetup {
    let t_ambient = 40.0;
    if topology == TemplateTopology::B6 {
        let devices = parts
            .iter()
            .map(|p| HeatsinkMount {
                part: p.id.clone(),
                r_case_sink: 0.05,
                junction_case: None,
            })
            .collect();
        return ThermalSetup::SharedHeatsink {
            t_ambient,
            r_sink_ambient: 0.05,
            devices,
        };
    }
    let r_case_ambient = if topology == TemplateTopology::HalfBridge {
        1.0
    } else {
        2.0
    };
    let devices = parts
        .iter()
        .map(|p| DeviceToAmbient {
            part: p.id.clone(),
            r_case_ambient,
            junction_case: None,
        })
        .collect();
    ThermalSetup::PerDevice { t_ambient, devices }
}

/// A new project of `topology` from the registry: [`template_default_study`], one placement
/// per role position with the role's first kind and default library part, 40 °C ambient, analytic
/// mode. Every device has its own thermal path (2 K/W case to ambient, half bridge 1 K/W); the B6
/// has a shared heat sink, because its analytic mode needs one. The project calculates as it is.
pub fn template_default_project(topology: TemplateTopology) -> Project {
    let info = topology.info();
    let mut parts = Vec::new();
    for r in info.roles {
        for id in r.default_part_ids() {
            parts.push(PartRef {
                id,
                library_id: r.default_library_id.into(),
                kind: r.kinds[0],
            });
        }
    }
    let thermal = default_thermal(topology, &parts);
    Project {
        name: info.default_name.into(),
        units: UnitSystem::Si,
        parts,
        thermal,
        study: template_default_study(topology),
        simulation: Simulation::default(),
        load_profile: None,
        optimizer: None,
        transformer: None,
        sweep: None,
    }
}

impl Study {
    /// The schematic stored with a template study (format v11, `study.schematic`); `None`
    /// for none and for an own-circuit study (whose schematic is the study itself).
    pub fn template_schematic(&self) -> Option<&Schematic> {
        match self {
            Study::Buck { schematic, .. }
            | Study::HalfBridge { schematic, .. }
            | Study::B6 { schematic, .. }
            | Study::Boost { schematic, .. }
            | Study::Dab { schematic, .. }
            | Study::FullBridge { schematic, .. }
            | Study::Flyback { schematic, .. }
            | Study::PushPull { schematic, .. }
            | Study::Cllc { schematic, .. }
            | Study::BidirectionalCll { schematic, .. } => schematic.as_ref(),
            Study::Circuit { .. } => None,
        }
    }

    /// The stored-schematic field of a template study (format v11), `None` for an own-circuit
    /// study.
    pub fn template_schematic_mut(&mut self) -> Option<&mut Option<Schematic>> {
        match self {
            Study::Buck { schematic, .. }
            | Study::HalfBridge { schematic, .. }
            | Study::B6 { schematic, .. }
            | Study::Boost { schematic, .. }
            | Study::Dab { schematic, .. }
            | Study::FullBridge { schematic, .. }
            | Study::Flyback { schematic, .. }
            | Study::PushPull { schematic, .. }
            | Study::Cllc { schematic, .. }
            | Study::BidirectionalCll { schematic, .. } => Some(schematic),
            Study::Circuit { .. } => None,
        }
    }
}

/// Structural check of a v2.3.0 template study ([`Project::validate`]): (field path, value)
/// of every registry parameter (a required one must be a finite number; serde writes a
/// non-finite number as `null`) and (field path, part id) of every role position.
pub(crate) fn template_fields(study: &Study) -> Result<Vec<(String, String)>, IoError> {
    let t = TemplateTopology::of(study).ok_or_else(not_a_template)?;
    let obj = study_object(study)?;
    let op = obj.get("operating_point");
    for p in t.info().parameters {
        if p.is_choice() {
            match op.and_then(|o| o.get(p.key)) {
                None => {}
                Some(Value::String(s)) if p.choices.iter().any(|c| c.key == s) => {}
                Some(x) => {
                    return Err(IoError::Invalid(format!(
                        "study.operating_point.{} = {x} is not one of {}",
                        p.key,
                        p.choices
                            .iter()
                            .map(|c| c.key)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )))
                }
            }
            continue;
        }
        match op.and_then(|o| o.get(p.key)) {
            Some(x) if number(x).is_some() => {}
            None if p.optional => {}
            x => {
                return Err(IoError::Invalid(format!(
                    "study.operating_point.{} = {} is not a finite number",
                    p.key,
                    x.map_or("missing".into(), Value::to_string)
                )))
            }
        }
    }
    let mut ids = Vec::new();
    for (role, list) in template_parts(study) {
        let r = t.info().role(role).ok_or_else(not_a_template)?;
        if list.len() != r.count() {
            return Err(IoError::Invalid(format!(
                "study.{role} needs {} part id(s), got {}",
                r.count(),
                list.len()
            )));
        }
        for (k, id) in list.into_iter().enumerate() {
            let field = if r.positions.is_empty() {
                format!("study.{role}")
            } else {
                format!("study.{role}[{k}]")
            };
            ids.push((field, id));
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_order_and_names_match_the_enum() {
        for (k, t) in TemplateTopology::ALL.into_iter().enumerate() {
            assert_eq!(templates()[k].topology, t);
            assert_eq!(TemplateTopology::from_name(t.name()), Some(t));
            assert_eq!(
                serde_json::to_value(t).unwrap(),
                Value::from(t.name()),
                "serde name of {t}"
            );
        }
        assert_eq!(TemplateTopology::from_name("circuit"), None);
    }

    #[test]
    fn registry_entries_are_consistent() {
        for info in templates() {
            let t = info.key;
            assert_eq!(info.label_key, format!("template.{t}.name"));
            assert!(!info.modes.is_empty(), "{t}");
            assert_eq!(info.implemented, info.task.is_none(), "{t}");
            for (k, p) in info.parameters.iter().enumerate() {
                assert_eq!(p.label_key, format!("template.{t}.{}", p.key));
                assert!(
                    info.parameters[..k].iter().all(|q| q.key != p.key),
                    "{t}.{} twice",
                    p.key
                );
                assert!(p.min < p.max, "{t}.{}", p.key);
                if p.is_choice() {
                    // An enum parameter: no number, its default is one of the choices and is
                    // omitted from the file (absent = default).
                    assert_eq!(
                        (p.default, p.unit, p.optional),
                        (None, "", true),
                        "{t}.{}",
                        p.key
                    );
                    let d = p
                        .default_choice
                        .unwrap_or_else(|| panic!("{t}.{} default", p.key));
                    assert_eq!(
                        p.choices[0].key, d,
                        "{t}.{}: first choice is the default",
                        p.key
                    );
                    for (j, c) in p.choices.iter().enumerate() {
                        assert_eq!(c.label_key, format!("{}.{}", p.label_key, c.key));
                        assert!(p.choices[..j].iter().all(|q| q.key != c.key));
                    }
                    continue;
                }
                assert_eq!(p.default_choice, None, "{t}.{}", p.key);
                match p.default {
                    Some(x) => assert!(p.in_range(x), "{t}.{} default {x}", p.key),
                    None => assert!(p.optional, "{t}.{} needs a default", p.key),
                }
                if let Some(q) = p.parameter {
                    assert_eq!(q.unit(), p.unit, "{t}.{}: unit of {q}", p.key);
                }
            }
            for r in info.roles {
                assert_eq!(r.label_key, format!("template.{t}.role.{}", r.key));
                assert!(!r.kinds.is_empty(), "{t}.{}", r.key);
                assert!(r.default_library_id.starts_with("example-"));
            }
        }
    }

    #[test]
    fn default_studies_match_the_study_variants() {
        for t in TemplateTopology::ALL {
            let study = template_default_study(t);
            assert_eq!(TemplateTopology::of(&study), Some(t));
            // Every registry parameter is a field of the variant (an unknown key would be
            // dropped by serde) and every field is a registry parameter.
            let obj = study_object(&study).unwrap();
            let op = obj["operating_point"].as_object().unwrap();
            let mut fields: Vec<&str> = op.keys().map(String::as_str).collect();
            let mut keys: Vec<&str> = t
                .info()
                .parameters
                .iter()
                .filter(|p| p.default.is_some())
                .map(|p| p.key)
                .collect();
            fields.sort_unstable();
            keys.sort_unstable();
            assert_eq!(fields, keys, "{t}");
            for p in t.info().parameters {
                assert_eq!(template_value(&study, p.key), p.default, "{t}.{}", p.key);
            }
            for (role, ids) in template_parts(&study) {
                let r = t.info().role(role).unwrap();
                assert_eq!(ids, r.default_part_ids(), "{t}.{role}");
            }
            let mut keys: Vec<&str> = obj
                .keys()
                .map(String::as_str)
                .filter(|k| !["type", "operating_point"].contains(k))
                .collect();
            let mut roles: Vec<&str> = t.info().roles.iter().map(|r| r.key).collect();
            keys.sort_unstable();
            roles.sort_unstable();
            assert_eq!(keys, roles, "{t}: study fields besides the operating point");
        }
    }

    #[test]
    fn default_projects_validate_and_round_trip() {
        for t in TemplateTopology::ALL {
            let p = template_default_project(t);
            p.validate().unwrap();
            let q = Project::from_json(&p.to_json().unwrap()).unwrap();
            assert_eq!(q, p, "{t}");
        }
    }

    #[test]
    fn set_value_and_parts() {
        let mut s = template_default_study(TemplateTopology::Dab);
        set_template_value(&mut s, "phase_shift", Some(-0.25)).unwrap();
        assert_eq!(template_value(&s, "phase_shift"), Some(-0.25));
        let before = s.clone();
        for bad in [
            set_template_value(&mut s, "phase_shift", Some(f64::NAN)),
            set_template_value(&mut s, "phase_shift", None),
            set_template_value(&mut s, "duty", Some(0.5)),
            set_template_parts(&mut s, "primary", vec!["x".into()]),
            set_template_parts(&mut s, "tertiary", vec![]),
        ] {
            assert!(matches!(bad, Err(IoError::Invalid(_))));
        }
        assert_eq!(s, before);
        let ids: Vec<String> = (0..4).map(|k| format!("p{k}")).collect();
        set_template_parts(&mut s, "primary", ids.clone()).unwrap();
        assert_eq!(template_parts(&s)[0], ("primary", ids));

        let mut b = template_default_study(TemplateTopology::Buck);
        set_template_value(&mut b, "l", Some(22e-6)).unwrap();
        set_template_value(&mut b, "i_ripple", None).unwrap();
        assert_eq!(template_value(&b, "l"), Some(22e-6));
        assert_eq!(template_value(&b, "i_ripple"), None);
        set_template_parts(&mut b, "high_side", vec!["q1".into()]).unwrap();
        assert!(matches!(&b, Study::Buck { high_side, .. } if high_side == "q1"));

        let mut c = Study::Circuit {
            schematic: Schematic::default(),
            analysis: Default::default(),
            junction_temperature: None,
        };
        assert!(template_values(&c).is_empty());
        assert!(set_template_value(&mut c, "v_in", Some(1.0)).is_err());
    }

    /// An enum parameter (`direction` of the resonant templates): absent means the default,
    /// a choice is stored as its key, anything else is rejected and leaves the study as it was.
    #[test]
    fn enum_parameters_are_read_and_written_by_key() {
        let mut found = 0;
        for t in TemplateTopology::ALL {
            let study = template_default_study(t);
            assert_eq!(
                template_choices(&study).len(),
                t.info().parameters.iter().filter(|p| p.is_choice()).count()
            );
            for p in t.info().parameters.iter().filter(|p| p.is_choice()) {
                found += 1;
                let mut s = study.clone();
                assert_eq!(template_choice(&s, p.key), p.default_choice);
                // The numeric accessors do not see an enum parameter.
                assert_eq!(template_value(&s, p.key), None);
                assert!(template_values(&s).iter().all(|(k, _)| *k != p.key));
                for c in p.choices {
                    set_template_choice(&mut s, p.key, c.key).unwrap();
                    assert_eq!(template_choice(&s, p.key), Some(c.key), "{t}.{}", p.key);
                    // Stored as a string in the study's file shape; the project stays valid.
                    let json = serde_json::to_value(&s).unwrap();
                    let stored = &json["operating_point"][p.key];
                    assert!(
                        stored.is_null() && Some(c.key) == p.default_choice
                            || stored == &Value::from(c.key),
                        "{t}.{}: {stored}",
                        p.key
                    );
                    let mut project = template_default_project(t);
                    project.study = s.clone();
                    project.validate().unwrap();
                    assert_eq!(
                        Project::from_json(&project.to_json().unwrap()).unwrap(),
                        project
                    );
                }
                let before = s.clone();
                for bad in [
                    set_template_choice(&mut s, p.key, "sideways"),
                    set_template_choice(&mut s, "v_in", "forward"),
                    set_template_choice(&mut s, "nope", "forward"),
                ] {
                    assert!(matches!(bad, Err(IoError::Invalid(_))), "{t}.{}", p.key);
                }
                assert_eq!(s, before);
            }
        }
        // The resonant templates have the power direction.
        assert_eq!(found, 2);
        let mut num = template_default_study(TemplateTopology::Buck);
        assert!(set_template_choice(&mut num, "v_in", "x").is_err());
        assert_eq!(template_choice(&num, "v_in"), None);
    }

    #[test]
    fn every_template_is_implemented() {
        // v2.3.0 is complete (V23-CORE-02 … 06): no template study is a stub any more.
        for t in TemplateTopology::ALL {
            assert!(t.info().implemented, "{t}");
            assert_eq!(t.info().task, None, "{t}");
        }
    }
}
