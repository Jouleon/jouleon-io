//! # jouleon-io
//!
//! Project file format. A `.jouleon` file is JSON today; it becomes a ZIP container with
//! `project.json` plus binary results later. Every file carries an integer `format_version`;
//! older versions are migrated on load, newer ones are rejected with a clear error.
//!
//! The schema of the 1.x format (version 7) is specified in `docs/project-format.md`; the
//! current version ([`FORMAT_VERSION`] = 24) adds optional sections (8), the own-circuit
//! study (9, [`Study::Circuit`], run by [`simulate_schematic`]), library parts in the
//! schematic (10), the v2.3.0 converter templates with a stored schematic on every
//! template study (11, [`registry`]) and the transformer, core-material and lifetime keys
//! (12, [`evaluate_transformer`]), the multi-parameter sweep (13, [`sweep_project`]) and the
//! controller script of an own circuit (14, [`CircuitController`]), the inductor of every
//! topology with a plain filter inductor and the capacitor ESR (15, [`Study::inductor`],
//! [`Simulation::esr`]) and the artificial network, parasitics and settings of the EMC analysis
//! (16, [`emc`]), the common-mode choke, the losses of passive parts and the EMC filter (17), the estimate of
//! the radiated emission (18), its currents from the schematic (19) and non-linear inductors and
//! capacitors, a drawn thermal network and temperatures over time (20) and further outputs and comparators of the
//! controller, the thyristor and the frequency response (21, [`analyse_frequency`]) and data on the freewheeling
//! device of the turn-on energy (23) and resistors that heat the drawn thermal network (24); the
//! migration history is in `SCHEMA.md`. This crate only stores data: it holds no
//! physics and checks only structure (finite numbers, unique and resolvable ids), never
//! physical validity, which `jouleon-core` checks when it calculates.
//!
//! [`evaluate`] runs the study of a project: it resolves the parts in `jouleon-library`, maps
//! the thermal setup to `jouleon-core` types and calls the core's coupled loss functions. It
//! only maps data; every formula lives in `jouleon-core` (and `jouleon-fem2d` for an F_R(f)
//! given as a field-solver template). Depending on the project's [`Simulation`] settings it
//! runs the analytic losses (mode 1) or the switching (mode 2) and shooting (mode 3)
//! simulations of the core's converter templates; [`evaluate_with_waveforms`] also returns
//! the core's one-period waveforms. A buck, half-bridge, boost, full-bridge or push-pull study
//! may hold an [`Inductor`] whose core and winding losses are added to the result; the output
//! capacitor's RMS current and ESR loss are in [`ProjectResult::capacitor`].
//!
//! Since format version 7 a file may embed component definitions (user parts from the
//! datasheet import) in its `components` section: [`ProjectDocument`] holds the project with
//! them, [`resolve_component`] looks an id up in the project's components and then in the
//! built-in library, and [`evaluate_document`] evaluates with them.
//!
//! Since format version 8 a project may hold a load profile (simulation mode 4,
//! [`evaluate_mission`], CSV import [`parse_load_profile_csv`]), optimizer settings
//! ([`optimize`], [`sweep`]) and magnetics design inputs on the filter inductor
//! ([`evaluate_magnetics_design`]); [`set_parameter`] is the shared parameter → field mapping.
//!
//! Since format version 11 the [`registry`] describes every converter template (parameters
//! with SI unit, range, default and translation key; part roles; simulation modes), so that
//! the app builds its forms from Rust data; [`schematic::templates`] gives the stored
//! schematic of a template study.
//!
//! [`recognise_templates`] finds the converter templates in any schematic, and
//! [`template_project`] makes the template project from it.
//!
//! [`spice`] imports a SPICE netlist subset into a `jouleon_core::circuit::Circuit`.
//! [`schematic`] is the schematic editor's file format (`*.jsch.json`): symbols on a grid,
//! wires and net labels, net extraction to a `Circuit`, automatic placement of a netlist and
//! SPICE export.
//!
//! [`emc`] calculates the conducted emission (disturbance voltage) of a schematic with an
//! artificial network and compares it with limits.
//!
//! [`sketch`] turns the parts found in the photo of a hand-drawn circuit into such a schematic:
//! wires from the picture, hand-written values, every doubt as a question to the user.
//!
//! With the feature `surrogate` (off by default), [`surrogate_optimize`] runs the
//! surrogate-assisted optimisation of `jouleon-surrogate` with [`evaluate_point`] as kernel.

mod circuit;
mod circuit_project;
mod circuit_thermal;
mod controller;
mod dab;
pub mod detail;
mod document;
mod edit;
pub mod emc;
mod evaluate;
pub mod field;
mod frequency;
mod inductor;
mod isolated;
mod magnetics;
pub mod mains;
mod mission;
mod optimizer;
pub mod parallel;
mod params;
mod passive_loss;
mod passives;
pub mod plecs;
mod recognise;
pub mod registry;
mod resonant;
pub mod schematic;
pub mod sketch;
pub mod spice;
#[cfg(feature = "surrogate")]
mod surrogate;
mod sweep;
mod transformer;
mod v1;
mod v2;
mod v3;
mod v4;
pub mod workspace;

pub use circuit::{
    heating_end_time, simulate_schematic, simulate_schematic_at, thyristor_hold_offs,
    CircuitAnalysis, CircuitAnalysisMode, CircuitElementPower, CircuitRun, CircuitRunError,
    JunctionOverTime, JunctionStart, ThyristorHoldOff,
};
pub use circuit_project::{
    check_circuit_sweep, circuit_sweep_of, simulate_circuit_document, simulate_circuit_project,
    sweep_circuit_document, sweep_circuit_project, CircuitDeviceResult, CircuitNodeTemperature,
    CircuitProjectRun, CircuitResistorResult, CircuitSweep, CircuitSweepPoint, CircuitSweepRun,
    CircuitSweepValues, MAX_SWEEP_POINTS, SWEEP_T_AMBIENT, SWEEP_T_J,
};
pub use controller::{
    controller_gates, controller_signals, controller_steps, new_controller, simulate_controlled,
    tunable_controller, CircuitController, ControllerComparator, ControllerError, ControllerInput,
    ControllerOutput, ControllerParameter, ControllerSeries, ControllerStep, ControllerTemplate,
    ControllerTrace, OutputKind, Threshold, MAX_CONTROLLER_ENTRIES, MAX_OPERATIONS,
    MAX_SCRIPT_BYTES,
};
pub use document::{
    resolve_component, validate_components, ComponentOrigin, ProjectDocument, ResolvedComponent,
    COMPONENTS_LIBRARY_VERSION,
};
pub use edit::{
    apply_edits, changed_parameters, editable_parameters, find_parameter, new_circuit_project,
    new_project, AppliedEdit, Edit, EditOutcome, EditValue, EditableParameter, MAX_EDITS,
};
pub use evaluate::{
    evaluate, evaluate_document, evaluate_document_with_waveforms,
    evaluate_document_with_waveforms_observed, evaluate_file, evaluate_file_with_waveforms,
    evaluate_file_with_waveforms_observed, evaluate_with, evaluate_with_waveforms,
    evaluate_with_waveforms_observed, inductor_b_sat, inductor_b_sat_at, inductor_fit_range,
    inductor_params, inductor_saturation_warnings, junction_limits, loss_warning_json,
    loss_warning_message, part_recovery_free, part_t_j_max, periodic_inputs, turn_on_warnings,
    DeviceResult, Evaluation, InductorResult, PeriodicStats, ProjectResult,
};
pub use frequency::{
    analyse_document_frequency, analyse_frequency, new_frequency_analysis, new_loop_frequencies,
    FrequencyAnalysis, FrequencyCurve, FrequencyNote, FrequencyQuantity, FrequencyRun, SmallSignal,
    MAX_FREQUENCY_POINTS,
};
pub use inductor::{
    AcFactor, CoreMaterial, Fem2dAcFactor, Fem2dWindingModel, Inductor, InductorDesign,
    InductorThermal, ThermalReference, Winding,
};
pub use magnetics::{
    design_warning_message, evaluate_magnetics_design, magnetics_design_inputs,
    propose_magnetics_design, propose_magnetics_design_with_t_max, MagneticsDesignInputs,
};
pub use mission::{
    evaluate_mission, evaluate_mission_observed, load_profile_csv, load_profile_csv_for,
    parse_load_profile_csv, parse_load_profile_csv_for, CircuitChannel, MissionEvaluation,
    ProfileInterpolation, ProjectLoadProfile, INDUCTOR_DEVICE, MAX_PROFILE_SIMULATIONS,
};
pub use optimizer::{
    evaluate_point, optimize, optimize_observed, sweep, sweep_observed, sweep_run,
    OptimizerConstraints, OptimizerMethod, OptimizerObjective, OptimizerParameter,
    OptimizerSettings, ProjectOptimization, DEFAULT_MAX_EVALUATIONS, DEFAULT_X_TOL,
};
pub use params::{set_parameter, with_parameter, ProjectParameter};
pub use passive_loss::{PassiveData, PassiveLoss, PassivePart, NEAR_SATURATION};
pub use passives::{study_capacitor_current, study_inductor_waveform, CapacitorResult};
pub use recognise::{
    recognise_templates, template_project, Assumed, SymbolParameter, TemplateHint,
    TemplateHintCode, TemplateMatch,
};
pub use registry::{
    set_template_choice, set_template_parts, set_template_value, template_choice, template_choices,
    template_default_project, template_default_study, template_info, template_parts,
    template_value, template_values, templates, TemplateChoice, TemplateGroup, TemplateInfo,
    TemplateParameter, TemplateRole, TemplateTopology,
};
#[cfg(feature = "surrogate")]
pub use surrogate::{surrogate_optimize, ProjectSurrogateRun};
pub use sweep::{
    check_project_sweep, sweep_project, sweep_project_with, ProjectSweep, ProjectSweepAxis,
    ProjectSweepPoint, ProjectSweepRun, SweepOutput, SweepPointResult, SweepRange, SweepSpacing,
    SweepTarget, MAX_PROJECT_SWEEP_AXES, MAX_PROJECT_SWEEP_POINTS,
};
pub use transformer::{evaluate_transformer, example_transformer, ProjectTransformer};

use jouleon_core::thermal::{Cauer, Foster};
use jouleon_core::topology::{
    B6OperatingPoint, BidirectionalCllOperatingPoint, BoostOperatingPoint, BuckOperatingPoint,
    CllcOperatingPoint, DabOperatingPoint, FlybackOperatingPoint, FullBridgeOperatingPoint,
    HalfBridgeOperatingPoint, PushPullOperatingPoint,
};
use jouleon_library::Library;
use schematic::Schematic;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Current project format version, written by [`ProjectFile::to_json`] and [`Project::to_json`].
pub const FORMAT_VERSION: u32 = 24;

