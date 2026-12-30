//! Evaluation of a project's study: resolve parts in the project's embedded components and
//! `jouleon-library`, map the thermal setup to `jouleon-core` types and call the core's
//! coupled loss functions.
//!
//! In the switching and shooting modes ([`SimulationMode`]) the study is mapped to the core's
//! converter template (`from_operating_point`) and solved by
//! `jouleon_core::circuit::templates::simulate_periodic`.
//!
//! The study's [`crate::Inductor`] is mapped to `jouleon_core::losses::InductorParams`
//! ([`inductor_params`]) and evaluated by `BuckOperatingPoint::inductor_losses_coupled` (an
//! analytic buck) or in the module `passives` (every other case, and the output capacitor).
//!
//! This module only maps data. Every loss, temperature and thermal-network formula lives in
//! `jouleon-core` (an F_R(f) template in `jouleon-fem2d`); the totals are sums of the core's
//! own `total()` values, and a buck total is the core's `LossTotal`.

use jouleon_core::circuit::templates::{
    simulate_periodic_observed, B6Template, BuckTemplate, FlybackTemplate, FullBridgeTemplate,
    JunctionTemperature, PeriodicResult, PeriodicTemplate, PushPullTemplate, TemplateDevice,
    TemplateThermal,
};
use jouleon_core::circuit::{Control, PeriodicMode, PeriodicOptions, Progress};
use jouleon_core::coupling::FixedPointOptions;
use jouleon_core::losses::{
    b_sat_at, saturation_warning, AcFactorTable, AcResistanceFactor, BsatPoint, DiodeParams,
    FitQuantity, IgbtParams, InductorLosses, InductorParams, InductorWaveformThermalResult,
    LossWarning, Losses, MosfetParams, SteinmetzFitRange, TurnOnBasis, WindingResistance,
    COPPER_TC,
};
use jouleon_core::thermal::{Foster, HeatsinkDevice, SharedHeatsink, ThermalPath};
use jouleon_core::topology::{
    synchronous_rectifier, BuckOperatingPoint, FULL_BRIDGE_DEVICES, FULL_BRIDGE_POSITIONS,
};
use jouleon_library::datasheet::LibraryRecord;
use jouleon_library::{IgbtRecord, Library, Switch};
use serde::{Deserialize, Serialize};

use crate::document::resolve_component;
use crate::passives::{add_passives, check_inductor, CapacitorResult};
use crate::{
    AcFactor, CoreMaterial, Fem2dWindingModel, Inductor, IoError, JunctionCase, PartKind, PartRef,
    Project, ProjectDocument, ProjectFile, Simulation, SimulationMode, Study, ThermalReference,
    ThermalSetup, Winding,
};

pub(crate) mod boost;

/// Result of [`evaluate`] for one placed device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceResult {
    /// [`PartRef::id`] of the placement.
    pub part: String,
    /// Conduction loss in W.
    pub conduction: f64,
    /// Switching (turn-on + turn-off) loss in W; 0 for a diode.
    pub switching: f64,
    /// Reverse-recovery loss in W of a diode; 0 for a MOSFET, where [`Self::turn_on`] says whether the recovery
    /// of a hard-switched leg is in [`Self::switching`].
    pub reverse_recovery: f64,
    /// Whether the turn-on energy in [`Self::switching`] contains a recovery and fits the freewheeling device
    /// (`jouleon_core::losses::turn_on`); `None` for a diode, an IGBT and a switch without a hard turn-on. An energy
    /// that does not fit gives a `TurnOnEnergyMismatch` in [`ProjectResult::warnings`]. Not written when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_on: Option<TurnOnBasis>,
    /// The device has no reverse recovery when it turns off (SiC Schottky diode, GaN HEMT), by the record of
    /// its part. Not written when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recovery_free: bool,
    /// Junction temperature in °C at the electro-thermal steady state.
    pub t_j: f64,
    /// Maximum junction temperature T_j,max in °C of the placed part (library record,
    /// since v2.7.0); `None` when the record states none. When `t_j` exceeds it,
    /// [`ProjectResult::warnings`] holds a `JunctionTemperatureAboveMaximum` warning. The
    /// check uses the steady-state (period-mean) `t_j`; the thermal ripple peak within a
    /// switching or output period is not included (relevant at low output frequency, e.g.
    /// IGBT modules near standstill). Not written when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_j_max: Option<f64>,
}

impl DeviceResult {
    /// Total loss of the device in W: conduction, switching and reverse recovery.
    pub fn total(&self) -> f64 {
        self.conduction + self.switching + self.reverse_recovery
    }

    /// `true` when the junction temperature exceeds the part's T_j,max (show the row as an
    /// error). The comparison itself is the core's `junction_temperature_warning`; this only
    /// reads its outcome for display.
    pub fn above_t_j_max(&self) -> bool {
        self.t_j_max.is_some_and(|m| {
            matches!(
                jouleon_core::losses::junction_temperature_warning(self.t_j, m),
                Ok(Some(_))
            )
        })
    }
}

/// Result of [`evaluate`] for a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectResult {
    /// One entry per device of the study, in study order: buck / half bridge high side, low
    /// side; B6 the six IGBTs, then the six diodes (order of [`Study::B6`]).
    pub devices: Vec<DeviceResult>,
    /// Total loss in W: the core's `total()` of the semiconductors plus the inductor's
    /// `p_core + p_winding` ([`ProjectResult::inductor`]) and the output capacitor's ESR loss
    /// ([`ProjectResult::capacitor`]) where the project describes them.
    pub total_loss: f64,
    /// Efficiency with all losses of `total_loss`, dimensionless (0 ≤ η ≤ 1), from the
    /// core's `p_out()` of the topology and `total_loss` via `jouleon_core::topology::efficiency`
    /// (forward flow P_out/(P_out + P_loss), reverse flow (|P_out| − P_loss)/|P_out|). `None`
    /// where the core leaves η undefined (no power flow, or losses above the input power in
    /// reverse flow).
    pub efficiency: Option<f64>,
    /// Heat-sink temperature in °C for a shared heat sink, `None` for per-device paths.
    pub t_sink: Option<f64>,
    /// The mode that produced this result.
    pub mode: SimulationMode,
    /// Solver statistics of the switching / shooting modes, `None` for `analytic`.
    pub periodic: Option<PeriodicStats>,
    /// Losses and temperature of the filter inductor (buck since format version 5, half
    /// bridge, boost, full bridge and push-pull since version 15); `None` without an inductor.
    /// Not written when `None`, so results without an inductor serialise as
    /// before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inductor: Option<InductorResult>,
    /// RMS current, ESR loss and voltage ripple of the output capacitor (since v5.0.0); `None`
    /// for a topology without one (B6, DAB, resonant converters). Not written when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacitor: Option<CapacitorResult>,
    /// Validity warnings of the models (since format version 6): the analytic buck model
    /// beyond the CCM boundary (`BuckDiscontinuousConduction`) and the inductor core outside
    /// its Steinmetz fit range (`OutsideSteinmetzFitRange`). The values are computed anyway.
    /// Text for display: [`loss_warning_message`]. Not written when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<LossWarning>,
    /// Loss of the RCD clamp of a flyback (since v2.3.0) or of the drain clamps of a push-pull in W,
    /// included in `total_loss` and the efficiency; `None` for every other study. Not written when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clamp_loss: Option<f64>,
}

/// Inductor part of a [`ProjectResult`], taken unchanged from the core's
/// `BuckInductorThermalResult` (analytic buck) or `InductorWaveformThermalResult` (from the
/// operating point's current for the other topologies, from the simulated current in the
/// switching and shooting modes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InductorResult {
    /// Core loss in W.
    pub p_core: f64,
    /// Winding (copper) loss in W at `t_winding`.
    pub p_winding: f64,
    /// Part of `p_winding` in W evaluated with a clamped F_R table value (a lower bound above
    /// the table); 0 when nothing was clamped.
    pub p_winding_extrapolated: f64,
    /// `true` when the F_R table was extrapolated for a harmonic with current (show as a
    /// warning).
    pub winding_extrapolated: bool,
    /// Inductor (winding) temperature in °C.
    pub t_winding: f64,
    /// Reference temperature of the thermal path in °C (ambient or heat sink).
    pub t_ref: f64,
    /// Fixed-point iterations of the inductor's thermal coupling.
    pub iterations: usize,
    /// Steinmetz fit-range warnings of the core loss (since format version 6; also in
    /// [`ProjectResult::warnings`]). Not written when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<LossWarning>,
}

impl InductorResult {
    /// Total inductor loss `p_core + p_winding` in W (the core's `InductorLosses::total`).
    pub fn total(&self) -> f64 {
        self.losses().total()
    }

    /// The core losses of this result.
    fn losses(&self) -> InductorLosses {
        InductorLosses {
            p_core: self.p_core,
            p_winding: self.p_winding,
            p_winding_extrapolated: self.p_winding_extrapolated,
            winding_extrapolated: self.winding_extrapolated,
        }
    }
}

/// One-line English text of a core loss-model warning for display (tools, app, reports); the
/// numbers are the core's, printed with their SI units.
pub fn loss_warning_message(w: &LossWarning) -> String {
    match w {
        LossWarning::OutsideSteinmetzFitRange {
            quantity,
            value,
            min,
            max,
        } => {
            let (name, unit) = match quantity {
                FitQuantity::Frequency => ("frequency", "Hz"),
                FitQuantity::FluxDensityPeak => ("peak flux density", "T"),
                FitQuantity::Temperature => ("core temperature", "°C"),
            };
            let bound = |b: &Option<f64>| b.map_or_else(|| "-".to_string(), |x| format!("{x}"));
            format!(
                "core loss outside the Steinmetz fit range: {name} {value} {unit} is outside \
                 [{}, {}] {unit}; the Steinmetz value is extrapolated",
                bound(min),
                bound(max)
            )
        }
        LossWarning::BuckDiscontinuousConduction { i_out, half_ripple } => format!(
            "buck beyond the CCM boundary: half ripple {half_ripple} A > i_out {i_out} A; the \
             analytic model assumes forced CCM (synchronous buck), use a switching or shooting \
             simulation for DCM"
        ),
        LossWarning::DcBiasNotModelled { b_dc, delta_b } => format!(
            "core loss ignores DC bias: DC flux density |B_dc| = {} T exceeds half the AC swing \
             ({} T peak-to-peak); the Steinmetz core loss is likely underestimated",
            sig4(b_dc.abs()),
            sig4(*delta_b)
        ),
        LossWarning::FluxDensityAboveSaturation { b_max, b_sat } => format!(
            "core saturates: peak flux density {} T exceeds the saturation flux density \
             {} T; the inductance and losses are not valid",
            sig4(*b_max),
            sig4(*b_sat)
        ),
        LossWarning::JunctionTemperatureAboveMaximum { t_j, t_j_max } => format!(
            "junction temperature {} °C exceeds the maximum junction temperature T_j,max = {} °C \
             of the part; the device is outside its ratings and the loss models are extrapolated",
            sig4(*t_j),
            sig4(*t_j_max)
        ),
        LossWarning::TurnOnEnergyMismatch { basis } => turn_on_message(*basis).into(),
    }
}