/// Oldest project format version that [`Project::from_json`] can still open (and migrate).
pub const OLDEST_SUPPORTED_VERSION: u32 = 1;

/// Largest project or schematic file in bytes (50 MiB) that [`Project::from_json`],
/// [`ProjectDocument::from_json`] and `Schematic::from_json` parse (#222). The largest example
/// projects are a few hundred kB, so the limit only stops runaway or hostile files before they
/// are parsed into memory. Callers that read from disk check the file length first
/// ([`check_file_size`]) so that such a file is not even read.
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// Checks a file length `bytes` against [`MAX_FILE_BYTES`].
///
/// # Errors
///
/// [`IoError::TooLarge`] when `bytes` exceeds the limit.
pub fn check_file_size(bytes: u64) -> Result<(), IoError> {
    if bytes > MAX_FILE_BYTES {
        Err(IoError::TooLarge {
            bytes,
            limit: MAX_FILE_BYTES,
        })
    } else {
        Ok(())
    }
}

/// A Jouleon project (format version 21): parts, thermal setup, study, simulation settings and
/// the optional load profile and optimizer settings.
///
/// The format version is not a field: it is written by [`Project::to_json`] and checked by
/// [`Project::from_json`]. Component definitions embedded in a file (format version 7
/// `components`) are not part of this type; [`ProjectDocument`] holds the project with them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// Display name of the project.
    pub name: String,
    /// Unit system of every number in the file. Only [`UnitSystem::Si`] exists.
    #[serde(default)]
    pub units: UnitSystem,
    /// Component placements used by the study and the thermal setup, referenced by
    /// [`PartRef::id`].
    pub parts: Vec<PartRef>,
    /// Thermal boundary conditions and mounting of the parts.
    pub thermal: ThermalSetup,
    /// What is calculated.
    pub study: Study,
    /// How it is calculated (since format version 4; part of the project since version 5).
    /// Absent in a file means [`Simulation::default`] (analytic).
    #[serde(default)]
    pub simulation: Simulation,
    /// Load profile of simulation mode 4 ([`evaluate_mission`]), since format version 8;
    /// `None`: no mission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_profile: Option<ProjectLoadProfile>,
    /// Optimizer settings ([`optimize`]), since format version 8; `None`: no optimizer run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimizer: Option<OptimizerSettings>,
    /// Multi-winding transformer design ([`evaluate_transformer`]), since format version 12;
    /// `None`: no transformer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transformer: Option<ProjectTransformer>,
    /// Multi-parameter sweep ([`sweep_project`]), since format version 13 (a format-12
    /// own-circuit `study.sweep` migrates to one explicit-values axis); `None`: no sweep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sweep: Option<ProjectSweep>,
}

/// Unit system marker of a project file.
///
/// Every number is SI (V, A, W, Ω, J, s, Hz, K/W, J/K); absolute temperatures are in °C and
/// temperature differences in K. The marker exists so that a later file can say otherwise
/// explicitly; an unknown value is rejected on load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitSystem {
    /// SI units, temperatures in °C.
    #[default]
    Si,
}

/// Device class of a placed part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    /// MOSFET / HEMT switch.
    Mosfet,
    /// IGBT switch.
    Igbt,
    /// Diode (free-wheeling or rectifier).
    Diode,
    /// Thyristor (since format version 21), a part of the built-in library
    /// ([`jouleon_library::find_thyristor`]).
    Thyristor,
}

/// One placement of a library part in the project.
///
/// The project stores only the reference, not the part data, so that the library stays the
/// single source of datasheet values (and their provenance).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartRef {
    /// Placement id, unique in the project (e.g. `"high_side"`), not blank.
    pub id: String,
    /// Library id of the part (e.g. `"example-si-100v"`), not blank.
    pub library_id: String,
    /// Device class of the part.
    pub kind: PartKind,
}

/// Junction-to-case thermal model given in the project, overriding the library part's model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JunctionCase {
    /// Foster network (R in K/W, tau in s).
    Foster(Foster),
    /// Cauer ladder (R in K/W, C in J/K), first stage at the junction.
    Cauer(Cauer),
}

/// A device with its own path from case to ambient (e.g. its own heat sink).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceToAmbient {
    /// [`PartRef::id`] of the device.
    pub part: String,
    /// Case-to-ambient thermal resistance in K/W (interface plus heat sink).
    pub r_case_ambient: f64,
    /// Junction-to-case model; `None` uses the library part's model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub junction_case: Option<JunctionCase>,
}

/// A device mounted on the shared heat sink.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeatsinkMount {
    /// [`PartRef::id`] of the device.
    pub part: String,
    /// Case-to-sink thermal resistance (thermal interface material) in K/W.
    pub r_case_sink: f64,
    /// Junction-to-case model; `None` uses the library part's model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub junction_case: Option<JunctionCase>,
}

/// Thermal setup of the project. It maps to `jouleon_core::thermal::SharedHeatsink` (or one
/// thermal path per device); the mapping and all physics live in `jouleon-core`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThermalSetup {
    /// Every device has its own path to ambient (no thermal coupling between devices).
    PerDevice {
        /// Ambient temperature in °C.
        t_ambient: f64,
        /// One entry per device.
        devices: Vec<DeviceToAmbient>,
    },
    /// All listed devices sit on one heat sink.
    SharedHeatsink {
        /// Ambient temperature in °C.
        t_ambient: f64,
        /// Heat sink to ambient thermal resistance in K/W.
        r_sink_ambient: f64,
        /// Devices on the heat sink.
        devices: Vec<HeatsinkMount>,
    },
}

/// Operating point of a buck study (format version 6): [`BuckOperatingPoint`] with the
/// peak-to-peak ripple given directly, as the output inductance, or both.
///
/// [`BuckPoint::operating_point`] maps it with
/// `BuckOperatingPoint::from_ripple_or_inductance` (CCM volt-second balance in the core; when
/// both are given they must agree within `RIPPLE_INDUCTANCE_REL_TOL`). The file stores only
/// what was given.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BuckPoint {
    /// Input voltage in V.
    pub v_in: f64,
    /// Output voltage in V.
    pub v_out: f64,
    /// Output (inductor DC) current in A.
    pub i_out: f64,
    /// Peak-to-peak inductor ripple in A; optional since format version 6 when `l` is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub i_ripple: Option<f64>,
    /// Output inductance in H (since format version 6); the ripple follows from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l: Option<f64>,
    /// Switching frequency in Hz.
    pub f_sw: f64,
}

impl BuckPoint {
    /// The core operating point: `BuckOperatingPoint::from_ripple_or_inductance`.
    ///
    /// # Errors
    ///
    /// [`IoError::Calculation`] when neither `i_ripple` nor `l` is given, when both disagree,
    /// or for values the core rejects.
    pub fn operating_point(&self) -> Result<BuckOperatingPoint, IoError> {
        BuckOperatingPoint::from_ripple_or_inductance(
            self.v_in,
            self.v_out,
            self.i_out,
            self.f_sw,
            self.i_ripple,
            self.l,
        )
        .map_err(IoError::Calculation)
    }
}

impl From<BuckOperatingPoint> for BuckPoint {
    /// The point with the ripple given (no inductance).
    fn from(op: BuckOperatingPoint) -> Self {
        Self {
            v_in: op.v_in,
            v_out: op.v_out,
            i_out: op.i_out,
            i_ripple: Some(op.i_ripple),
            l: None,
            f_sw: op.f_sw,
        }
    }
}

/// Operating point of a push-pull study: the core's operating point and the leakage inductance.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PushPullPoint {
    /// Voltages, currents, turns ratio and frequency (SI units).
    #[serde(flatten)]
    pub converter: PushPullOperatingPoint,
    /// Total leakage inductance of the transformer in H (finite, > 0), referred to one primary half (since
    /// format version 22). It lowers the turn-on energy of the switches and sets the clamp loss in every mode;
    /// in the switching / shooting modes it is the leakage of the circuit. `None`:
    /// [`PushPullOperatingPoint::assumed_leakage`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l_lk: Option<f64>,
}

impl From<PushPullOperatingPoint> for PushPullPoint {
    /// The operating point with the assumed leakage.
    fn from(converter: PushPullOperatingPoint) -> Self {
        Self {
            converter,
            l_lk: None,
        }
    }
}

impl std::ops::Deref for PushPullPoint {
    type Target = PushPullOperatingPoint;

    fn deref(&self) -> &PushPullOperatingPoint {
        &self.converter
    }
}

impl PushPullPoint {
    /// Mode-1 losses with the leakage at the junction temperatures `t_j` in °C (switches a, b,
    /// rectifiers a, b): [`PushPullOperatingPoint::losses_with_leakage`].
    pub(crate) fn losses(
        &self,
        switches: &[jouleon_core::losses::MosfetParams; 2],
        rectifiers: &[jouleon_core::losses::DiodeParams; 2],
        t_j: [f64; 4],
    ) -> jouleon_core::Result<jouleon_core::topology::PushPullLosses> {
        let ([s_a, s_b], [r_a, r_b]) = (switches, rectifiers);
        self.converter
            .losses_with_leakage([s_a, s_b], [r_a, r_b], t_j, self.leakage()?)
    }

    /// Leakage in H: `l_lk`, which must be > 0 in every mode, or the assumed one.
    pub(crate) fn leakage(&self) -> jouleon_core::Result<f64> {
        match self.l_lk {
            Some(l) if !(l.is_finite() && l > 0.0) => Err(jouleon_core::Error::InvalidParameter(
                format!("push-pull l_lk = {l} H must be finite and > 0"),
            )),
            Some(l) => Ok(l),
            None => self.assumed_leakage(),
        }
    }

    /// The core's circuit template with the leakage, `c_out` in F.
    pub(crate) fn template(
        &self,
        c_out: f64,
        devices: Vec<jouleon_core::circuit::templates::TemplateDevice>,
    ) -> jouleon_core::Result<jouleon_core::circuit::templates::PushPullTemplate> {
        use jouleon_core::circuit::templates::PushPullTemplate;

        let t = PushPullTemplate::from_operating_point(&self.converter, c_out, devices)?;
        match self.l_lk {
            Some(l) => t.with_leakage(l),
            None => Ok(t),
        }
    }
}

/// The kind of study in a project.
// A project holds exactly one study, so the size of the B6 variant (12 ids inline) does not
// matter; boxing it would only complicate construction and pattern matching.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Study {
    /// Synchronous buck converter, simulation mode 1.
    Buck {
        /// Operating point (SI units); since format version 6 the ripple may be given as the
        /// inductance instead ([`BuckPoint`]).
        operating_point: BuckPoint,
        /// [`PartRef::id`] of the high-side switch.
        high_side: String,
        /// [`PartRef::id`] of the low-side switch.
        low_side: String,
        /// Output inductor whose core and winding losses are evaluated (since format
        /// version 5); `None`: the inductor is ideal and not part of the loss balance.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inductor: Option<Inductor>,
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Synchronous DC-DC half bridge (MOSFET leg), simulation mode 1. Since format version 3.
    HalfBridge {
        /// Operating point (SI units, see [`HalfBridgeOperatingPoint`]).
        operating_point: HalfBridgeOperatingPoint,
        /// [`PartRef::id`] of the high-side switch (kind `mosfet`).
        high_side: String,
        /// [`PartRef::id`] of the low-side switch (kind `mosfet`).
        low_side: String,
        /// Output inductor whose core and winding losses are evaluated (since format version
        /// 15); `None`: the inductor is ideal and not part of the loss balance.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inductor: Option<Inductor>,
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Three-phase B6 inverter with sine PWM (IGBT + antiparallel diode per position),
    /// simulation mode 1. Since format version 3.
    ///
    /// Position order of both arrays (the order of `jouleon_core`'s B6 heat sink):
    /// a upper, a lower, b upper, b lower, c upper, c lower. The core model assumes identical
    /// devices, so all six IGBT placements (and all six diode placements) must use the same
    /// library part when the project is evaluated.
    B6 {
        /// Operating point (SI units, see [`B6OperatingPoint`]).
        operating_point: B6OperatingPoint,
        /// [`PartRef::id`]s of the six IGBTs (kind `igbt`), in position order.
        igbts: [String; 6],
        /// [`PartRef::id`]s of the six antiparallel diodes (kind `diode`), in position order.
        diodes: [String; 6],
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Synchronous or asynchronous boost converter (non-isolated step-up) (since format
    /// version 11): a MOSFET or diode rectifier and a MOSFET low-side switch; CCM and, with a
    /// diode, DCM (`jouleon_core::topology::BoostOperatingPoint`). Modes 1, 2/3 (needs
    /// `simulation.c_out`) and 4.
    Boost {
        /// Operating point (SI units, see `jouleon_core::topology::BoostOperatingPoint`).
        operating_point: BoostOperatingPoint,
        /// [`PartRef::id`] of the high-side rectifier: a synchronous MOSFET (kind
        /// `mosfet`) or a boost diode (kind `diode`).
        high_side: String,
        /// [`PartRef::id`] of the low-side (main) switch (kind `mosfet`).
        low_side: String,
        /// Input inductor whose core and winding losses are evaluated (since format version
        /// 15); `None`: the inductor is ideal and not part of the loss balance.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inductor: Option<Inductor>,
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Dual active bridge (two full bridges, series inductance, transformer; single
    /// phase shift) (since format version 11). Analytic mode:
    /// `jouleon_core::topology::DabOperatingPoint`; switching / shooting modes:
    /// `jouleon_core::circuit::templates::DabTemplate` between two ideal DC sources (no
    /// simulation parameters needed; per-device thermal setup).
    Dab {
        /// Operating point (SI units, see `jouleon_core::topology::DabOperatingPoint`).
        operating_point: DabOperatingPoint,
        /// [`PartRef::id`]s of the primary full bridge (kind `mosfet`): leg a
        /// upper, a lower, b upper, b lower.
        primary: [String; 4],
        /// [`PartRef::id`]s of the secondary full bridge (kind `mosfet`), same
        /// order.
        secondary: [String; 4],
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Isolated phase-shifted full-bridge DC-DC converter (PSFB) (since format version
    /// 11). Analytic mode: `jouleon_core::topology::FullBridgeOperatingPoint` (mode 1);
    /// switching / shooting modes: `jouleon_core::circuit::templates::FullBridgeTemplate`
    /// (`simulation.c_out` optional, default the template's nominal output capacitance).
    FullBridge {
        /// Operating point (SI units, see `jouleon_core::topology::FullBridgeOperatingPoint`).
        operating_point: FullBridgeOperatingPoint,
        /// [`PartRef::id`]s of the primary full bridge (kind `mosfet`): leg a
        /// upper, a lower, b upper, b lower.
        primary: [String; 4],
        /// [`PartRef::id`]s of the secondary rectifier bridge (kind `diode`, or
        /// `mosfet` for synchronous rectification), same order.
        rectifier: [String; 4],
        /// Output inductor whose core and winding losses are evaluated (since format version
        /// 15); `None`: the inductor is ideal and not part of the loss balance.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inductor: Option<Inductor>,
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Flyback converter (coupled inductor, RCD clamp) (since format version 11). All modes;
    /// the analytic mode also covers DCM, while the switching / shooting modes (modes 2 and 3,
    /// `jouleon_core::circuit::templates::FlybackTemplate`) need CCM, a leakage l_lk > 0 and
    /// `simulation.c_out`.
    Flyback {
        /// Operating point (SI units, see `jouleon_core::topology::FlybackOperatingPoint`).
        operating_point: FlybackOperatingPoint,
        /// [`PartRef::id`] of the primary switch (kind `mosfet`).
        switch: String,
        /// [`PartRef::id`] of the output rectifier (kind `diode`, or `mosfet` for
        /// synchronous rectification).
        rectifier: String,
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Push-pull converter (centre-tapped primary and secondary) (since format version
    /// 11). All modes: analytic mode `jouleon_core::topology::PushPullOperatingPoint`;
    /// switching / shooting modes `jouleon_core::circuit::templates::PushPullTemplate`
    /// (`simulation.c_out` optional, default the template's nominal output capacitance).
    PushPull {
        /// Operating point (SI units) with the leakage inductance (since format version 22).
        operating_point: PushPullPoint,
        /// [`PartRef::id`]s of the two primary switches (kind `mosfet`), half
        /// winding a then b.
        switches: [String; 2],
        /// [`PartRef::id`]s of the two secondary rectifiers (kind `diode` or
        /// `mosfet`), half winding a then b.
        rectifier: [String; 2],
        /// Output inductor whose core and winding losses are evaluated (since format version
        /// 15); `None`: the inductor is ideal and not part of the loss balance.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inductor: Option<Inductor>,
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Symmetric bidirectional CLLC resonant converter (since format version 11), power
    /// direction `operating_point.direction` (`forward` default, omitted; `reverse`).
    /// Analytic mode: `jouleon_core::topology::CllcOperatingPoint` (exact steady
    /// state with ideal edges); switching / shooting modes: `jouleon_core::circuit::templates::
    /// CllcTemplate` between two ideal DC sources (no simulation parameters needed;
    /// `simulation.ss_tol` defaults to `RESONANT_SS_TOL` there).
    Cllc {
        /// Operating point (SI units, see `jouleon_core::topology::CllcOperatingPoint`).
        operating_point: CllcOperatingPoint,
        /// [`PartRef::id`]s of the primary full bridge (kind `mosfet`): leg a
        /// upper, a lower, b upper, b lower.
        primary: [String; 4],
        /// [`PartRef::id`]s of the secondary full bridge (kind `mosfet`), same
        /// order.
        secondary: [String; 4],
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Bidirectional CLL resonant converter (LLC tank C_s–L_s in series, L_p as
    /// magnetizing inductance; A. Hillers, D. Christen, J. Biela, "Design of a Highly
    /// Efficient Bidirectional Isolated LLC Resonant Converter", EPE-PEMC 2012, DOI
    /// 10.1109/EPEPEMC.2012.6397282) (since format version 11), power direction
    /// `operating_point.direction` (`forward` default, omitted; `reverse`). Analytic mode:
    /// `jouleon_core::topology::BidirectionalCllOperatingPoint` (exact steady
    /// state with ideal edges); switching / shooting modes: `jouleon_core::circuit::templates::
    /// BidirectionalCllTemplate` like the CLLC.
    BidirectionalCll {
        /// Operating point (SI units, see `jouleon_core::topology::BidirectionalCllOperatingPoint`).
        operating_point: BidirectionalCllOperatingPoint,
        /// [`PartRef::id`]s of the primary full bridge (kind `mosfet`): leg a
        /// upper, a lower, b upper, b lower.
        primary: [String; 4],
        /// [`PartRef::id`]s of the secondary full bridge (kind `mosfet`,
        /// synchronous rectification), same order.
        secondary: [String; 4],
        /// Schematic stored with the template project (since format version 11); `None`:
        /// none stored. Data only: the study is calculated from the operating point.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schematic: Option<Schematic>,
    },
    /// Own circuit drawn in the schematic editor, simulated as drawn (since format version
    /// 9). The study holds the schematic (the data of a `*.jsch.json` file of schematic
    /// format version 1, without its `format_version`) and its analysis settings; the
    /// `simulation` section is kept but not used. Since format version 10 a diode, MOSFET or
    /// IGBT symbol may name a part of `parts` (`Symbol::part`): its datasheet model sets the
    /// on-state values at the junction temperature, and the thermal setup couples the
    /// junction temperatures ([`simulate_circuit_project`]); `junction_temperature` and
    /// `sweep` are also version 10. Since format version 13 the sweep is the project's
    /// [`Project::sweep`].
    Circuit {
        /// The schematic: symbols with their parameters (SI units), wires, junctions.
        schematic: Schematic,
        /// Analysis settings (transient or periodic steady state).
        #[serde(default)]
        analysis: CircuitAnalysis,
        /// Fixed junction temperature in °C of every device with a library part (since
        /// format version 10); `None`: electro-thermal coupling through `thermal`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        junction_temperature: Option<f64>,
    },
}

/// How [`evaluate`] calculates the study (the `simulation` section, since format version 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimulationMode {
    /// Simulation mode 1: the closed-form losses of `jouleon_core::topology` (the only mode of
    /// format versions 1 to 3).
    #[default]
    Analytic,
    /// Simulation mode 2: the converter template's circuit integrated period after period
    /// from its start-up state until it repeats (`PeriodicMode::BruteForce` of
    /// `jouleon_core::circuit::templates::simulate_periodic`).
    Switching,
    /// Simulation mode 3: periodic steady state of the converter template's circuit by
    /// Newton shooting (`PeriodicMode::Shooting`).
    Shooting,
}

/// The `simulation` section of a project file (since format version 4, [`Project::simulation`]
/// since version 5): the mode and its solver options.
///
/// Every option is optional; `None` means "the default stated on the field". Options that the
/// chosen mode does not use are kept (round trip) and ignored, so switching the mode back and
/// forth in the app does not lose them. Only finiteness is checked on load; ranges are checked
/// by `jouleon-core` when it calculates ([`IoError::Calculation`]) or by [`evaluate_file`]
/// ([`IoError::Invalid`]).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Simulation {
    /// Which calculation [`evaluate_file`] runs.
    pub mode: SimulationMode,
    /// `switching`: simulated time budget in s (> 0). The brute-force run may integrate at
    /// most floor(`t_stop` / T) periods of length T (T = 1/f_sw for buck and half bridge,
    /// 1/f_out for B6); fewer than one period is an error. Combined with `max_periods` the
    /// smaller limit applies. Unused by the other modes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_stop: Option<f64>,
    /// `switching` / `shooting`: relative local-truncation-error tolerance of the
    /// integration (dimensionless, > 0). Default: the core default of
    /// `PeriodicOptions::new` (1e-4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_tol: Option<f64>,
    /// `switching`: maximum number of periods (≥ 1). Default: the core default of
    /// `PeriodicOptions::new` (100 000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_periods: Option<u64>,
    /// `switching` / `shooting`: steady-state tolerance on the scaled residual
    /// max |x(T) − x₀| / max(|x₀|, 1) (dimensionless, > 0). Default: the core default of
    /// `PeriodicOptions::new` (1e-9); for the resonant templates (CLLC, bidirectional CLL)
    /// `jouleon_core::circuit::templates::RESONANT_SS_TOL` (1e-7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ss_tol: Option<f64>,
    /// `switching` / `shooting`: largest integration step in s (> 0). Default: one hundredth
    /// of the switching period, 1/(100·f_sw) with f_sw of the study's operating point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h_max: Option<f64>,
    /// Output capacitance of the template circuit in F (> 0). The analytic operating point does
    /// not define it: `switching` / `shooting` require it for buck, half bridge, boost and
    /// flyback (no default); full bridge and push-pull use the core's nominal value without it.
    /// Where set, it is also the output capacitor of the template schematic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c_out: Option<f64>,
    /// Equivalent series resistance of the output capacitor in Ω (≥ 0, since format version 15),
    /// constant over frequency and temperature: its loss ESR·I_rms² counts in the total loss
    /// and the efficiency, its voltage in the output ripple ([`ProjectResult::capacitor`]). In
    /// every mode; the simulated circuit and the template schematic stay without it. `None`: no
    /// ESR loss.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub esr: Option<f64>,
    /// `switching` / `shooting`, B6: output (fundamental) frequency in Hz (> 0, f_sw an
    /// integer multiple of it). The analytic operating point does not define it, so it is
    /// required for the B6 study (no default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f_out: Option<f64>,
}

impl Simulation {
    /// Structural check: every number that is given is finite, `esr` is not negative.
    pub fn validate(&self) -> Result<(), IoError> {
        for (name, x) in [
            ("t_stop", self.t_stop),
            ("rel_tol", self.rel_tol),
            ("ss_tol", self.ss_tol),
            ("h_max", self.h_max),
            ("c_out", self.c_out),
            ("esr", self.esr),
            ("f_out", self.f_out),
        ] {
            if let Some(x) = x {
                if !x.is_finite() {
                    return Err(IoError::Invalid(format!(
                        "simulation.{name} = {x} is not a finite number"
                    )));
                }
            }
        }
        if let Some(esr) = self.esr.filter(|&x| x < 0.0) {
            return Err(IoError::Invalid(format!(
                "simulation.esr = {esr} Ω must not be negative"
            )));
        }
        Ok(())
    }
}

/// The format-4 split view of a project file: the project inputs with the simulation section
/// held next to them. Kept for callers written against format version 4; new code uses
/// [`Project`], which holds [`Project::simulation`] itself since version 5.
///
/// In this view `project.simulation` is not used: [`ProjectFile::from_json`] sets it to
/// [`Simulation::default`] and puts the file's section into `simulation`;
/// [`ProjectFile::to_json`] and [`evaluate_file`] use `simulation`. Lossless round trip as
/// [`Project`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectFile {
    /// Parts, thermal setup and study (`project.simulation` is ignored, see above).
    pub project: Project,
    /// Simulation mode and solver options (default: analytic, no options).
    pub simulation: Simulation,
}

impl From<Project> for ProjectFile {
    /// Splits the simulation section off the project.
    fn from(mut project: Project) -> Self {
        let simulation = std::mem::take(&mut project.simulation);
        ProjectFile {
            project,
            simulation,
        }
    }
}

impl From<ProjectFile> for Project {
    /// Puts the file's simulation section into the project.
    fn from(file: ProjectFile) -> Self {
        Project {
            simulation: file.simulation,
            ..file.project
        }
    }
}

/// Errors when reading or writing a project file.
#[derive(Debug)]
pub enum IoError {
    /// The text is not valid JSON or does not match the schema of its version.
    Json(serde_json::Error),
    /// The file has no integer `format_version` key at the top level.
    MissingVersion,
    /// The file's format version is not supported: newer than [`FORMAT_VERSION`] (written by a
    /// newer Jouleon) or older than [`OLDEST_SUPPORTED_VERSION`].
    UnsupportedVersion(u64),
    /// The project is well-formed JSON but inconsistent (e.g. a dangling part id or a
    /// non-finite number); the text says where. [`evaluate`] also uses it for a project that
    /// cannot be evaluated as stored (unknown library id, part kind mismatch, missing thermal
    /// entry).
    Invalid(String),
    /// [`evaluate`]: the project is valid but asks for a combination that `jouleon-core` does
    /// not offer yet (e.g. a buck on a shared heat sink); the text says which.
    Unsupported(String),
    /// [`evaluate`]: `jouleon-core` rejected the inputs or did not converge.
    Calculation(jouleon_core::Error),
    /// The file is larger than `limit` bytes ([`MAX_FILE_BYTES`]); `bytes` is its length. It
    /// is not parsed.
    TooLarge { bytes: u64, limit: u64 },
}

impl std::fmt::Display for IoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IoError::Json(e) => write!(f, "invalid project file: {e}"),
            IoError::MissingVersion => {
                write!(f, "invalid project file: no integer \"format_version\"")
            }
            IoError::UnsupportedVersion(v) if *v > u64::from(FORMAT_VERSION) => write!(
                f,
                "project format version {v} is newer than this Jouleon supports \
                 (up to {FORMAT_VERSION}); update Jouleon to open it"
            ),
            IoError::UnsupportedVersion(v) => write!(
                f,
                "unsupported project format version {v} (supported: \
                 {OLDEST_SUPPORTED_VERSION} to {FORMAT_VERSION})"
            ),
            IoError::Invalid(msg) => write!(f, "invalid project: {msg}"),
            IoError::Unsupported(msg) => write!(f, "not supported: {msg}"),
            IoError::Calculation(e) => write!(f, "calculation failed: {e}"),
            IoError::TooLarge { bytes, limit } => write!(
                f,
                "file too large: {bytes} bytes, at most {limit} bytes ({} MiB) are read",
                limit / (1024 * 1024)
            ),
        }
    }
}

impl std::error::Error for IoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            IoError::Json(e) => Some(e),
            IoError::Calculation(e) => Some(e),
            _ => None,
        }
    }
}

impl IoError {
    /// `true` for [`IoError::UnsupportedVersion`] of a file written by a newer Jouleon
    /// (format version above [`FORMAT_VERSION`]); the app shows "made with a newer Jouleon,
    /// please update" for it.
    pub fn is_newer_version(&self) -> bool {
        matches!(self, IoError::UnsupportedVersion(v) if *v > u64::from(FORMAT_VERSION))
    }
}

impl From<serde_json::Error> for IoError {
    fn from(e: serde_json::Error) -> Self {
        IoError::Json(e)
    }
}

impl ProjectFile {
    /// [`Project::to_json`] of the project with this file's `simulation` section.
    pub fn to_json(&self) -> Result<String, IoError> {
        write_json(&self.project, &self.simulation, &Library::default())
    }

    /// [`Project::from_json`], split into the project inputs and the simulation section.
    pub fn from_json(s: &str) -> Result<Self, IoError> {
        Project::from_json(s).map(ProjectFile::from)
    }

    /// [`Project::validate`] of the project and [`Simulation::validate`] of `simulation`.
    pub fn validate(&self) -> Result<(), IoError> {
        self.project.validate()?;
        self.simulation.validate()
    }
}

/// Writes `project` with the simulation section `simulation` and the embedded `components`
/// (omitted when empty) as a current-version file. The caller validates the components.
pub(crate) fn write_json(
    project: &Project,
    simulation: &Simulation,
    components: &Library,
) -> Result<String, IoError> {
    project.validate()?;
    simulation.validate()?;
    // The version goes first so that it is visible at the top of the file; the other keys
    // keep the declaration order of the structs (stable, diff-friendly output), with the
    // simulation section after the study as in version 4 and the (possibly long) component
    // definitions last.
    #[derive(Serialize)]
    struct Envelope<'a> {
        format_version: u32,
        name: &'a str,
        units: UnitSystem,
        parts: &'a [PartRef],
        thermal: &'a ThermalSetup,
        study: &'a Study,
        simulation: &'a Simulation,
        #[serde(skip_serializing_if = "Option::is_none")]
        load_profile: &'a Option<ProjectLoadProfile>,
        #[serde(skip_serializing_if = "Option::is_none")]
        optimizer: &'a Option<OptimizerSettings>,
        #[serde(skip_serializing_if = "Option::is_none")]
        transformer: &'a Option<ProjectTransformer>,
        #[serde(skip_serializing_if = "Option::is_none")]
        sweep: &'a Option<ProjectSweep>,
        #[serde(skip_serializing_if = "Library::is_empty")]
        components: &'a Library,
    }
    Ok(serde_json::to_string_pretty(&Envelope {
        format_version: FORMAT_VERSION,
        name: &project.name,
        units: project.units,
        parts: &project.parts,
        thermal: &project.thermal,
        study: &project.study,
        simulation,
        load_profile: &project.load_profile,
        optimizer: &project.optimizer,
        transformer: &project.transformer,
        sweep: &project.sweep,
        components,
    })?)
}

/// The first version-24 feature the project uses, for messages; `None` if it uses none.
fn v24_feature(p: &Project) -> Option<&'static str> {
    use schematic::SymbolData as D;
    let schematic = match &p.study {
        Study::Circuit { schematic, .. } => schematic,
        s => s.template_schematic()?,
    };
    if !schematic.heating_resistors().is_empty() {
        return Some("resistor as \"device\" of \"device_heat\"");
    }
    let constant = D::resistor(1.0);
    let depends = |s: &schematic::Symbol| match (&s.data, &constant) {
        (
            D::Resistor { tc, t_ref, .. },
            D::Resistor {
                tc: t, t_ref: u, ..
            },
        ) => tc != t || t_ref != u,
        _ => false,
    };
    (schematic.symbols.iter().any(depends)).then_some("\"tc\" and \"t_ref\" of a resistor")
}

/// The first version-22 feature the project uses, for messages; `None` if it uses none.
fn v22_feature(p: &Project) -> Option<&'static str> {
    match &p.study {
        Study::PushPull {
            operating_point, ..
        } if operating_point.l_lk.is_some() => Some("study.operating_point.l_lk of the push-pull"),
        Study::Flyback {
            operating_point, ..
        } if operating_point.c_oss != 0.0 => Some("study.operating_point.c_oss of the flyback"),
        _ => None,
    }
}

/// The first version-21 feature the project uses, for messages; `None` if it uses none.
fn v21_feature(p: &Project) -> Option<&'static str> {
    if p.parts.iter().any(|x| x.kind == PartKind::Thyristor) {
        return Some("parts of kind \"thyristor\"");
    }
    let schematic = match &p.study {
        Study::Circuit {
            schematic,
            analysis,
            ..
        } => {
            if analysis.frequency_response.is_some() {
                return Some("study.analysis.frequency_response");
            }
            if let Some(c) = &analysis.controller {
                if c.outputs.iter().any(|o| o.kind != OutputKind::Duty) {
                    return Some("controller outputs with a \"kind\"");
                }
                if !c.comparators.is_empty() || c.t_comparator != 0.0 {
                    return Some("comparators of the controller");
                }
                if c.reads_temperature() {
                    return Some("junction temperature as a signal of the controller");
                }
            }
            schematic
        }
        s => s.template_schematic()?,
    };
    let thyristor = |s: &schematic::Symbol| s.kind() == schematic::SymbolKind::Thyristor;
    (schematic.symbols.iter().any(thyristor)).then_some("schematic symbol \"thyristor\"")
}