/// Text of a turn-on energy that does not fit or may not fit the freewheeling device.
fn turn_on_message(basis: TurnOnBasis) -> &'static str {
    match basis {
        TurnOnBasis::TooHigh => {
            "the turn-on loss of a MOSFET is too high: its E_on contains the reverse recovery of a body diode, but \
             the freewheeling device of this circuit has none; use a part that also has the E_on measured with \
             a diode without recovery"
        }
        TurnOnBasis::TooLow => {
            "the turn-on loss of a MOSFET is too low: its E_on was measured with a freewheeling device without \
             reverse recovery, but the one of this circuit has a recovery; use a part that also has the E_on \
             measured with a body diode"
        }
        TurnOnBasis::MaybeTooHigh => {
            "the turn-on loss of a MOSFET may be too high: its E_on may contain a reverse recovery that the \
             freewheeling device of this circuit does not have; the data of the parts do not say"
        }
        TurnOnBasis::MaybeTooLow => {
            "the turn-on loss of a MOSFET may be too low: its E_on contains no reverse recovery, and the data of \
             the freewheeling device do not say whether it has one"
        }
        TurnOnBasis::NoRecovery | TurnOnBasis::IncludesRecovery => {
            "the turn-on energy fits the freewheeling device"
        }
        TurnOnBasis::NotStated => "the freewheeling device of the E_on measurement is not stated",
    }
}

/// Structured form of a core loss-model warning for machine consumers (tool results:
/// `warning_details`), the counterpart of [`loss_warning_message`]. The numbers are the core's
/// raw values (no rounding, no arithmetic); the keys carry their SI unit:
///
/// - `OutsideSteinmetzFitRange` → `{"code": "outside_steinmetz_fit_range", "quantity":
///   "frequency" | "flux_density_peak" | "temperature", "unit": "Hz" | "T" | "°C", "value",
///   "min", "max"}` (`value`, `min`, `max` in `unit`; `min` / `max` `null` when the bound is
///   not stated);
/// - `BuckDiscontinuousConduction` → `{"code": "buck_discontinuous_conduction", "i_out_a",
///   "half_ripple_a"}` (A);
/// - `DcBiasNotModelled` → `{"code": "dc_bias_not_modelled", "b_dc_t", "delta_b_t"}` (T; signed
///   DC flux density and peak-to-peak AC swing);
/// - `FluxDensityAboveSaturation` → `{"code": "flux_density_above_saturation", "b_max_t",
///   "b_sat_t"}` (T);
/// - `JunctionTemperatureAboveMaximum` → `{"code": "junction_temperature_above_maximum",
///   "t_j_c", "t_j_max_c"}` (°C);
/// - `TurnOnEnergyMismatch` → `{"code": "turn_on_energy_mismatch", "basis"}` with `basis` =
///   "too_high" | "too_low" | "maybe_too_high" | "maybe_too_low".
///
/// The codes and keys are a contract (additive changes only).
pub fn loss_warning_json(w: &LossWarning) -> serde_json::Value {
    use serde_json::json;
    match *w {
        LossWarning::OutsideSteinmetzFitRange {
            quantity,
            value,
            min,
            max,
        } => {
            let (quantity, unit) = match quantity {
                FitQuantity::Frequency => ("frequency", "Hz"),
                FitQuantity::FluxDensityPeak => ("flux_density_peak", "T"),
                FitQuantity::Temperature => ("temperature", "°C"),
            };
            json!({
                "code": "outside_steinmetz_fit_range",
                "quantity": quantity,
                "unit": unit,
                "value": value,
                "min": min,
                "max": max,
            })
        }
        LossWarning::BuckDiscontinuousConduction { i_out, half_ripple } => json!({
            "code": "buck_discontinuous_conduction",
            "i_out_a": i_out,
            "half_ripple_a": half_ripple,
        }),
        LossWarning::DcBiasNotModelled { b_dc, delta_b } => json!({
            "code": "dc_bias_not_modelled",
            "b_dc_t": b_dc,
            "delta_b_t": delta_b,
        }),
        LossWarning::FluxDensityAboveSaturation { b_max, b_sat } => json!({
            "code": "flux_density_above_saturation",
            "b_max_t": b_max,
            "b_sat_t": b_sat,
        }),
        LossWarning::JunctionTemperatureAboveMaximum { t_j, t_j_max } => json!({
            "code": "junction_temperature_above_maximum",
            "t_j_c": t_j,
            "t_j_max_c": t_j_max,
        }),
        LossWarning::TurnOnEnergyMismatch { basis } => json!({
            "code": "turn_on_energy_mismatch",
            "basis": basis,
        }),
    }
}

/// Maximum junction temperature T_j,max in °C of the component `library_id` (project
/// component first, then built-in; MOSFET, IGBT or thyristor record), `None` when unknown or not stated.
pub fn part_t_j_max(components: &Library, library_id: &str) -> Option<f64> {
    match resolve_component(components, library_id).map(|c| c.record) {
        Some(LibraryRecord::Mosfet(s)) => s.t_j_max,
        Some(LibraryRecord::Igbt(r)) => r.t_j_max,
        None => jouleon_library::find_thyristor(library_id)?.t_j_max,
    }
}

/// Junction-limit warnings of device results: for every `(library_id, t_j)` with a stated
/// T_j,max, the core's `junction_temperature_warning`. Returns the T_j,max per entry (same
/// order) and the warnings (one per device above its limit, in device order).
///
/// # Errors
///
/// [`IoError::Calculation`] for a non-finite temperature.
pub fn junction_limits<'a>(
    components: &Library,
    devices: impl IntoIterator<Item = (&'a str, f64)>,
) -> Result<(Vec<Option<f64>>, Vec<LossWarning>), IoError> {
    let mut limits = Vec::new();
    let mut warnings = Vec::new();
    for (library_id, t_j) in devices {
        let t_j_max = part_t_j_max(components, library_id);
        if let Some(m) = t_j_max {
            if let Some(w) = jouleon_core::losses::junction_temperature_warning(t_j, m)
                .map_err(IoError::Calculation)?
            {
                warnings.push(w);
            }
        }
        limits.push(t_j_max);
    }
    Ok((limits, warnings))
}

/// Whether the component `library_id` has no reverse recovery when it turns off: a MOSFET record with
/// `freewheel.recovery_free` or, as a diode, the diode of an IGBT record with `recovery_free`.
pub fn part_recovery_free(components: &Library, library_id: &str, kind: PartKind) -> bool {
    match resolve_component(components, library_id).map(|c| c.record) {
        Some(LibraryRecord::Mosfet(s)) => s.electrical.freewheel.recovery_free,
        Some(LibraryRecord::Igbt(r)) => kind == PartKind::Diode && r.diode.recovery_free,
        None => false,
    }
}