/// The first version-20 feature the project uses, for messages; `None` if it uses none.
fn v20_feature(p: &Project) -> Option<&'static str> {
    use schematic::SymbolData as D;
    let profile = p.load_profile.as_ref();
    if profile.is_some_and(|l| !l.circuit_channels.is_empty()) {
        return Some("load_profile.circuit_channels");
    }
    let schematic = match &p.study {
        Study::Circuit {
            schematic,
            analysis,
            ..
        } => {
            if analysis.junction_over_time.is_some() {
                return Some("study.analysis.junction_over_time");
            }
            schematic
        }
        s => s.template_schematic()?,
    };
    schematic.symbols.iter().find_map(|s| match &s.data {
        D::Inductor { saturation, .. } => saturation.as_ref().map(|_| "inductor \"saturation\""),
        D::Capacitor { bias, .. } => bias.as_ref().map(|_| "capacitor \"bias\""),
        d => (d.kind().is_thermal()).then_some("symbols of a thermal network"),
    })
}

/// The first version-19 feature the project uses, for messages; `None` if it uses none.
fn v19_feature(p: &Project) -> Option<&'static str> {
    let Study::Circuit { analysis, .. } = &p.study else {
        return None;
    };
    let radiated = analysis.emc.as_ref()?.radiated.as_ref()?;
    let from_circuit = radiated.sources.iter().any(|s| s.circuit.is_some());
    from_circuit.then_some("study.analysis.emc.radiated.sources.circuit")
}

/// The first version-18 feature the project uses, for messages; `None` if it uses none.
fn v18_feature(p: &Project) -> Option<&'static str> {
    let Study::Circuit { analysis, .. } = &p.study else {
        return None;
    };
    let emc = analysis.emc.as_ref()?;
    emc.radiated.as_ref().map(|_| "study.analysis.emc.radiated")
}

/// The first version-17 feature the project uses, for messages; `None` if it uses none.
fn v17_feature(p: &Project) -> Option<&'static str> {
    let schematic = match &p.study {
        Study::Circuit {
            schematic,
            analysis,
            ..
        } => {
            if !analysis.passives.is_empty() {
                return Some("study.analysis.passives");
            }
            let edges = analysis.emc.as_ref().and_then(|e| e.edges.as_ref());
            if let Some(e) = edges {
                if e.igbt.is_some() || !e.igbts.is_empty() || e.r_th.is_some() || e.device.is_none()
                {
                    return Some("study.analysis.emc.edges with IGBTs or r_th");
                }
            }
            if analysis.emc.as_ref().is_some_and(|e| e.filter.is_some()) {
                return Some("study.analysis.emc.filter");
            }
            schematic
        }
        s => s.template_schematic()?,
    };
    let is_choke = |s: &schematic::Symbol| matches!(s.data, schematic::SymbolData::CmChoke(_));
    if schematic.symbols.iter().any(is_choke) {
        Some("schematic symbol \"cm_choke\"")
    } else if schematic
        .symbols
        .iter()
        .any(|s| s.parasitics.c_winding.is_some())
    {
        Some("schematic symbol parasitic \"c_winding\"")
    } else if schematic
        .symbols
        .iter()
        .any(|s| s.parasitics.r_par.is_some())
    {
        Some("schematic symbol parasitic \"r_par\"")
    } else {
        None
    }
}

/// The first version-16 feature the project uses, for messages; `None` if it uses none.
fn v16_feature(p: &Project) -> Option<&'static str> {
    let schematic = match &p.study {
        Study::Circuit {
            analysis: CircuitAnalysis { emc: Some(_), .. },
            ..
        } => return Some("study.analysis.emc"),
        Study::Circuit { schematic, .. } => schematic,
        s => s.template_schematic()?,
    };
    let is_lisn = |s: &schematic::Symbol| matches!(s.data, schematic::SymbolData::Lisn(_));
    if schematic.symbols.iter().any(is_lisn) {
        Some("schematic symbol \"lisn\"")
    } else if schematic.symbols.iter().any(|s| !s.parasitics.is_empty()) {
        Some("schematic symbol \"parasitics\"")
    } else {
        None
    }
}

/// The first version-15 feature the project uses, for messages; `None` if it uses none.
fn v15_feature(p: &Project) -> Option<&'static str> {
    if p.simulation.esr.is_some() {
        Some("simulation.esr")
    } else if !matches!(p.study, Study::Buck { .. }) && p.study.inductor().is_some() {
        Some("study.inductor outside a buck study")
    } else {
        None
    }
}

/// The first version-12 feature the project uses, for messages; `None` if it uses none.
fn v12_feature(p: &Project) -> Option<&'static str> {
    if p.transformer.is_some() {
        return Some("\"transformer\" section");
    }
    if let Some(l) = &p.load_profile {
        if l.rainflow_hysteresis.is_some() || l.lifetime.is_some() {
            return Some("load_profile.rainflow_hysteresis / lifetime");
        }
    }
    if let Study::Buck {
        inductor: Some(l), ..
    } = &p.study
    {
        if l.thermal.c_th.is_some()
            || matches!(
                l.core,
                CoreMaterial::Steinmetz {
                    steinmetz_t: Some(_),
                    ..
                }
            )
            || l.design
                .as_ref()
                .is_some_and(|d| d.mu_bias.is_some() || d.steinmetz_t.is_some())
        {
            return Some("study.inductor core-material or c_th keys");
        }
    }
    None
}

/// The first version-11 feature the project uses, for messages; `None` if it uses none.
fn v11_feature(p: &Project) -> Option<String> {
    let t = TemplateTopology::of(&p.study)?;
    if !matches!(
        t,
        TemplateTopology::Buck | TemplateTopology::HalfBridge | TemplateTopology::B6
    ) {
        Some(format!("\"{t}\" study"))
    } else if p.study.template_schematic().is_some() {
        Some("study.schematic".into())
    } else {
        None
    }
}

/// The first version-10 key the project uses, for messages; `None` if it uses none.
fn v10_feature(p: &Project) -> Option<&'static str> {
    let Study::Circuit {
        schematic,
        junction_temperature,
        ..
    } = &p.study
    else {
        return None;
    };
    if schematic.symbols.iter().any(|s| s.part.is_some()) {
        Some("schematic symbol \"part\"")
    } else if junction_temperature.is_some() {
        Some("study.junction_temperature")
    } else if p.sweep.is_some() {
        Some("study.sweep")
    } else {
        None
    }
}

/// Reads the `components` section of a version-7 file: the record lists of a library file of
/// [`COMPONENTS_LIBRARY_VERSION`] (`parts` and `igbts`, both optional here), read and
/// validated by `jouleon_library::read_library`.
fn read_components(section: Value) -> Result<Library, IoError> {
    let Value::Object(mut obj) = section else {
        return Err(IoError::Invalid(
            "components must be an object with the lists \"parts\" and \"igbts\"".into(),
        ));
    };
    obj.insert(
        "format_version".into(),
        Value::from(COMPONENTS_LIBRARY_VERSION),
    );
    obj.entry("parts")
        .or_insert_with(|| Value::Array(Vec::new()));
    let text = serde_json::to_string(&Value::Object(obj))?;
    jouleon_library::read_library(&text).map_err(|e| IoError::Invalid(format!("components: {e}")))
}

/// Migration of a file of version < 13 (a top-level `sweep` key is refused by the caller): an
/// own-circuit `study.sweep` (`{symbol, parameter, values}`, versions 10 to 12) becomes
/// the `sweep` section with one explicit-values axis ([`ProjectSweep::circuit_values`]).
fn migrate_circuit_sweep(map: &mut serde_json::Map<String, Value>) -> Result<(), IoError> {
    let Some(Value::Object(study)) = map.get_mut("study") else {
        return Ok(());
    };
    if study.get("type").and_then(Value::as_str) != Some("circuit") {
        return Ok(());
    }
    let Some(old) = study.remove("sweep") else {
        return Ok(());
    };
    let old: CircuitSweep = serde_json::from_value(old)?;
    old.validate()
        .map_err(|m| IoError::Invalid(format!("study.{m}")))?;
    let new = ProjectSweep::circuit_values(&old.symbol, &old.parameter, old.values);
    map.insert("sweep".into(), serde_json::to_value(new)?);
    Ok(())
}