/// Warnings of the turn-on energies (the core's `turn_on_warning`), each kind once.
pub fn turn_on_warnings(
    devices: impl IntoIterator<Item = Option<TurnOnBasis>>,
) -> Vec<LossWarning> {
    let mut out: Vec<LossWarning> = Vec::new();
    for w in (devices.into_iter().flatten()).filter_map(jouleon_core::losses::turn_on_warning) {
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// Fills [`DeviceResult::t_j_max`] and [`DeviceResult::recovery_free`] from the placed parts and appends the
/// junction-limit and turn-on warnings to [`ProjectResult::warnings`].
fn apply_part_data(
    project: &Project,
    components: &Library,
    result: &mut ProjectResult,
) -> Result<(), IoError> {
    for d in &mut result.devices {
        let Some(part) = project.parts.iter().find(|p| p.id == d.part) else {
            continue;
        };
        let (limits, warnings) = junction_limits(components, [(part.library_id.as_str(), d.t_j)])?;
        d.t_j_max = limits[0];
        d.recovery_free = part_recovery_free(components, &part.library_id, part.kind);
        result.warnings.extend(warnings);
    }
    let basis = result.devices.iter().map(|d| d.turn_on);
    result.warnings.extend(turn_on_warnings(basis));
    Ok(())
}

/// Result of [`evaluate_with_waveforms`]: the [`ProjectResult`] and, in the switching /
/// shooting modes, the core's full `PeriodicResult` (one-period waveforms of the steady
/// state, per-element powers and losses) of the same run.
#[derive(Debug, Clone)]
pub struct Evaluation {
    /// The result as [`evaluate`] returns it.
    pub result: ProjectResult,
    /// The core's periodic result; `None` in the analytic mode.
    pub periodic: Option<PeriodicResult>,
}

/// Solver statistics of a switching / shooting evaluation, taken unchanged from the core's
/// `PeriodicResult`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PeriodicStats {
    /// Steady-state period T in s.
    pub period: f64,
    /// Newton iterations of the last periodic solve (0 for brute force).
    pub newton_iterations: usize,
    /// One-period integrations of the last periodic solve.
    pub period_integrations: usize,
    /// Fixed-point iterations of the electro-thermal coupling.
    pub thermal_iterations: usize,
    /// Scaled steady-state residual max |x(T) − x₀| / max(|x₀|, 1) (dimensionless).
    pub residual: f64,
    /// Energy-balance residual of the circuit over the period in W: source power minus
    /// dissipated power minus stored-energy change (0 for an exact integration).
    pub energy_residual: f64,
}

/// Evaluates the study of `project` at its electro-thermal steady state in the project's own
/// simulation mode: [`evaluate_with`] with [`Project::simulation`]. The list below describes
/// the analytic mode (simulation mode 1); see [`evaluate_with`] for the others. The study's
/// inductor ([`crate::Inductor`]) adds `BuckOperatingPoint::inductor_losses_coupled` (buck) or
/// `InductorWaveform::losses_coupled` (half bridge, boost, full bridge, push-pull) with its
/// R_th to ambient or to the solved heat-sink temperature ([`ProjectResult::inductor`]); the
/// output capacitor adds its ESR loss with `simulation.esr` ([`ProjectResult::capacitor`]).
///
/// Parts are resolved in the built-in `jouleon-library`: `mosfet` placements by
/// `jouleon_library::find`, `igbt` and `diode` placements by `jouleon_library::find_igbt` (a
/// `diode` placement uses the antiparallel diode of that IGBT record). Components embedded in
/// a file (format version 7) are not seen here; [`evaluate_document`] resolves them first. The junction-to-case
/// model is the placement's `junction_case` override or else the library part's Z_th,jc.
///
/// Supported combinations and the core function called:
///
/// - buck, per-device thermal: `BuckOperatingPoint::losses_coupled` with
///   R_th,ja = `ThermalPath::r_th_ja` (Z_th,jc + `r_case_ambient`);
/// - buck, shared heat sink holding exactly the two switches:
///   `BuckOperatingPoint::losses_coupled_shared_heatsink` (device 0 high side, 1 low side)
///   with default `FixedPointOptions`;
/// - half bridge, per-device thermal or shared heat sink: the same mappings with
///   `HalfBridgeOperatingPoint::losses_coupled` / `losses_coupled_shared_heatsink`;
/// - B6, shared heat sink holding exactly the 12 devices of the study:
///   `B6OperatingPoint::losses_coupled` with default `FixedPointOptions`.
///
/// # Errors
///
/// - [`IoError::Invalid`]: [`Project::validate`] fails, a library id is unknown, a placement's
///   kind does not fit its role in the study or the library record, a device has no thermal
///   entry, a role uses one placement twice, B6 placements use different library parts, or a
///   library record lacks loss data.
/// - [`IoError::Unsupported`]: buck / half bridge with extra devices on the shared heat sink,
///   B6 with per-device paths or with extra devices on the heat sink (not offered by
///   `jouleon-core` yet).
/// - [`IoError::Calculation`]: the core rejects the values or does not converge.
///
/// Never panics.
pub fn evaluate(project: &Project) -> Result<ProjectResult, IoError> {
    evaluate_with(project, &project.simulation)
}

/// Evaluates the format-4 split view of a file: [`evaluate_with`] of its project and its
/// `simulation` section (`file.project.simulation` is ignored).
pub fn evaluate_file(file: &ProjectFile) -> Result<ProjectResult, IoError> {
    evaluate_with(&file.project, &file.simulation)
}

/// [`evaluate`], also returning the core's `PeriodicResult` of the switching / shooting run
/// (waveforms of one period at the steady state), so that a caller that shows waveforms does
/// not run the simulation a second time. The result equals [`evaluate`]'s.
pub fn evaluate_with_waveforms(project: &Project) -> Result<Evaluation, IoError> {
    evaluate_with_waveforms_observed(project, &mut |_| Control::Continue)
}

/// [`evaluate_with_waveforms`] of the format-4 split view (uses `file.simulation`).
pub fn evaluate_file_with_waveforms(file: &ProjectFile) -> Result<Evaluation, IoError> {
    evaluate_file_with_waveforms_observed(file, &mut |_| Control::Continue)
}

/// [`evaluate_with_waveforms`] with a progress observer for the switching / shooting modes.
///
/// The observer is passed unchanged to
/// `jouleon_core::circuit::templates::simulate_periodic_observed`: it is called on the
/// caller's thread after every accepted integration step with the core's `Progress`
/// (simulated time in s, period and shooting-iteration counts). Returning `Control::Stop`
/// ends the run with `IoError::Calculation(jouleon_core::Error::Cancelled)`. The analytic
/// mode does not call the observer. With an observer that always returns
/// `Control::Continue` the result equals [`evaluate_with_waveforms`]'s.
///
/// # Errors
///
/// Those of [`evaluate_with_waveforms`], plus `IoError::Calculation(Error::Cancelled)` when
/// the observer stops the run. Never panics.
pub fn evaluate_with_waveforms_observed(
    project: &Project,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<Evaluation, IoError> {
    run(project, &Library::default(), &project.simulation, observer)
}

/// [`evaluate_with_waveforms_observed`] of the format-4 split view (uses `file.simulation`,
/// `file.project.simulation` is ignored).
///
/// # Errors
///
/// Those of [`evaluate_with_waveforms_observed`]. Never panics.
pub fn evaluate_file_with_waveforms_observed(
    file: &ProjectFile,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<Evaluation, IoError> {
    run(
        &file.project,
        &Library::default(),
        &file.simulation,
        observer,
    )
}

/// Evaluates a project with its embedded components (format version 7): [`evaluate`] of
/// `doc.project`, where every placement's `library_id` is resolved first in
/// `doc.components` and then in the built-in library ([`crate::resolve_component`]).
///
/// An embedded component is used exactly like a built-in part with the same values (same
/// mapping to the core parameters, same Z_th,jc default).
///
/// # Errors
///
/// Those of [`evaluate`], plus [`IoError::Invalid`] when [`ProjectDocument::validate`] fails
/// (invalid component record, duplicate component id, or a component id that is also the id of
/// a built-in example part). Never panics.
pub fn evaluate_document(doc: &ProjectDocument) -> Result<ProjectResult, IoError> {
    evaluate_document_with_waveforms_observed(doc, &mut |_| Control::Continue).map(|e| e.result)
}

/// [`evaluate_document`], also returning the core's `PeriodicResult` of the switching /
/// shooting run, like [`evaluate_with_waveforms`].
pub fn evaluate_document_with_waveforms(doc: &ProjectDocument) -> Result<Evaluation, IoError> {
    evaluate_document_with_waveforms_observed(doc, &mut |_| Control::Continue)
}

/// [`evaluate_document_with_waveforms`] with a progress observer, like
/// [`evaluate_with_waveforms_observed`].
///
/// # Errors
///
/// Those of [`evaluate_document`], plus `IoError::Calculation(Error::Cancelled)` when the
/// observer stops the run. Never panics.
pub fn evaluate_document_with_waveforms_observed(
    doc: &ProjectDocument,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<Evaluation, IoError> {
    doc.validate()?;
    run(
        &doc.project,
        &doc.components,
        &doc.project.simulation,
        observer,
    )
}

/// Evaluates the study of `project` in the mode of `simulation`.
///
/// - [`SimulationMode::Analytic`]: [`evaluate`] (closed-form mode 1, see there).
/// - [`SimulationMode::Switching`] / [`SimulationMode::Shooting`]: the study becomes the
///   core's converter template and `simulate_periodic` finds its periodic steady state by
///   brute force (`PeriodicMode::BruteForce`) or Newton shooting (`PeriodicMode::Shooting`),
///   with the electro-thermal coupling `JunctionTemperature::Coupled` (default
///   `FixedPointOptions`). Mappings:
///   - buck: `BuckTemplate::from_operating_point(op, simulation.c_out, hs, ls)`;
///   - half bridge: `BuckTemplate::from_half_bridge_operating_point(op, simulation.c_out,
///     hs, ls)` (the core's mapping of the half-bridge operating point);
///   - B6: `B6Template::from_operating_point(op, simulation.f_out, igbt, diode)`.
///
///   The MOSFET / IGBT / diode parameters are those of the library parts as in the analytic
///   mode. The thermal setup must be `per_device` (the core templates couple each device
///   through its own R_th,ja = Z_th,jc(∞) + `r_case_ambient`, `ThermalPath::r_th_ja`); for
///   the B6 it lists all 12 devices. `PeriodicOptions::new(mode, h_max)` with the optional
///   overrides of [`Simulation`]. Device results are the core's period-average losses per
///   template device (in the study order of [`ProjectResult::devices`]); `efficiency` uses
///   the operating point's `p_out()` like the analytic mode (resonant converters: the
///   simulated power of the receiving source); [`ProjectResult::periodic`] holds the solver
///   statistics.
/// - Inductor (if present): `PeriodicResult::inductor_losses_coupled` of the simulated
///   current; a heat-sink thermal reference is not available in these modes.
/// - Output capacitor: `PeriodicResult::capacitor` of the simulated current with
///   `simulation.esr` (the circuit itself has no ESR).
///
/// # Errors
///
/// Those of [`evaluate`], plus: [`IoError::Invalid`] for a missing `simulation.c_out` /
/// `simulation.f_out` or a `t_stop` shorter than one period; [`IoError::Unsupported`] for a
/// shared heat sink in the switching / shooting modes; [`IoError::Calculation`] for the
/// core's template, option and convergence errors. Never panics.
pub fn evaluate_with(project: &Project, simulation: &Simulation) -> Result<ProjectResult, IoError> {
    run(project, &Library::default(), simulation, &mut |_| {
        Control::Continue
    })
    .map(|e| e.result)
}

pub(crate) fn run(
    project: &Project,
    components: &Library,
    simulation: &Simulation,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<Evaluation, IoError> {
    project.validate()?;
    simulation.validate()?;
    let mut evaluation = match simulation.mode {
        SimulationMode::Analytic => analytic(project, components).map(|result| Evaluation {
            result,
            periodic: None,
        }),
        SimulationMode::Switching => periodic(
            project,
            components,
            simulation,
            PeriodicMode::BruteForce,
            observer,
        ),
        SimulationMode::Shooting => periodic(
            project,
            components,
            simulation,
            PeriodicMode::Shooting,
            observer,
        ),
    }?;
    let t_ambient = match &project.thermal {
        ThermalSetup::PerDevice { t_ambient, .. }
        | ThermalSetup::SharedHeatsink { t_ambient, .. } => *t_ambient,
    };
    add_passives(
        project,
        simulation,
        t_ambient,
        &mut evaluation.result,
        evaluation.periodic.as_ref(),
    )?;
    apply_part_data(project, components, &mut evaluation.result)?;
    Ok(evaluation)
}

/// Maps a project inductor to the core's `InductorParams`: Steinmetz parameters from the
/// project or from `jouleon_library::find_magnetic_material`, α_T default
/// `jouleon_core::losses::COPPER_TC`, and F_R(f) as given or, for [`AcFactor::Fem2d`], the
/// table of `jouleon_fem2d::templates::rac_sweep` (factors `f_r` at the given frequencies).
///
/// Public so that tests and tools can call the core with exactly the inputs [`evaluate`]
/// uses; it only maps data (the field solve is `jouleon-fem2d`'s).
///
/// # Errors
///
/// [`IoError::Invalid`] for an unknown or invalid library material, [`IoError::Calculation`]
/// for errors of the field-solver template or sweep.
pub fn inductor_params(inductor: &Inductor) -> Result<InductorParams, IoError> {
    let (core, material_t) = match &inductor.core {
        CoreMaterial::Steinmetz {
            steinmetz,
            steinmetz_t,
            ..
        } => (*steinmetz, *steinmetz_t),
        CoreMaterial::Library { material } => {
            let m = jouleon_library::find_magnetic_material(material).ok_or_else(|| {
                invalid(format!(
                    "study.inductor.core: unknown library material \"{material}\""
                ))
            })?;
            (
                m.steinmetz_params()
                    .map_err(|e| invalid(format!("library: {e}")))?,
                m.steinmetz_t,
            )
        }
    };
    let steinmetz_t = inductor
        .design
        .as_ref()
        .and_then(|d| d.steinmetz_t)
        .or(material_t);
    Ok(InductorParams {
        core,
        v_e: inductor.v_e,
        a_e: inductor.a_e,
        turns: inductor.turns,
        winding: winding_resistance(&inductor.winding)?,
        steinmetz_t,
    })
}

/// The winding of a project as the core's `WindingResistance`: α_T default
/// `jouleon_core::losses::COPPER_TC`, F_R(f) as in [`inductor_params`].
pub(crate) fn winding_resistance(winding: &Winding) -> Result<WindingResistance, IoError> {
    let ac_factor = match &winding.ac_factor {
        AcFactor::None => AcResistanceFactor::None,
        AcFactor::Table(t) => AcResistanceFactor::Table(t.clone()),
        AcFactor::Dowell(d) => AcResistanceFactor::Dowell(*d),
        AcFactor::Fem2d(spec) => {
            let Fem2dWindingModel::FoilWinding {
                layers,
                thickness,
                gap,
                width,
                sigma,
                mu_r,
                fineness,
            } = spec.model;
            let layers = usize::try_from(layers).unwrap_or(usize::MAX);
            let model = jouleon_fem2d::templates::foil_winding(
                layers, thickness, gap, width, sigma, mu_r, fineness,
            )
            .map_err(IoError::Calculation)?;
            let points = jouleon_fem2d::templates::eddy::rac_sweep(
                &model,
                &spec.frequencies,
                spec.refinement,
            )
            .map_err(IoError::Calculation)?;
            AcResistanceFactor::Table(AcFactorTable {
                frequencies: points.iter().map(|p| p.f_hz).collect(),
                factors: points.iter().map(|p| p.f_r).collect(),
            })
        }
    };
    Ok(WindingResistance {
        r_dc_20: winding.r_dc_20,
        alpha_t: winding.alpha_t.unwrap_or(COPPER_TC),
        ac_factor,
    })
}

/// Steinmetz fit range of the inductor's core material: the project's own `fit_range` for
/// inline Steinmetz parameters, the library material's range
/// (`MagneticMaterial::core_fit_range`) for a library material. `None` when none is stated.
///
/// # Errors
///
/// [`IoError::Invalid`] for an unknown or invalid library material.
pub fn inductor_fit_range(inductor: &Inductor) -> Result<Option<SteinmetzFitRange>, IoError> {
    match &inductor.core {
        CoreMaterial::Steinmetz { fit_range, .. } => Ok(*fit_range),
        CoreMaterial::Library { material } => jouleon_library::find_magnetic_material(material)
            .ok_or_else(|| {
                invalid(format!(
                    "study.inductor.core: unknown library material \"{material}\""
                ))
            })?
            .core_fit_range()
            .map(Some)
            .map_err(|e| invalid(format!("library: {e}"))),
    }
}

/// Saturation flux density table B_sat(T) of the inductor's core material: the library
/// material's `b_sat` (`MagneticMaterial::b_sat`), `None` for inline Steinmetz parameters
/// or a material without a table (then no saturation check is possible).
///
/// # Errors
///
/// [`IoError::Invalid`] for an unknown library material.
pub fn inductor_b_sat(inductor: &Inductor) -> Result<Option<Vec<BsatPoint>>, IoError> {
    match &inductor.core {
        CoreMaterial::Steinmetz { .. } => Ok(None),
        CoreMaterial::Library { material } => {
            let m = jouleon_library::find_magnetic_material(material).ok_or_else(|| {
                invalid(format!(
                    "study.inductor.core: unknown library material \"{material}\""
                ))
            })?;
            Ok(Some(m.b_sat).filter(|t| !t.is_empty()))
        }
    }
}

/// Saturation flux density in T of the inductor's core material at the core temperature
/// `t_core` in °C (`jouleon_core::losses::b_sat_at` of [`inductor_b_sat`]); `None` without a
/// table.
///
/// # Errors
///
/// As [`inductor_b_sat`]; [`IoError::Calculation`] for an invalid table or temperature.
pub fn inductor_b_sat_at(inductor: &Inductor, t_core: f64) -> Result<Option<f64>, IoError> {
    inductor_b_sat(inductor)?
        .map(|table| b_sat_at(&table, t_core).map_err(IoError::Calculation))
        .transpose()
}

/// Saturation warning of a simulated inductor current: the core's `saturation_warning` of
/// the peak flux density `b_max` in T (`InductorWaveformLosses::b_max`) against B_sat at the
/// core temperature `t_core` in °C ([`inductor_b_sat_at`]); empty without a B_sat table.
///
/// # Errors
///
/// As [`inductor_b_sat_at`] and the core's `saturation_warning`.
pub fn inductor_saturation_warnings(
    inductor: &Inductor,
    b_max: f64,
    t_core: f64,
) -> Result<Vec<LossWarning>, IoError> {
    match inductor_b_sat_at(inductor, t_core)? {
        None => Ok(Vec::new()),
        Some(b_sat) => Ok(saturation_warning(b_max, b_sat)
            .map_err(IoError::Calculation)?
            .into_iter()
            .collect()),
    }
}

/// Reference temperature (°C) of the inductor's thermal path: `t_ambient` or the solved
/// heat-sink temperature `t_sink`.
pub(crate) fn inductor_t_ref(
    l: &Inductor,
    t_ambient: f64,
    t_sink: Option<f64>,
) -> Result<f64, IoError> {
    match l.thermal.reference {
        ThermalReference::Ambient => Ok(t_ambient),
        ThermalReference::Heatsink => t_sink.ok_or_else(|| {
            invalid(
                "study.inductor.thermal.reference = heatsink needs a shared_heatsink thermal \
                 setup in the analytic mode"
                    .into(),
            )
        }),
    }
}

/// `x` with 4 significant digits for warning texts (e.g. 0.44999999999999996 → "0.45").
fn sig4(x: f64) -> String {
    if x == 0.0 || !x.is_finite() {
        return format!("{x}");
    }
    let digits = 3 - x.abs().log10().floor() as i32;
    let rounded: f64 = format!("{:.*e}", 3, x).parse().unwrap_or(x);
    if (0..=12).contains(&digits) {
        format!("{rounded:.*}", digits as usize)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        format!("{rounded}")
    }
}

/// Inductor losses of an analytic buck study: `inductor_losses_coupled` with the inductor's
/// R_th to ambient `t_ambient` or to the solved heat-sink temperature `t_sink` (°C), with the
/// fit-range warnings of `inductor_fit_warnings` at the winding temperature and the DC-bias
/// and saturation warnings of `inductor_dc_bias_warnings` (B_sat(T) of a library material at
/// the winding temperature, [`inductor_b_sat_at`]).
fn inductor_result(
    op: &BuckOperatingPoint,
    inductor: &Option<Inductor>,
    t_ambient: f64,
    t_sink: Option<f64>,
) -> Result<Option<InductorResult>, IoError> {
    let Some(l) = inductor else {
        return Ok(None);
    };
    let t_ref = inductor_t_ref(l, t_ambient, t_sink)?;
    let params = inductor_params(l)?;
    let r = op
        .inductor_losses_coupled(&params, l.thermal.r_th, t_ref)
        .map_err(IoError::Calculation)?;
    let mut warnings = match inductor_fit_range(l)? {
        Some(fit) => op
            .inductor_fit_warnings(&params, &fit, r.t_winding)
            .map_err(IoError::Calculation)?,
        None => Vec::new(),
    };
    // Core temperature = winding temperature (one lumped node); B_sat(T) of the library
    // material when it has a table (#275).
    let b_sat = inductor_b_sat_at(l, r.t_winding)?;
    warnings.extend(
        op.inductor_dc_bias_warnings(&params, b_sat)
            .map_err(IoError::Calculation)?,
    );
    Ok(Some(InductorResult {
        p_core: r.losses.p_core,
        p_winding: r.losses.p_winding,
        p_winding_extrapolated: r.losses.p_winding_extrapolated,
        winding_extrapolated: r.losses.winding_extrapolated,
        t_winding: r.t_winding,
        t_ref,
        iterations: r.iterations,
        warnings,
    }))
}

/// [`InductorResult`] of the core's result `w` for the inductor `l` with the reference
/// temperature `t_ref` in °C: the core's warnings (fit range, DC bias) and the saturation check
/// of the peak flux density ([`inductor_saturation_warnings`]).
pub(crate) fn inductor_result_of(
    l: &Inductor,
    w: &InductorWaveformThermalResult,
    t_ref: f64,
) -> Result<InductorResult, IoError> {
    let x = &w.losses.losses;
    let mut warnings = w.losses.warnings.clone();
    warnings.extend(inductor_saturation_warnings(
        l,
        w.losses.b_max,
        w.t_winding,
    )?);
    Ok(InductorResult {
        p_core: x.p_core,
        p_winding: x.p_winding,
        p_winding_extrapolated: x.p_winding_extrapolated,
        winding_extrapolated: x.winding_extrapolated,
        t_winding: w.t_winding,
        t_ref,
        iterations: w.iterations,
        warnings,
    })
}

/// Analytic mode (mode 1).
fn analytic(project: &Project, components: &Library) -> Result<ProjectResult, IoError> {
    match &project.study {
        Study::Buck {
            operating_point: op,
            high_side,
            low_side,
            inductor,
            ..
        } => {
            let op = op.operating_point()?;
            let (hs, ls, thermal, t_a) = mosfet_pair(project, components, high_side, low_side)?;
            let (hs, ls) = (&hs.electrical, &ls.electrical);
            let (losses, t_j, t_sink) = match thermal {
                MosfetThermal::PerDevice(r_th_ja) => {
                    let r = op
                        .losses_coupled(hs, ls, r_th_ja, t_a)
                        .map_err(IoError::Calculation)?;
                    (r.losses, (r.t_j_high_side, r.t_j_low_side), None)
                }
                MosfetThermal::Shared(sink) => {
                    let r = op
                        .losses_coupled_shared_heatsink(hs, ls, &sink, t_a, &options())
                        .map_err(IoError::Calculation)?;
                    let t = &r.temperatures;
                    (r.losses, (t.t_j[0], t.t_j[1]), Some(t.t_sink))
                }
            };
            let basis = op.turn_on_basis(hs, ls).map_err(IoError::Calculation)?;
            let inductor = inductor_result(&op, inductor, t_a, t_sink)?;
            let mut warnings = op.model_warnings().map_err(IoError::Calculation)?;
            if let Some(l) = &inductor {
                warnings.extend(l.warnings.iter().copied());
            }
            let parts = inductor.as_ref().map(InductorResult::losses);
            let total = losses
                .total_with_inductor(parts.as_ref(), warnings)
                .map_err(IoError::Calculation)?;
            Ok(ProjectResult {
                devices: vec![
                    switch_result(high_side, &losses.high_side, t_j.0, basis.0),
                    switch_result(low_side, &losses.low_side, t_j.1, basis.1),
                ],
                total_loss: total.total,
                efficiency: eta(op.p_out(), total.total)?,
                t_sink,
                mode: SimulationMode::Analytic,
                periodic: None,
                inductor,
                capacitor: None,
                warnings: total.warnings,
                clamp_loss: None,
            })
        }
        Study::HalfBridge {
            operating_point: op,
            high_side,
            low_side,
            ..
        } => {
            let (hs, ls, thermal, t_a) = mosfet_pair(project, components, high_side, low_side)?;
            let (hs, ls) = (&hs.electrical, &ls.electrical);
            let (losses, t_j, t_sink) = match thermal {
                MosfetThermal::PerDevice(r_th_ja) => {
                    let r = op
                        .losses_coupled(hs, ls, r_th_ja, t_a)
                        .map_err(IoError::Calculation)?;
                    (r.losses, (r.t_j_high_side, r.t_j_low_side), None)
                }
                MosfetThermal::Shared(sink) => {
                    let r = op
                        .losses_coupled_shared_heatsink(hs, ls, &sink, t_a, &options())
                        .map_err(IoError::Calculation)?;
                    let t = &r.temperatures;
                    (r.losses, (t.t_j[0], t.t_j[1]), Some(t.t_sink))
                }
            };
            let basis = op.turn_on_basis(hs, ls).map_err(IoError::Calculation)?;
            Ok(ProjectResult {
                devices: vec![
                    switch_result(high_side, &losses.high_side.losses, t_j.0, basis.0),
                    switch_result(low_side, &losses.low_side.losses, t_j.1, basis.1),
                ],
                total_loss: losses.total(),
                efficiency: eta(op.p_out(), losses.total())?,
                t_sink,
                mode: SimulationMode::Analytic,
                periodic: None,
                inductor: None,
                capacitor: None,
                warnings: Vec::new(),
                clamp_loss: None,
            })
        }
        Study::B6 {
            operating_point: op,
            igbts,
            diodes,
            ..
        } => {
            let (igbt, diode, sink, t_a) = b6_setup(project, components, igbts, diodes)?;
            let r = op
                .losses_coupled(&igbt, &diode, &sink, t_a, &options())
                .map_err(IoError::Calculation)?;
            let ids = igbts.iter().chain(diodes.iter());
            let devices = ids
                .zip(r.devices.iter().zip(&r.temperatures.t_j))
                .enumerate()
                .map(|(k, (id, (l, &t_j)))| {
                    if k < igbts.len() {
                        switch_result(id, l, t_j, None)
                    } else {
                        diode_result(id, l, t_j)
                    }
                })
                .collect();
            Ok(ProjectResult {
                devices,
                total_loss: r.total(),
                efficiency: eta(op.p_out(), r.total())?,
                t_sink: Some(r.temperatures.t_sink),
                mode: SimulationMode::Analytic,
                periodic: None,
                inductor: None,
                capacitor: None,
                warnings: Vec::new(),
                clamp_loss: None,
            })
        }
        Study::Boost {
            operating_point: op,
            high_side,
            low_side,
            ..
        } => boost::analytic(project, components, op, high_side, low_side),
        Study::Flyback {
            operating_point: op,
            switch,
            rectifier,
            ..
        } => crate::isolated::analytic_flyback(project, components, op, switch, rectifier),
        Study::PushPull {
            operating_point: op,
            switches,
            rectifier,
            ..
        } => crate::isolated::analytic_push_pull(project, components, op, switches, rectifier),
        Study::FullBridge {
            operating_point: op,
            primary,
            rectifier,
            ..
        } => {
            let parts = full_bridge_parts(project, components, primary, rectifier)?;
            let (thermal, t_a) = full_bridge_thermal(project, &parts)?;
            let (losses, t_j, t_sink) = match thermal {
                FullBridgeThermal::PerDevice(r_th_ja) => {
                    let r = op
                        .losses_coupled(&parts.primary, &parts.rectifier, &r_th_ja, t_a, &options())
                        .map_err(IoError::Calculation)?;
                    (r.losses, r.t_j, None)
                }
                FullBridgeThermal::Shared(sink) => {
                    let r = op
                        .losses_coupled_shared_heatsink(
                            &parts.primary,
                            &parts.rectifier,
                            &sink,
                            t_a,
                            &options(),
                        )
                        .map_err(IoError::Calculation)?;
                    let t = r.temperatures;
                    (r.losses, t.t_j, Some(t.t_sink))
                }
            };
            let devices = parts
                .ids
                .iter()
                .zip(losses.devices().iter().zip(&t_j))
                .map(|((id, is_diode), (l, &t_j))| match is_diode {
                    true => diode_result(id, l, t_j),
                    // The primary switches at zero voltage.
                    false => switch_result(id, l, t_j, None),
                })
                .collect();
            Ok(ProjectResult {
                devices,
                total_loss: losses.total(),
                efficiency: eta(op.p_out(), losses.total())?,
                t_sink,
                mode: SimulationMode::Analytic,
                periodic: None,
                inductor: None,
                capacitor: None,
                warnings: Vec::new(),
                clamp_loss: None,
            })
        }
        Study::Dab {
            operating_point: op,
            primary,
            secondary,
            ..
        } => crate::dab::analytic(project, components, op, primary, secondary),
        Study::Cllc { .. } | Study::BidirectionalCll { .. } => {
            let (op, ids) = crate::resonant::resonant_study(&project.study)
                .ok_or_else(|| invalid("not a resonant study".into()))?;
            crate::resonant::analytic(project, components, op, &ids)
        }
        Study::Circuit { .. } => Err(circuit_unsupported()),
    }
}

/// Core parameters of the eight devices of a full-bridge study.
pub(crate) struct FullBridgeParts {
    /// Primary MOSFETs (leg a upper, a lower, b upper, b lower).
    pub(crate) primary: [MosfetParams; FULL_BRIDGE_POSITIONS],
    /// Rectifiers in the same order: a `diode` placement's diode, or a `mosfet` placement as
    /// the core's `synchronous_rectifier`.
    pub(crate) rectifier: [DiodeParams; FULL_BRIDGE_POSITIONS],
    /// Library Z_th,jc of the eight devices (primary, then rectifiers).
    pub(crate) z_th_jc: Vec<Foster>,
    /// Placement ids of the eight devices and whether each is a `diode` placement.
    pub(crate) ids: Vec<(String, bool)>,
}

/// The parts of a full-bridge study: four `mosfet` placements on the primary, four `diode`
/// or `mosfet` placements in the rectifier, all eight distinct (each has its own thermal
/// entry).
pub(crate) fn full_bridge_parts(
    project: &Project,
    components: &Library,
    primary: &[String; FULL_BRIDGE_POSITIONS],
    rectifier: &[String; FULL_BRIDGE_POSITIONS],
) -> Result<FullBridgeParts, IoError> {
    let all: Vec<&String> = primary.iter().chain(rectifier).collect();
    for (k, id) in all.iter().enumerate() {
        if all[..k].contains(id) {
            return Err(invalid(format!(
                "full bridge: part \"{id}\" is placed twice; each of the eight positions needs \
                 its own placement"
            )));
        }
    }
    let lib = |e: jouleon_library::LibraryError| invalid(format!("library: {e}"));
    let mut z_th_jc = Vec::with_capacity(FULL_BRIDGE_DEVICES);
    let mut ids = Vec::with_capacity(FULL_BRIDGE_DEVICES);
    let mut p = Vec::with_capacity(FULL_BRIDGE_POSITIONS);
    for (k, id) in primary.iter().enumerate() {
        let s = library_mosfet(project, components, &format!("study.primary[{k}]"), id)?;
        p.push(s.electrical);
        z_th_jc.push(s.z_th_jc);
        ids.push((id.clone(), false));
    }
    let mut r = Vec::with_capacity(FULL_BRIDGE_POSITIONS);
    for (k, id) in rectifier.iter().enumerate() {
        let role = format!("study.rectifier[{k}]");
        let kind = project
            .part(id)
            .ok_or_else(|| invalid(format!("{role} refers to unknown part \"{id}\"")))?
            .kind;
        if kind == PartKind::Diode {
            let rec = library_igbt(project, components, &role, id, PartKind::Diode)?;
            r.push(rec.diode_params().map_err(lib)?);
            z_th_jc.push(rec.diode.z_th_jc);
            ids.push((id.clone(), true));
        } else {
            let s = library_mosfet(project, components, &role, id)?;
            r.push(synchronous_rectifier(&s.electrical));
            z_th_jc.push(s.z_th_jc);
            ids.push((id.clone(), false));
        }
    }
    let arr = |what: &str| invalid(format!("full bridge: four {what} expected"));
    Ok(FullBridgeParts {
        primary: p.try_into().map_err(|_| arr("primary switches"))?,
        rectifier: r.try_into().map_err(|_| arr("rectifiers"))?,
        z_th_jc,
        ids,
    })
}

/// Thermal setup of a full bridge (mode 1).
pub(crate) enum FullBridgeThermal {
    /// R_th,ja in K/W per device (primary, then rectifiers).
    PerDevice([f64; FULL_BRIDGE_DEVICES]),
    /// All eight devices on one heat sink, in the same order.
    Shared(SharedHeatsink),
}

/// The thermal setup of a full-bridge study with T_a in °C.
pub(crate) fn full_bridge_thermal(
    project: &Project,
    parts: &FullBridgeParts,
) -> Result<(FullBridgeThermal, f64), IoError> {
    match &project.thermal {
        ThermalSetup::PerDevice { t_ambient, .. } => {
            let mut r = [0.0; FULL_BRIDGE_DEVICES];
            for (k, ((id, _), z)) in parts.ids.iter().zip(&parts.z_th_jc).enumerate() {
                r[k] = per_device_r_th_ja(project, &format!("full bridge part {k}"), id, z)?;
            }
            Ok((FullBridgeThermal::PerDevice(r), *t_ambient))
        }
        ThermalSetup::SharedHeatsink {
            t_ambient,
            r_sink_ambient,
            devices: mounts,
        } => {
            if mounts.len() != FULL_BRIDGE_DEVICES {
                return Err(IoError::Unsupported(format!(
                    "full-bridge heat sink with {} devices: jouleon-core needs exactly the \
                     eight devices of the study on it",
                    mounts.len()
                )));
            }
            let mut devices = Vec::with_capacity(FULL_BRIDGE_DEVICES);
            for ((id, _), z) in parts.ids.iter().zip(&parts.z_th_jc) {
                let m = mounts.iter().find(|m| &m.part == id).ok_or_else(|| {
                    invalid(format!("full bridge: part \"{id}\" has no thermal entry"))
                })?;
                devices.push(HeatsinkDevice {
                    junction_case: junction_case(&m.junction_case, z)?,
                    r_case_sink: m.r_case_sink,
                });
            }
            let sink = SharedHeatsink {
                devices,
                r_sink_ambient: *r_sink_ambient,
            };
            Ok((FullBridgeThermal::Shared(sink), *t_ambient))
        }
    }
}

/// Fixed-point options of every coupled solve (the core defaults).
pub(crate) fn options() -> FixedPointOptions {
    FixedPointOptions::default()
}

/// Efficiency from the core's `p_out()` and total loss; `None` where the core leaves it
/// undefined (`jouleon_core::topology::efficiency` returns an error only then, the inputs are
/// already validated by the loss solve).
pub(crate) fn eta(
    p_out: jouleon_core::Result<f64>,
    total_loss: f64,
) -> Result<Option<f64>, IoError> {
    let p_out = p_out.map_err(IoError::Calculation)?;
    Ok(jouleon_core::topology::efficiency(p_out, total_loss).ok())
}

/// Result of a switch; `turn_on` is the core's statement on its turn-on energy.
pub(crate) fn switch_result(
    id: &str,
    l: &Losses,
    t_j: f64,
    turn_on: Option<TurnOnBasis>,
) -> DeviceResult {
    DeviceResult {
        part: id.into(),
        conduction: l.conduction,
        switching: l.switching,
        reverse_recovery: 0.0,
        turn_on,
        recovery_free: false,
        t_j,
        t_j_max: None,
    }
}

/// Result of a diode, whose recovery loss the core reports as `switching`.
pub(crate) fn diode_result(id: &str, l: &Losses, t_j: f64) -> DeviceResult {
    DeviceResult {
        switching: 0.0,
        reverse_recovery: l.switching,
        ..switch_result(id, l, t_j, None)
    }
}

fn invalid(m: String) -> IoError {
    IoError::Invalid(m)
}

/// Error for a placement whose library id is neither a project component nor a built-in part.
fn unknown_part(role: &str, id: &str, library_id: &str) -> IoError {
    invalid(format!(
        "{role}: part \"{id}\": unknown library part \"{library_id}\" (neither a component \
         of the project nor a part of the built-in library)"
    ))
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
pub(crate) fn library_mosfet(
    project: &Project,
    components: &Library,
    role: &str,
    id: &str,
) -> Result<Switch, IoError> {
    let p = placement(project, role, id, PartKind::Mosfet)?;
    match resolve_component(components, &p.library_id).map(|c| c.record) {
        Some(LibraryRecord::Mosfet(s)) => Ok(s),
        Some(LibraryRecord::Igbt(_)) => Err(invalid(format!(
            "{role}: part \"{id}\" has kind mosfet but library part \"{}\" is an IGBT",
            p.library_id
        ))),
        None => Err(unknown_part(role, id, &p.library_id)),
    }
}

/// Library IGBT record of an `igbt` or `diode` placement.
pub(crate) fn library_igbt(
    project: &Project,
    components: &Library,
    role: &str,
    id: &str,
    kind: PartKind,
) -> Result<IgbtRecord, IoError> {
    let p = placement(project, role, id, kind)?;
    match resolve_component(components, &p.library_id).map(|c| c.record) {
        Some(LibraryRecord::Igbt(r)) => Ok(r),
        Some(LibraryRecord::Mosfet(_)) => Err(invalid(format!(
            "{role}: part \"{id}\" has kind {kind:?} but library part \"{}\" is a MOSFET",
            p.library_id
        ))),
        None => Err(unknown_part(role, id, &p.library_id)),
    }
}

/// Junction-to-case model: the project override, or else the library model.
pub(crate) fn junction_case(
    over: &Option<JunctionCase>,
    library: &Foster,
) -> Result<Foster, IoError> {
    match over {
        None => Ok(library.clone()),
        Some(JunctionCase::Foster(f)) => Ok(f.clone()),
        Some(JunctionCase::Cauer(c)) => c.to_foster().map_err(IoError::Calculation),
    }
}

/// Thermal setup of a buck / half bridge.
pub(crate) enum MosfetThermal {
    /// R_th,ja in K/W of (high side, low side).
    PerDevice((f64, f64)),
    /// Both switches on one heat sink (device 0 high side, 1 low side).
    Shared(SharedHeatsink),
}

pub(crate) type MosfetPair = (Switch, Switch, MosfetThermal, f64);

/// Both MOSFETs of a buck / half bridge with their thermal setup and T_a in °C.
pub(crate) fn mosfet_pair(
    project: &Project,
    components: &Library,
    high_side: &str,
    low_side: &str,
) -> Result<MosfetPair, IoError> {
    if high_side == low_side {
        return Err(invalid(format!(
            "study.high_side and study.low_side both use part \"{high_side}\""
        )));
    }
    let hs = library_mosfet(project, components, "study.high_side", high_side)?;
    let ls = library_mosfet(project, components, "study.low_side", low_side)?;
    let (thermal, t_ambient) =
        two_device_thermal(project, (high_side, &hs.z_th_jc), (low_side, &ls.z_th_jc))?;
    Ok((hs, ls, thermal, t_ambient))
}

/// Thermal setup of the two devices of a buck / half bridge / boost, `(placement id, library
/// Z_th,jc)` of the high side and the low side (device 0 and 1), and T_a in °C.
pub(crate) fn two_device_thermal(
    project: &Project,
    (high_side, z_hs): (&str, &Foster),
    (low_side, z_ls): (&str, &Foster),
) -> Result<(MosfetThermal, f64), IoError> {
    let (t_ambient, devices) = match &project.thermal {
        ThermalSetup::PerDevice { t_ambient, devices } => (t_ambient, devices),
        ThermalSetup::SharedHeatsink {
            t_ambient,
            r_sink_ambient,
            devices: mounts,
        } => {
            if mounts.len() != 2 {
                return Err(IoError::Unsupported(format!(
                    "buck / half bridge / boost heat sink with {} devices: jouleon-core needs \
                     exactly the two devices of the study on it",
                    mounts.len()
                )));
            }
            let mount = |role: &str, id: &str, lib: &Foster| -> Result<HeatsinkDevice, IoError> {
                let m = mounts.iter().find(|m| m.part == id).ok_or_else(|| {
                    invalid(format!("{role}: part \"{id}\" has no thermal entry"))
                })?;
                Ok(HeatsinkDevice {
                    junction_case: junction_case(&m.junction_case, lib)?,
                    r_case_sink: m.r_case_sink,
                })
            };
            let sink = SharedHeatsink {
                devices: vec![
                    mount("study.high_side", high_side, z_hs)?,
                    mount("study.low_side", low_side, z_ls)?,
                ],
                r_sink_ambient: *r_sink_ambient,
            };
            return Ok((MosfetThermal::Shared(sink), *t_ambient));
        }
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
        r_th_ja("study.high_side", high_side, z_hs)?,
        r_th_ja("study.low_side", low_side, z_ls)?,
    );
    Ok((MosfetThermal::PerDevice(r), *t_ambient))
}

pub(crate) type B6Setup = (IgbtParams, DiodeParams, SharedHeatsink, f64);

/// The 12 library records of a B6 study, IGBTs then diodes, with their placement ids, and the
/// core parameters of the (identical) IGBT and diode.
type B6Parts<'a> = (Vec<(IgbtRecord, &'a str)>, IgbtParams, DiodeParams);

fn b6_parts<'a>(
    project: &Project,
    components: &Library,
    igbts: &'a [String; 6],
    diodes: &'a [String; 6],
) -> Result<B6Parts<'a>, IoError> {
    let mut records: Vec<(IgbtRecord, &str)> = Vec::with_capacity(12);
    for (k, id) in igbts.iter().enumerate() {
        let role = format!("study.igbts[{k}]");
        records.push((
            library_igbt(project, components, &role, id, PartKind::Igbt)?,
            id,
        ));
    }
    for (k, id) in diodes.iter().enumerate() {
        let role = format!("study.diodes[{k}]");
        records.push((
            library_igbt(project, components, &role, id, PartKind::Diode)?,
            id,
        ));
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
    Ok((records, igbt, diode))
}

/// Library Z_th,jc of B6 device `k` (0..6 IGBTs, 6..12 diodes).
fn b6_library_z(k: usize, r: &IgbtRecord) -> &Foster {
    if k < 6 {
        &r.igbt.z_th_jc
    } else {
        &r.diode.z_th_jc
    }
}

/// Device parameters and the 12-device heat sink of a B6 study.
pub(crate) fn b6_setup(
    project: &Project,
    components: &Library,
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
            "B6 with per-device thermal paths in the analytic mode (jouleon-core offers the \
             analytic B6 on a shared heat sink only)"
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
    let (records, igbt, diode) = b6_parts(project, components, igbts, diodes)?;
    let devices = records
        .iter()
        .enumerate()
        .map(|(k, (r, id))| {
            let m = mounts
                .iter()
                .find(|m| m.part == *id)
                .ok_or_else(|| invalid(format!("B6 part \"{id}\" has no thermal entry")))?;
            Ok(HeatsinkDevice {
                junction_case: junction_case(&m.junction_case, b6_library_z(k, r))?,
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

/// Junction-to-ambient resistance R_th,jc + `r_case_ambient` in K/W of the per-device entry
/// of `id` (`ThermalPath::r_th_ja` of the core).
pub(crate) fn per_device_r_th_ja(
    project: &Project,
    role: &str,
    id: &str,
    library_z: &Foster,
) -> Result<f64, IoError> {
    let ThermalSetup::PerDevice { devices, .. } = &project.thermal else {
        return Err(IoError::Unsupported(
            "a shared heat sink in the switching / shooting modes (the core's converter \
             templates couple each device through its own R_th,ja; use a per_device thermal \
             setup)"
                .into(),
        ));
    };
    let d = devices
        .iter()
        .find(|d| d.part == id)
        .ok_or_else(|| invalid(format!("{role}: part \"{id}\" has no thermal entry")))?;
    let path = ThermalPath {
        junction_case: junction_case(&d.junction_case, library_z)?,
        r_case_sink: d.r_case_ambient,
        r_sink_ambient: 0.0,
    };
    Ok(path.r_th_ja())
}

/// R_th,ja in K/W of every resolved device (per-device thermal setup).
fn per_device_paths(
    project: &Project,
    placed: &[crate::isolated::Placed],
) -> Result<Vec<f64>, IoError> {
    placed
        .iter()
        .map(|p| per_device_r_th_ja(project, "study", &p.id, &p.z_th_jc))
        .collect()
}

/// A required simulation parameter of the template mapping.
fn required(x: Option<f64>, name: &str, unit: &str, study: &str) -> Result<f64, IoError> {
    x.ok_or_else(|| {
        invalid(format!(
            "simulation.{name} ({unit}) is required for the {study} study in the switching / \
             shooting modes"
        ))
    })
}

/// The study as a core converter template, with R_th,ja per template device (K/W), T_a (°C),
/// f_sw of the operating point (Hz) and the operating point's output power result.
struct TemplateSetup {
    template: PeriodicTemplate,
    r_th_ja: Vec<f64>,
    t_ambient: f64,
    f_sw: f64,
    p_out: jouleon_core::Result<f64>,
    /// Placement ids in template device order, and whether each is a diode position.
    ids: Vec<(String, bool)>,
}

fn template_setup(
    project: &Project,
    components: &Library,
    sim: &Simulation,
) -> Result<TemplateSetup, IoError> {
    let t_ambient = match &project.thermal {
        ThermalSetup::PerDevice { t_ambient, .. } => *t_ambient,
        ThermalSetup::SharedHeatsink { t_ambient, .. } => *t_ambient,
    };
    let calc = IoError::Calculation;
    let pair = |high_side: &str, low_side: &str| -> Result<(Switch, Switch, Vec<f64>), IoError> {
        if high_side == low_side {
            return Err(invalid(format!(
                "study.high_side and study.low_side both use part \"{high_side}\""
            )));
        }
        let hs = library_mosfet(project, components, "study.high_side", high_side)?;
        let ls = library_mosfet(project, components, "study.low_side", low_side)?;
        let r = vec![
            per_device_r_th_ja(project, "study.high_side", high_side, &hs.z_th_jc)?,
            per_device_r_th_ja(project, "study.low_side", low_side, &ls.z_th_jc)?,
        ];
        Ok((hs, ls, r))
    };
    let ids = |hs: &str, ls: &str| vec![(hs.to_string(), false), (ls.to_string(), false)];
    Ok(match &project.study {
        Study::Buck {
            operating_point: op,
            high_side,
            low_side,
            ..
        } => {
            let op = &op.operating_point()?;
            let (hs, ls, r_th_ja) = pair(high_side, low_side)?;
            let c_out = required(sim.c_out, "c_out", "F", "buck")?;
            let t = BuckTemplate::from_operating_point(op, c_out, &hs.electrical, &ls.electrical)
                .map_err(calc)?;
            TemplateSetup {
                template: PeriodicTemplate::Buck(t),
                r_th_ja,
                t_ambient,
                f_sw: op.f_sw,
                p_out: op.p_out(),
                ids: ids(high_side, low_side),
            }
        }
        Study::HalfBridge {
            operating_point: op,
            high_side,
            low_side,
            ..
        } => {
            let (hs, ls, r_th_ja) = pair(high_side, low_side)?;
            let c_out = required(sim.c_out, "c_out", "F", "half bridge")?;
            let t = BuckTemplate::from_half_bridge_operating_point(
                op,
                c_out,
                &hs.electrical,
                &ls.electrical,
            )
            .map_err(calc)?;
            TemplateSetup {
                template: PeriodicTemplate::Buck(t),
                r_th_ja,
                t_ambient,
                f_sw: op.f_sw,
                p_out: op.p_out(),
                ids: ids(high_side, low_side),
            }
        }
        Study::B6 {
            operating_point: op,
            igbts,
            diodes,
            ..
        } => {
            if let ThermalSetup::PerDevice { devices, .. } = &project.thermal {
                if devices.len() != 12 {
                    return Err(IoError::Unsupported(format!(
                        "B6 per_device thermal setup with {} devices: the core template needs \
                         exactly the 12 devices of the study",
                        devices.len()
                    )));
                }
            }
            let (records, igbt, diode) = b6_parts(project, components, igbts, diodes)?;
            let r_th_ja = records
                .iter()
                .enumerate()
                .map(|(k, (r, id))| {
                    per_device_r_th_ja(project, &format!("B6 part {k}"), id, b6_library_z(k, r))
                })
                .collect::<Result<Vec<_>, IoError>>()?;
            let f_out = required(sim.f_out, "f_out", "Hz", "B6")?;
            let t = B6Template::from_operating_point(op, f_out, &igbt, &diode).map_err(calc)?;
            TemplateSetup {
                template: PeriodicTemplate::B6(t),
                r_th_ja,
                t_ambient,
                f_sw: op.f_sw,
                p_out: op.p_out(),
                ids: records
                    .iter()
                    .enumerate()
                    .map(|(k, (_, id))| (id.to_string(), k >= 6))
                    .collect(),
            }
        }
        Study::Boost {
            operating_point: op,
            high_side,
            low_side,
            ..
        } => boost::template_setup(project, components, sim, op, high_side, low_side, t_ambient)?,
        Study::Flyback {
            operating_point: op,
            switch,
            rectifier,
            ..
        } => {
            let (s, r, placed) =
                crate::isolated::flyback_parts(project, components, switch, rectifier)?;
            let r_th_ja = per_device_paths(project, &placed)?;
            let c_out = required(sim.c_out, "c_out", "F", "flyback")?;
            let t = FlybackTemplate::from_operating_point(op, c_out, &s, &r).map_err(calc)?;
            TemplateSetup {
                template: PeriodicTemplate::Flyback(t),
                r_th_ja,
                t_ambient,
                f_sw: op.f_sw,
                p_out: op.p_out(),
                ids: placed.into_iter().map(|p| (p.id, p.is_diode)).collect(),
            }
        }
        Study::PushPull {
            operating_point: op,
            switches,
            rectifier,
            ..
        } => {
            let (s, r, placed) =
                crate::isolated::push_pull_parts(project, components, switches, rectifier)?;
            let r_th_ja = per_device_paths(project, &placed)?;
            let c_out = match sim.c_out {
                Some(c) => c,
                None => PushPullTemplate::nominal_c_out(op).map_err(calc)?,
            };
            let devices = s
                .iter()
                .map(|m| TemplateDevice::Mosfet {
                    params: m.clone(),
                    body_diode: None,
                })
                .chain(r.iter().cloned().map(TemplateDevice::Diode))
                .collect();
            let t = op.template(c_out, devices).map_err(calc)?;
            TemplateSetup {
                template: PeriodicTemplate::PushPull(t),
                r_th_ja,
                t_ambient,
                f_sw: op.f_sw,
                p_out: op.p_out(),
                ids: placed.into_iter().map(|p| (p.id, p.is_diode)).collect(),
            }
        }
        Study::FullBridge {
            operating_point: op,
            primary,
            rectifier,
            ..
        } => {
            let parts = full_bridge_parts(project, components, primary, rectifier)?;
            let r_th_ja = parts
                .ids
                .iter()
                .zip(&parts.z_th_jc)
                .enumerate()
                .map(|(k, ((id, _), z))| {
                    per_device_r_th_ja(project, &format!("full bridge part {k}"), id, z)
                })
                .collect::<Result<Vec<_>, IoError>>()?;
            let c_out = match sim.c_out {
                Some(c) => c,
                None => FullBridgeTemplate::nominal_c_out(op).map_err(calc)?,
            };
            let devices = parts
                .primary
                .iter()
                .map(|m| TemplateDevice::Mosfet {
                    params: m.clone(),
                    body_diode: None,
                })
                .chain(parts.rectifier.iter().cloned().map(TemplateDevice::Diode))
                .collect();
            let t = FullBridgeTemplate::from_operating_point(op, c_out, devices).map_err(calc)?;
            TemplateSetup {
                template: PeriodicTemplate::FullBridge(t),
                r_th_ja,
                t_ambient,
                f_sw: op.f_sw,
                p_out: op.p_out(),
                ids: parts.ids,
            }
        }
        Study::Dab {
            operating_point: op,
            primary,
            secondary,
            ..
        } => {
            let (template, r_th_ja, ids) =
                crate::dab::template(project, components, op, primary, secondary)?;
            TemplateSetup {
                template,
                r_th_ja,
                t_ambient,
                f_sw: op.f_sw,
                p_out: op.p_out(),
                ids: ids.into_iter().map(|id| (id, false)).collect(),
            }
        }
        Study::Cllc { .. } | Study::BidirectionalCll { .. } => {
            let (op, ids) = crate::resonant::resonant_study(&project.study)
                .ok_or_else(|| invalid("not a resonant study".into()))?;
            let (template, r_th_ja, p_out) =
                crate::resonant::template(project, components, op, &ids)?;
            TemplateSetup {
                template,
                r_th_ja,
                t_ambient,
                f_sw: op.f_sw(),
                p_out,
                ids: ids.into_iter().map(|id| (id, false)).collect(),
            }
        }
        Study::Circuit { .. } => return Err(circuit_unsupported()),
    })
}

/// Error of the template evaluations for an own-circuit study, which runs as drawn
/// ([`crate::simulate_schematic`]) instead.
pub(crate) fn circuit_unsupported() -> IoError {
    IoError::Unsupported(
        "an own-circuit study is simulated as drawn (simulate_schematic), not as a converter \
         template"
            .into(),
    )
}

/// The core inputs of a switching / shooting evaluation: template, junction-temperature model
/// and periodic options, exactly as [`evaluate_with`] passes them to `simulate_periodic`.
///
/// Public for tests and tools that call the core directly with the same inputs; it only
/// maps data.
pub fn periodic_inputs(
    project: &Project,
    simulation: &Simulation,
    mode: PeriodicMode,
) -> Result<(PeriodicTemplate, JunctionTemperature, PeriodicOptions), IoError> {
    let (setup, t_j, opts) = periodic_setup(project, &Library::default(), simulation, mode)?;
    Ok((setup.template, t_j, opts))
}

fn periodic_setup(
    project: &Project,
    components: &Library,
    sim: &Simulation,
    mode: PeriodicMode,
) -> Result<(TemplateSetup, JunctionTemperature, PeriodicOptions), IoError> {
    project.validate()?;
    sim.validate()?;
    let setup = template_setup(project, components, sim)?;
    let h_max = sim.h_max.unwrap_or(1.0 / (100.0 * setup.f_sw));
    // Template-specific shooting tolerances (full bridge, push-pull) come from the core.
    let mut opts = setup.template.recommended_options(mode, h_max);
    if let Some(x) = sim.rel_tol {
        opts.rel_tol = x;
    }
    if let Some(x) = sim.ss_tol {
        opts.ss_tol = x;
    }
    if mode == PeriodicMode::BruteForce {
        if let Some(n) = sim.max_periods {
            opts.max_periods = usize::try_from(n).unwrap_or(usize::MAX);
        }
        if let Some(t_stop) = sim.t_stop {
            let t_a = vec![setup.t_ambient; setup.template.device_count()];
            let period = setup
                .template
                .build(&t_a)
                .map_err(IoError::Calculation)?
                .period;
            // Tolerate round-off so that t_stop = n·T gives n periods.
            let n = (t_stop / period * (1.0 + 1e-12)).floor();
            if n < 1.0 {
                return Err(invalid(format!(
                    "simulation.t_stop = {t_stop} s is shorter than one period ({period} s)"
                )));
            }
            opts.max_periods = opts.max_periods.min(n.min(usize::MAX as f64) as usize);
        }
    }
    let t_j = JunctionTemperature::Coupled(TemplateThermal {
        t_ambient: setup.t_ambient,
        r_th_ja: setup.r_th_ja.clone(),
        options: options(),
    });
    Ok((setup, t_j, opts))
}

/// Switching / shooting mode.
fn periodic(
    project: &Project,
    components: &Library,
    sim: &Simulation,
    mode: PeriodicMode,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<Evaluation, IoError> {
    let (setup, t_j, opts) = periodic_setup(project, components, sim, mode)?;
    // Fail fast on bad inductor data before the simulation runs.
    check_inductor(project, setup.t_ambient)?;
    let r: PeriodicResult = simulate_periodic_observed(&setup.template, &t_j, &opts, observer)
        .map_err(IoError::Calculation)?;
    let devices = setup
        .ids
        .iter()
        .zip(r.losses.devices.iter().zip(&r.t_j))
        .map(|((id, is_diode), (d, &t_j))| {
            if *is_diode {
                diode_result(id, &d.losses, t_j)
            } else {
                switch_result(id, &d.losses, t_j, d.turn_on)
            }
        })
        .collect();
    // Flyback and push-pull: the clamp loss is the average power the clamp source V_cl
    // absorbs (the leakage energy; the template docs).
    let clamp_loss = match &setup.template {
        PeriodicTemplate::Flyback(_) | PeriodicTemplate::PushPull(_) => r.power("V_cl"),
        _ => None,
    };
    let total_loss = r.losses.total() + clamp_loss.unwrap_or(0.0);
    // Resonant converters: the simulated power the receiving source absorbs (W, the core's
    // `simulated_p_out`), not the one with ideal switches.
    let p_out = match setup.template.simulated_p_out(&r) {
        Some(p) => Ok(p),
        None => setup.p_out,
    };
    let result = ProjectResult {
        devices,
        total_loss,
        efficiency: eta(p_out, total_loss)?,
        t_sink: None,
        mode: sim.mode,
        periodic: Some(PeriodicStats {
            period: r.solution.period,
            newton_iterations: r.solution.newton_iterations,
            period_integrations: r.solution.period_integrations,
            thermal_iterations: r.thermal_iterations,
            residual: r.solution.residual,
            energy_residual: r.losses.power.residual,
        }),
        inductor: None,
        capacitor: None,
        warnings: Vec::new(),
        clamp_loss,
    };
    Ok(Evaluation {
        result,
        periodic: Some(r),
    })
}

/// Output power in W of the study's operating point (the core's `p_out()`; signed for the
/// bidirectional resonant converters: > 0 forward), `None` for an own-circuit study or where
/// the core rejects the operating point. A resonant converter has the power of ideal switches here, as
/// its on-resistances are not part of the operating point.
pub fn study_output_power(project: &Project) -> Option<f64> {
    match &project.study {
        Study::Buck {
            operating_point: op,
            ..
        } => op.operating_point().ok()?.p_out().ok(),
        Study::HalfBridge {
            operating_point: op,
            ..
        } => op.p_out().ok(),
        Study::B6 {
            operating_point: op,
            ..
        } => op.p_out().ok(),
        Study::Boost {
            operating_point: op,
            ..
        } => op.p_out().ok(),
        Study::Flyback {
            operating_point: op,
            ..
        } => op.p_out().ok(),
        Study::PushPull {
            operating_point: op,
            ..
        } => op.p_out().ok(),
        Study::FullBridge {
            operating_point: op,
            ..
        } => op.p_out().ok(),
        Study::Dab {
            operating_point: op,
            ..
        } => op.p_out().ok(),
        Study::Cllc { .. } | Study::BidirectionalCll { .. } => {
            crate::resonant::resonant_study(&project.study)?
                .0
                .p_out()
                .ok()
        }
        Study::Circuit { .. } => None,
    }
}

#[cfg(test)]
mod sig4_tests {
    use super::sig4;

    #[test]
    fn rounds_to_four_significant_digits() {
        assert_eq!(sig4(0.44999999999999996), "0.45");
        assert_eq!(sig4(0.09), "0.09");
        assert_eq!(sig4(1.23456), "1.235");
        assert_eq!(sig4(0.000123456), "0.0001235");
        assert_eq!(sig4(0.0), "0");
    }
}

#[cfg(test)]
mod loss_warning_json_tests {
    use super::*;
    use serde_json::json;

    /// Every `LossWarning` variant maps to its code and fields, raw values, same units.
    #[test]
    fn every_variant_maps_to_its_code_and_fields() {
        let cases = [
            (
                LossWarning::OutsideSteinmetzFitRange {
                    quantity: FitQuantity::Frequency,
                    value: 625e3,
                    min: Some(20e3),
                    max: Some(500e3),
                },
                json!({"code": "outside_steinmetz_fit_range", "quantity": "frequency",
                       "unit": "Hz", "value": 625e3, "min": 20e3, "max": 500e3}),
            ),
            (
                LossWarning::OutsideSteinmetzFitRange {
                    quantity: FitQuantity::FluxDensityPeak,
                    value: 0.35,
                    min: None,
                    max: Some(0.3),
                },
                json!({"code": "outside_steinmetz_fit_range", "quantity": "flux_density_peak",
                       "unit": "T", "value": 0.35, "min": null, "max": 0.3}),
            ),
            (
                LossWarning::OutsideSteinmetzFitRange {
                    quantity: FitQuantity::Temperature,
                    value: -10.0,
                    min: Some(0.0),
                    max: None,
                },
                json!({"code": "outside_steinmetz_fit_range", "quantity": "temperature",
                       "unit": "°C", "value": -10.0, "min": 0.0, "max": null}),
            ),
            (
                LossWarning::BuckDiscontinuousConduction {
                    i_out: 1.5,
                    half_ripple: 2.0,
                },
                json!({"code": "buck_discontinuous_conduction", "i_out_a": 1.5,
                       "half_ripple_a": 2.0}),
            ),
            (
                LossWarning::DcBiasNotModelled {
                    b_dc: -0.45,
                    delta_b: 0.09,
                },
                json!({"code": "dc_bias_not_modelled", "b_dc_t": -0.45, "delta_b_t": 0.09}),
            ),
            (
                LossWarning::FluxDensityAboveSaturation {
                    b_max: 0.44999999999999996,
                    b_sat: 0.39,
                },
                json!({"code": "flux_density_above_saturation",
                       "b_max_t": 0.44999999999999996, "b_sat_t": 0.39}),
            ),
            (
                LossWarning::JunctionTemperatureAboveMaximum {
                    t_j: 176.0,
                    t_j_max: 175.0,
                },
                json!({"code": "junction_temperature_above_maximum", "t_j_c": 176.0,
                       "t_j_max_c": 175.0}),
            ),
        ];
        for (w, want) in cases {
            assert_eq!(loss_warning_json(&w), want, "{w:?}");
        }
    }
}