/// Reads a project file of any supported version, migrates it to the current version and
/// returns the project with its embedded components (empty before version 7). Checks the
/// project structure ([`Project::validate`]); the caller checks the components.
pub(crate) fn read_document(s: &str) -> Result<(Project, Library), IoError> {
    check_file_size(s.len() as u64)?;
    let mut value: Value = serde_json::from_str(s)?;
    let map = value.as_object_mut().ok_or(IoError::MissingVersion)?;
    let version = map
        .remove("format_version")
        .and_then(|v| v.as_u64())
        .ok_or(IoError::MissingVersion)?;
    if !(u64::from(OLDEST_SUPPORTED_VERSION)..=u64::from(FORMAT_VERSION)).contains(&version) {
        return Err(IoError::UnsupportedVersion(version));
    }
    let components = match map.remove("components") {
        None => Library::default(),
        Some(section) if version >= 7 => {
            let library = read_components(section)?;
            let e_of_t = |s: &jouleon_library::Switch| {
                s.electrical.e_on_tc != 0.0 || s.electrical.e_off_tc != 0.0
            };
            if version < 22 && library.parts.iter().any(e_of_t) {
                return Err(IoError::Invalid(format!(
                    "format version {version} has no electrical.e_on_tc and e_off_tc in \"components\" \
                     (added in version 22); set format_version to 22 to keep them"
                )));
            }
            let freewheel = |s: &jouleon_library::Switch| !s.electrical.freewheel.is_empty();
            if version < 23
                && (library.parts.iter().any(freewheel)
                    || library.igbts.iter().any(|r| r.diode.recovery_free))
            {
                return Err(IoError::Invalid(format!(
                    "format version {version} has no electrical.freewheel and diode.recovery_free in \
                     \"components\" (added in version 23); set format_version to 23 to keep them"
                )));
            }
            library
        }
        // An older Jouleon would have ignored the key and lost the records on the next save;
        // refuse instead of dropping them silently.
        Some(_) => {
            return Err(IoError::Invalid(format!(
                "format version {version} has no \"components\" section (added in version 7); \
                 set format_version to 7 to keep the embedded components"
            )))
        }
    };
    // Version 8 sections: an older reader ignored these keys, so keeping them would change
    // the file's meaning and dropping them would lose data.
    if version < 8 {
        if let Some(key) = ["load_profile", "optimizer"]
            .into_iter()
            .find(|k| map.contains_key(*k))
        {
            return Err(IoError::Invalid(format!(
                "format version {version} has no \"{key}\" section (added in version 8); \
                 set format_version to 8 to keep it"
            )));
        }
    }
    // Version 13 section; checked after the older features below so that their messages win.
    let v13_sweep = version < 13 && map.contains_key("sweep");
    if version < 13 && !v13_sweep {
        migrate_circuit_sweep(map)?;
    }
    let project = match version {
        1 => serde_json::from_value::<v1::ProjectV1>(value)?
            .migrate()
            .migrate()
            .migrate()
            .migrate(),
        2 => serde_json::from_value::<v2::ProjectV2>(value)?
            .migrate()
            .migrate()
            .migrate(),
        3 => serde_json::from_value::<v3::ProjectV3>(value)?
            .migrate()
            .migrate(),
        4 => serde_json::from_value::<v4::ProjectV4>(value)?.migrate(),
        // Version 6 only adds optional keys (`operating_point.l`, an optional
        // `i_ripple` next to it, `core.fit_range`), so a version-5 file is a valid
        // version-6 file; a v5 buck point always has `i_ripple`.
        5 => {
            let p = serde_json::from_value::<Project>(value)?;
            if let Study::Buck {
                operating_point: op,
                ..
            } = &p.study
            {
                if op.i_ripple.is_none() || op.l.is_some() {
                    return Err(IoError::Invalid(
                        "format version 5: study.operating_point needs i_ripple and has no l \
                         (added in version 6)"
                            .into(),
                    ));
                }
            }
            p
        }
        // Migration v6 → v7: the project keys are unchanged; version 7 only adds the
        // optional `components` section (empty for a version-6 file, see above).
        6 | 7 => serde_json::from_value::<Project>(value)?,
        // Version 8 adds the optional `load_profile`, `optimizer` and `study.inductor.design`
        // (migration v7 → v8: nothing but the version).
        8 => serde_json::from_value::<Project>(value)?,
        // Version 9 adds the `circuit` study (migration v8 → v9: nothing but the version).
        // Version 10 adds the circuit study's symbol `part`, `junction_temperature` and
        // `sweep` (migration v9 → v10: nothing but the version).
        // Version 11 adds the v2.3.0 template studies and `study.schematic` on every
        // template study (migration v10 → v11: nothing but the version).
        // Version 12 adds the `transformer` section, the core-material keys of the inductor
        // (`steinmetz_t`, `design.mu_bias`), `thermal.c_th` of the inductor and the lifetime
        // keys of the load profile (migration v11 → v12: nothing but the version).
        // Version 13 adds the top-level `sweep` section; the own-circuit `study.sweep` of
        // versions 10 to 12 moved there (migration v12 → v13: `migrate_circuit_sweep`).
        // Version 14 adds `study.analysis.controller` of an own circuit (migration v13 → v14:
        // nothing but the version).
        // Version 15 adds `study.inductor` of the half bridge, boost, full bridge and push-pull
        // and `simulation.esr` (migration v14 → v15: nothing but the version).
        // Version 16 adds the schematic symbol `lisn`, the `parasitics` of a symbol and
        // `study.analysis.emc` of an own circuit (migration v15 → v16: nothing but the version).
        // Version 17 adds the schematic symbol `cm_choke`, the parasitics `c_winding` and `r_par`,
        // `study.analysis.passives` and further keys of `study.analysis.emc` (migration v16 → v17:
        // nothing but the version).
        // Version 18 adds `study.analysis.emc.radiated` (migration v17 → v18: nothing but the version).
        // Version 19 adds `circuit` to a source of `study.analysis.emc.radiated` (migration v18 → v19:
        // nothing but the version).
        // Version 20 adds `saturation` of an inductor and `bias` of a capacitor symbol, the thermal
        // symbols, `study.analysis.junction_over_time` and `load_profile.circuit_channels` (migration
        // v19 → v20: nothing but the version).
        // Version 21 adds `kind` of an output, `comparators` and `t_comparator` of the controller, the
        // symbol and part `thyristor` and `study.analysis.frequency_response` (migration v20 → v21:
        // nothing but the version).
        // Version 22 adds `study.operating_point.l_lk` of the push-pull, `c_oss` of the flyback and the
        // temperature coefficients `e_on_tc` and `e_off_tc` of an embedded MOSFET (migration v21 → v22:
        // nothing but the version).
        // Version 23 adds `freewheel` of an embedded MOSFET and `recovery_free` of an embedded diode (migration
        // v22 → v23: nothing but the version).
        // Version 24 adds `tc` and `t_ref` of a resistor and a resistor as the `device` of `device_heat`
        // (migration v23 → v24: nothing but the version).
        9..=24 => serde_json::from_value::<Project>(value)?,
        v => return Err(IoError::UnsupportedVersion(v)),
    };
    if version < 24 {
        if let Some(what) = v24_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 24); set \
                 format_version to 24 to keep it"
            )));
        }
    }
    if version < 22 {
        if let Some(what) = v22_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 22); set \
                 format_version to 22 to keep it"
            )));
        }
    }
    if version < 21 {
        if let Some(what) = v21_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 21); set \
                 format_version to 21 to keep it"
            )));
        }
    }
    if version < 20 {
        if let Some(what) = v20_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 20); set \
                 format_version to 20 to keep it"
            )));
        }
    }
    if version < 19 {
        if let Some(what) = v19_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 19); set \
                 format_version to 19 to keep it"
            )));
        }
    }
    if version < 18 {
        if let Some(what) = v18_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 18); set \
                 format_version to 18 to keep it"
            )));
        }
    }
    if version < 17 {
        if let Some(what) = v17_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 17); set \
                 format_version to 17 to keep it"
            )));
        }
    }
    if version < 16 {
        if let Some(what) = v16_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 16); set \
                 format_version to 16 to keep it"
            )));
        }
    }
    if version < 15 {
        if let Some(what) = v15_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 15); set \
                 format_version to 15 to keep it"
            )));
        }
    }
    if version < 14 {
        if let Study::Circuit {
            analysis:
                CircuitAnalysis {
                    controller: Some(_),
                    ..
                },
            ..
        } = &project.study
        {
            return Err(IoError::Invalid(format!(
                "format version {version} has no study.analysis.controller (added in version 14); \
                 set format_version to 14 to keep it"
            )));
        }
    }
    if version < 12 {
        if let Some(what) = v12_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 12); set \
                 format_version to 12 to keep it"
            )));
        }
    }
    if version < 11 {
        if let Some(what) = v11_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 11); set \
                 format_version to 11 to keep it"
            )));
        }
    }
    if version < 10 {
        if let Some(what) = v10_feature(&project) {
            return Err(IoError::Invalid(format!(
                "format version {version} has no {what} (added in version 10); set \
                 format_version to 10 to keep it"
            )));
        }
    }
    if version < 9 && matches!(project.study, Study::Circuit { .. }) {
        return Err(IoError::Invalid(format!(
            "format version {version} has no \"circuit\" study (added in version 9); set \
             format_version to 9 to open it"
        )));
    }
    if version < 8 {
        if let Study::Buck {
            inductor: Some(Inductor {
                design: Some(_), ..
            }),
            ..
        } = &project.study
        {
            return Err(IoError::Invalid(format!(
                "format version {version} has no study.inductor.design (added in version 8); \
                 set format_version to 8 to keep it"
            )));
        }
    }
    if v13_sweep {
        return Err(IoError::Invalid(format!(
            "format version {version} has no \"sweep\" section (added in version 13); set \
             format_version to 13 to keep it"
        )));
    }
    project.validate()?;
    Ok((project, components))
}

impl Project {
    /// Serialises the project as pretty JSON with `format_version` = [`FORMAT_VERSION`]; keys
    /// in the order `format_version`, `name`, `units`, `parts`, `thermal`, `study`,
    /// `simulation`.
    ///
    /// Fails with [`IoError::Invalid`] if [`Project::validate`] fails, so that every written
    /// file opens again and the round trip is lossless.
    ///
    /// The file has no `components` section; use [`ProjectDocument::to_json`] to write a
    /// project with embedded components.
    pub fn to_json(&self) -> Result<String, IoError> {
        write_json(self, &self.simulation, &Library::default())
    }

    /// Reads a project file of any supported version and migrates it to the current one
    /// (SCHEMA.md): versions 1 to 3 get [`Simulation::default`] (analytic, the only mode they
    /// knew), versions 1 to 4 have no inductor.
    ///
    /// A version-7 file that embeds components is [`IoError::Unsupported`] here (they would be
    /// lost on the next save); read it with [`ProjectDocument::from_json`].
    ///
    /// Unknown extra keys are ignored (forward compatibility within a version); wrong types,
    /// unknown enum tags and unknown unit systems are errors. Never panics on bad input.
    pub fn from_json(s: &str) -> Result<Self, IoError> {
        let (project, components) = read_document(s)?;
        if !components.is_empty() {
            let n = components.parts.len() + components.igbts.len();
            return Err(IoError::Unsupported(format!(
                "the file embeds {n} component definition(s) (format version 7 \"components\"); \
                 read it as a ProjectDocument so that they are kept"
            )));
        }
        Ok(project)
    }

    /// Looks up a part placement by its [`PartRef::id`].
    pub fn part(&self, id: &str) -> Option<&PartRef> {
        self.parts.iter().find(|p| p.id == id)
    }

    /// Structural checks (no physics): part ids and library ids not blank, part ids unique,
    /// every id used by the study and the thermal setup refers to a part, each part appears
    /// at most once in the thermal setup, every number is finite ([`Inductor::validate`],
    /// [`Simulation::validate`] included).
    pub fn validate(&self) -> Result<(), IoError> {
        self.simulation.validate()?;
        if let Some(l) = &self.load_profile {
            l.validate()?;
        }
        if let Some(o) = &self.optimizer {
            o.validate()?;
        }
        if let Some(t) = &self.transformer {
            t.validate()?;
        }
        if let Some(w) = &self.sweep {
            w.validate()?;
        }
        if let Some(l) = self.study.inductor() {
            l.validate()?;
        }
        let invalid = |m: String| Err(IoError::Invalid(m));
        for (k, p) in self.parts.iter().enumerate() {
            if p.id.trim().is_empty() {
                return invalid(format!("parts[{k}].id is blank"));
            }
            if p.library_id.trim().is_empty() {
                return invalid(format!("parts[{k}] ({}): library_id is blank", p.id));
            }
            if self.parts[..k].iter().any(|q| q.id == p.id) {
                return invalid(format!("parts[{k}]: duplicate part id \"{}\"", p.id));
            }
        }
        let resolve = |field: &str, id: &str| match self.part(id) {
            Some(_) => Ok(()),
            None => invalid(format!("{field} refers to unknown part \"{id}\"")),
        };
        let finite = |field: &str, x: f64| match x.is_finite() {
            true => Ok(()),
            false => invalid(format!("{field} = {x} is not a finite number")),
        };

        let (t_ambient, thermal_parts) = match &self.thermal {
            ThermalSetup::PerDevice { t_ambient, devices } => {
                for (k, d) in devices.iter().enumerate() {
                    finite(
                        &format!("thermal.devices[{k}].r_case_ambient"),
                        d.r_case_ambient,
                    )?;
                    check_junction_case(k, &d.junction_case)?;
                }
                (
                    *t_ambient,
                    devices.iter().map(|d| &d.part).collect::<Vec<_>>(),
                )
            }
            ThermalSetup::SharedHeatsink {
                t_ambient,
                r_sink_ambient,
                devices,
            } => {
                finite("thermal.r_sink_ambient", *r_sink_ambient)?;
                for (k, d) in devices.iter().enumerate() {
                    finite(&format!("thermal.devices[{k}].r_case_sink"), d.r_case_sink)?;
                    check_junction_case(k, &d.junction_case)?;
                }
                (*t_ambient, devices.iter().map(|d| &d.part).collect())
            }
        };
        finite("thermal.t_ambient", t_ambient)?;
        for (k, part) in thermal_parts.iter().enumerate() {
            resolve(&format!("thermal.devices[{k}].part"), part)?;
            if thermal_parts[..k].contains(part) {
                return invalid(format!(
                    "thermal.devices[{k}]: part \"{part}\" is listed twice"
                ));
            }
        }

        // (field name, value) of every operating-point number and (field path, part id) of
        // every part reference of the study.
        type StudyFields = (Vec<(&'static str, f64)>, Vec<(String, String)>);
        let (numbers, ids): StudyFields = match &self.study {
            Study::Buck {
                operating_point: op,
                high_side,
                low_side,
                ..
            } => (
                [
                    ("v_in", Some(op.v_in)),
                    ("v_out", Some(op.v_out)),
                    ("i_out", Some(op.i_out)),
                    ("i_ripple", op.i_ripple),
                    ("l", op.l),
                    ("f_sw", Some(op.f_sw)),
                ]
                .into_iter()
                .filter_map(|(k, x)| x.map(|x| (k, x)))
                .collect(),
                vec![
                    ("study.high_side".into(), high_side.clone()),
                    ("study.low_side".into(), low_side.clone()),
                ],
            ),
            Study::HalfBridge {
                operating_point: op,
                high_side,
                low_side,
                ..
            } => (
                vec![
                    ("v_dc", op.v_dc),
                    ("v_out", op.v_out),
                    ("i_l_avg", op.i_l_avg),
                    ("i_ripple", op.i_ripple),
                    ("f_sw", op.f_sw),
                ],
                vec![
                    ("study.high_side".into(), high_side.clone()),
                    ("study.low_side".into(), low_side.clone()),
                ],
            ),
            Study::B6 {
                operating_point: op,
                igbts,
                diodes,
                ..
            } => {
                let ids: Vec<(String, String)> = igbts
                    .iter()
                    .enumerate()
                    .map(|(k, id)| (format!("study.igbts[{k}]"), id.clone()))
                    .chain(
                        diodes
                            .iter()
                            .enumerate()
                            .map(|(k, id)| (format!("study.diodes[{k}]"), id.clone())),
                    )
                    .collect();
                // Each of the 12 positions is its own device on the heat sink.
                for (k, (field, id)) in ids.iter().enumerate() {
                    if ids[..k].iter().any(|(_, other)| other == id) {
                        return invalid(format!("{field}: part \"{id}\" is used twice"));
                    }
                }
                (
                    vec![
                        ("v_dc", op.v_dc),
                        ("i_peak", op.i_peak),
                        ("m", op.m),
                        ("cos_phi", op.cos_phi),
                        ("f_sw", op.f_sw),
                    ],
                    ids,
                )
            }
            Study::Circuit {
                schematic,
                analysis,
                junction_temperature,
            } => {
                analysis
                    .validate()
                    .map_err(|m| IoError::Invalid(format!("study.analysis: {m}")))?;
                if let Some(t) = junction_temperature {
                    finite("study.junction_temperature", *t)?;
                }
                (Vec::new(), schematic_parts(schematic)?)
            }
            // The v2.3.0 templates: generic over the registry (numbers are checked there).
            _ => {
                let ids = registry::template_fields(&self.study)?;
                // Each position is its own device in the thermal setup.
                for (k, (field, id)) in ids.iter().enumerate() {
                    if ids[..k].iter().any(|(_, other)| other == id) {
                        return invalid(format!("{field}: part \"{id}\" is used twice"));
                    }
                }
                (Vec::new(), ids)
            }
        };
        // The stored schematic of a template study (v11) may name parts like an own circuit.
        let ids = match self.study.template_schematic() {
            Some(s) => ids.into_iter().chain(schematic_parts(s)?).collect(),
            None => ids,
        };
        for (name, x) in numbers {
            finite(&format!("study.operating_point.{name}"), x)?;
        }
        for (field, id) in ids {
            resolve(&field, &id)?;
        }
        Ok(())
    }
}

/// (field path, part id) of every schematic symbol with a library part (`study.schematic`,
/// format v10 for an own circuit, v11 for a template study); a part may be used once.
fn schematic_parts(schematic: &Schematic) -> Result<Vec<(String, String)>, IoError> {
    let mut ids = Vec::new();
    for (k, sym) in schematic.symbols.iter().enumerate() {
        let Some(id) = &sym.part else { continue };
        let field = format!("study.schematic.symbols[{k}].part");
        if schematic.symbols[..k]
            .iter()
            .any(|o| o.part.as_deref() == Some(id))
        {
            return Err(IoError::Invalid(format!(
                "{field}: part \"{id}\" is used twice"
            )));
        }
        ids.push((field, id.clone()));
    }
    Ok(ids)
}

/// Checks that every number of a stored junction-to-case model is finite.
fn check_junction_case(device: usize, jc: &Option<JunctionCase>) -> Result<(), IoError> {
    let pairs: Vec<(f64, f64)> = match jc {
        None => return Ok(()),
        Some(JunctionCase::Foster(f)) => f.elements.iter().map(|e| (e.r, e.tau)).collect(),
        Some(JunctionCase::Cauer(c)) => c.elements.iter().map(|e| (e.r, e.c)).collect(),
    };
    match pairs
        .iter()
        .position(|(a, b)| !(a.is_finite() && b.is_finite()))
    {
        None => Ok(()),
        Some(k) => Err(IoError::Invalid(format!(
            "thermal.devices[{device}].junction_case.elements[{k}] has a non-finite value"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jouleon_core::thermal::{CauerElement, FosterElement};

    fn op() -> BuckOperatingPoint {
        BuckOperatingPoint {
            v_in: 48.0,
            v_out: 12.0,
            i_out: 20.0,
            i_ripple: 4.0,
            f_sw: 200e3,
        }
    }

    fn part(id: &str, lib: &str, kind: PartKind) -> PartRef {
        PartRef {
            id: id.into(),
            library_id: lib.into(),
            kind,
        }
    }

    /// A project that uses every v2 element: shared heat sink, Foster and Cauer overrides,
    /// a library-model device, an IGBT and a diode placement.
    fn full_project() -> Project {
        Project {
            name: "Buck 48→12 V, shared sink".into(),
            units: UnitSystem::Si,
            parts: vec![
                part("hs", "example-si-100v", PartKind::Mosfet),
                part("ls", "example-gan-650v", PartKind::Mosfet),
                part("aux", "example-igbt", PartKind::Igbt),
                part("d", "example-diode", PartKind::Diode),
            ],
            thermal: ThermalSetup::SharedHeatsink {
                t_ambient: 40.0,
                r_sink_ambient: 0.35,
                devices: vec![
                    HeatsinkMount {
                        part: "hs".into(),
                        r_case_sink: 0.2,
                        junction_case: Some(JunctionCase::Foster(Foster {
                            elements: vec![
                                FosterElement { r: 0.1, tau: 1e-3 },
                                FosterElement {
                                    r: 0.3,
                                    tau: 0.1 + 0.2, // not exactly representable: tests ryu
                                },
                            ],
                        })),
                    },
                    HeatsinkMount {
                        part: "ls".into(),
                        r_case_sink: 0.25,
                        junction_case: Some(JunctionCase::Cauer(Cauer {
                            elements: vec![
                                CauerElement { r: 0.05, c: 0.01 },
                                CauerElement { r: 0.4, c: 1.5 },
                            ],
                        })),
                    },
                    HeatsinkMount {
                        part: "aux".into(),
                        r_case_sink: 1.0 / 3.0,
                        junction_case: None,
                    },
                ],
            },
            study: Study::Buck {
                operating_point: op().into(),
                high_side: "hs".into(),
                low_side: "ls".into(),
                inductor: None,
                schematic: None,
            },
            simulation: Simulation::default(),
            load_profile: None,
            optimizer: None,
            transformer: None,
            sweep: None,
        }
    }

    #[test]
    fn round_trip_is_lossless() {
        let p = full_project();
        let s = p.to_json().unwrap();
        assert!(s.trim_start().starts_with("{\n  \"format_version\": 24,"));
        let q = Project::from_json(&s).unwrap();
        assert_eq!(q, p);
        // Writing again gives the identical text.
        assert_eq!(q.to_json().unwrap(), s);
    }

    #[test]
    fn round_trip_per_device() {
        let p = Project {
            thermal: ThermalSetup::PerDevice {
                t_ambient: -20.5,
                devices: vec![DeviceToAmbient {
                    part: "hs".into(),
                    r_case_ambient: 1.5,
                    junction_case: None,
                }],
            },
            ..full_project()
        };
        assert_eq!(Project::from_json(&p.to_json().unwrap()).unwrap(), p);
    }

    fn v4_text() -> String {
        full_project().to_json().unwrap()
    }

    fn edit(f: impl FnOnce(&mut Value)) -> String {
        let mut v: Value = serde_json::from_str(&v4_text()).unwrap();
        f(&mut v);
        v.to_string()
    }

    #[test]
    fn newer_version_is_rejected_with_clear_message() {
        let s = edit(|v| v["format_version"] = 25.into());
        let e = Project::from_json(&s).unwrap_err();
        assert!(matches!(e, IoError::UnsupportedVersion(25)));
        assert!(e.is_newer_version());
        assert!(e.to_string().contains("newer"), "{e}");
        assert!(e.to_string().contains("update Jouleon"), "{e}");
    }

    #[test]
    fn version_zero_and_missing_version_are_rejected() {
        let s = edit(|v| v["format_version"] = 0.into());
        assert!(matches!(
            Project::from_json(&s),
            Err(IoError::UnsupportedVersion(0))
        ));
        for bad in [
            edit(|v| {
                v.as_object_mut().unwrap().remove("format_version");
            }),
            edit(|v| v["format_version"] = "2".into()),
            edit(|v| v["format_version"] = (-1).into()),
            edit(|v| v["format_version"] = 2.5.into()),
            "[]".into(),
            "42".into(),
        ] {
            assert!(
                matches!(Project::from_json(&bad), Err(IoError::MissingVersion)),
                "{bad}"
            );
        }
    }

    #[test]
    fn unknown_extra_keys_are_ignored() {
        let s = edit(|v| {
            v["future_key"] = "x".into();
            v["study"]["note"] = 1.into();
            v["parts"][0]["vendor"] = "y".into();
        });
        assert_eq!(Project::from_json(&s).unwrap(), full_project());
    }

    #[test]
    fn missing_units_defaults_to_si_and_unknown_units_fail() {
        let s = edit(|v| {
            v.as_object_mut().unwrap().remove("units");
        });
        assert_eq!(Project::from_json(&s).unwrap().units, UnitSystem::Si);
        let s = edit(|v| v["units"] = "imperial".into());
        assert!(matches!(Project::from_json(&s), Err(IoError::Json(_))));
    }

    #[test]
    fn wrong_types_and_unknown_tags_fail() {
        for bad in [
            edit(|v| v["study"]["operating_point"]["v_in"] = "48 V".into()),
            edit(|v| v["study"]["type"] = "flux_capacitor".into()),
            edit(|v| v["thermal"]["type"] = "liquid".into()),
            edit(|v| v["parts"][0]["kind"] = "triac".into()),
            edit(|v| v["thermal"]["devices"][0]["junction_case"]["type"] = "rc".into()),
            edit(|v| {
                v.as_object_mut().unwrap().remove("parts");
            }),
        ] {
            assert!(
                matches!(Project::from_json(&bad), Err(IoError::Json(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn dangling_and_duplicate_ids_fail() {
        for bad in [
            edit(|v| v["study"]["low_side"] = "nope".into()),
            edit(|v| v["thermal"]["devices"][1]["part"] = "nope".into()),
            edit(|v| v["thermal"]["devices"][1]["part"] = "hs".into()),
            edit(|v| v["parts"][1]["id"] = "hs".into()),
            edit(|v| v["parts"][2]["id"] = " ".into()),
            edit(|v| v["parts"][2]["library_id"] = "".into()),
        ] {
            assert!(
                matches!(Project::from_json(&bad), Err(IoError::Invalid(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn non_finite_numbers_cannot_be_written() {
        let mut p = full_project();
        if let ThermalSetup::SharedHeatsink { r_sink_ambient, .. } = &mut p.thermal {
            *r_sink_ambient = f64::NAN;
        }
        assert!(matches!(p.to_json(), Err(IoError::Invalid(_))));

        let mut p = full_project();
        let Study::Buck {
            operating_point, ..
        } = &mut p.study
        else {
            unreachable!()
        };
        operating_point.f_sw = f64::INFINITY;
        assert!(matches!(p.to_json(), Err(IoError::Invalid(_))));

        let mut p = full_project();
        if let ThermalSetup::SharedHeatsink { devices, .. } = &mut p.thermal {
            devices[1].junction_case = Some(JunctionCase::Cauer(Cauer {
                elements: vec![CauerElement {
                    r: f64::NEG_INFINITY,
                    c: 1.0,
                }],
            }));
        }
        assert!(matches!(p.to_json(), Err(IoError::Invalid(_))));
    }

    fn full_simulation() -> Simulation {
        Simulation {
            mode: SimulationMode::Switching,
            t_stop: Some(2e-3),
            rel_tol: Some(1e-5),
            max_periods: Some(400),
            ss_tol: Some(1e-7),
            h_max: Some(5e-8),
            c_out: Some(100e-6),
            esr: Some(2e-3),
            f_out: Some(50.0),
        }
    }

    #[test]
    fn project_file_round_trip_is_lossless() {
        for simulation in [
            Simulation::default(),
            full_simulation(),
            Simulation {
                mode: SimulationMode::Shooting,
                c_out: Some(1.0 / 3.0),
                ..Simulation::default()
            },
        ] {
            let f = ProjectFile {
                project: full_project(),
                simulation,
            };
            let s = f.to_json().unwrap();
            let g = ProjectFile::from_json(&s).unwrap();
            assert_eq!(g, f);
            assert_eq!(g.to_json().unwrap(), s);
        }
    }

    #[test]
    fn simulation_section_is_written_last_and_options_only_when_set() {
        let s = full_project().to_json().unwrap();
        assert!(
            s.ends_with("\n  \"simulation\": {\n    \"mode\": \"analytic\"\n  }\n}"),
            "{s}"
        );
        let f = ProjectFile {
            project: full_project(),
            simulation: full_simulation(),
        };
        let v: Value = serde_json::from_str(&f.to_json().unwrap()).unwrap();
        assert_eq!(
            v["simulation"],
            serde_json::json!({ "mode": "switching", "t_stop": 2e-3, "rel_tol": 1e-5,
                "max_periods": 400, "ss_tol": 1e-7, "h_max": 5e-8, "c_out": 100e-6,
                "esr": 2e-3, "f_out": 50.0 })
        );
    }

    #[test]
    fn missing_simulation_section_defaults_to_analytic() {
        let s = edit(|v| {
            v.as_object_mut().unwrap().remove("simulation");
        });
        let f = ProjectFile::from_json(&s).unwrap();
        assert_eq!(f.simulation, Simulation::default());
        assert_eq!(f.simulation.mode, SimulationMode::Analytic);
        assert_eq!(f.project, full_project());
    }

    #[test]
    fn project_holds_the_simulation_section_since_v5() {
        let f = ProjectFile {
            project: full_project(),
            simulation: full_simulation(),
        };
        let s = f.to_json().unwrap();
        // Since v5 the project keeps the section; the split view moves it out again.
        let p = Project::from_json(&s).unwrap();
        assert_eq!(
            p,
            Project {
                simulation: full_simulation(),
                ..full_project()
            }
        );
        assert_eq!(p.to_json().unwrap(), s);
        assert_eq!(ProjectFile::from(p.clone()), f);
        assert_eq!(Project::from(f), p);
        // The split view ignores `project.simulation` when writing.
        let g = ProjectFile {
            project: p,
            simulation: Simulation::default(),
        };
        assert_eq!(g.to_json().unwrap(), full_project().to_json().unwrap());
    }

    #[test]
    fn bad_simulation_sections_fail() {
        for bad in [
            edit(|v| v["simulation"]["mode"] = "spice".into()),
            edit(|v| v["simulation"] = serde_json::json!({})),
            edit(|v| v["simulation"] = "shooting".into()),
            edit(|v| v["simulation"]["t_stop"] = "1 ms".into()),
            edit(|v| v["simulation"]["max_periods"] = (-1).into()),
            edit(|v| v["simulation"]["max_periods"] = 1.5.into()),
        ] {
            assert!(
                matches!(ProjectFile::from_json(&bad), Err(IoError::Json(_))),
                "{bad}"
            );
        }
        // Unknown keys inside the section are ignored, like everywhere else.
        let s = edit(|v| v["simulation"]["solver"] = "x".into());
        assert_eq!(
            ProjectFile::from_json(&s).unwrap().simulation,
            Simulation::default()
        );
        // Non-finite options cannot be written.
        let f = ProjectFile {
            project: full_project(),
            simulation: Simulation {
                h_max: Some(f64::NAN),
                ..full_simulation()
            },
        };
        assert!(matches!(f.to_json(), Err(IoError::Invalid(_))));
    }

    #[test]
    fn malformed_input_does_not_panic() {
        let text = v4_text();
        // Every prefix of a valid file (truncation) must give an error, never a panic.
        for (k, _) in text.char_indices() {
            assert!(Project::from_json(&text[..k]).is_err());
        }
        for bad in [
            "",
            " ",
            "null",
            "{",
            "{}",
            "\u{feff}",
            "{\"format_version\": 1}",
        ] {
            assert!(Project::from_json(bad).is_err(), "{bad:?}");
        }
        // Huge version number.
        let s = edit(|v| v["format_version"] = u64::MAX.into());
        assert!(matches!(
            Project::from_json(&s),
            Err(IoError::UnsupportedVersion(u64::MAX))
        ));
    }
}

#[cfg(test)]
mod size_limit_tests {
    use super::*;

    #[test]
    fn oversized_files_are_refused_before_parsing() {
        // Whitespace is valid JSON padding, so only the size check can refuse it.
        let mut text =
            include_str!("../tests/shared/examples/projects/buck-inductor.jouleon").to_string();
        text.push_str(&" ".repeat(MAX_FILE_BYTES as usize + 1 - text.len()));
        assert_eq!(text.len() as u64, MAX_FILE_BYTES + 1);
        let e = Project::from_json(&text).unwrap_err();
        assert!(
            matches!(e, IoError::TooLarge { bytes, limit } if bytes == MAX_FILE_BYTES + 1 && limit == MAX_FILE_BYTES),
            "{e:?}"
        );
        assert!(e.to_string().starts_with("file too large:"), "{e}");
        assert!(ProjectDocument::from_json(&text).is_err());
        assert!(schematic::Schematic::from_json(&text)
            .unwrap_err()
            .to_string()
            .contains("file too large"));
        // One byte less is parsed normally.
        text.pop();
        Project::from_json(&text).unwrap();
        assert!(check_file_size(MAX_FILE_BYTES).is_ok());
    }
}
