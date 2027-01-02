//! Frequency response (Bode) of an own circuit (since format version 21, jouleon/jouleon#427): from a small
//! sine in a source, a duty cycle, a phase shift or a switching frequency to any signal, the input and
//! output impedance, and the loop gain of the controller with its margins.
//!
//! This module maps names to the circuit and picks the steady state; the calculation is in
//! [`jouleon_core::circuit::frequency_response`]. On-state values are those at the junction temperatures of
//! the operating point if the semiconductors have library parts.

use std::cell::RefCell;

use jouleon_core::circuit::frequency_response::{
    frequency_response, input_impedance, loop_gain, output_impedance, FrequencyResponse, Injection,
    LoopGainOptions, LoopMargins, PwmSampling, MAX_LOOP_FREQUENCIES,
};
use jouleon_core::circuit::{
    log_frequencies, periodic_steady_state_observed, Circuit, Complex, Control, ControlSignal,
    ElementKind, PeriodicMode, PeriodicOptions, PeriodicSolution, Progress, SwitchingOptions,
    Waveform,
};
use jouleon_library::Library;
use serde::{Deserialize, Serialize};

use crate::circuit::CircuitRunError;
use crate::controller::{parse_signal, ScriptController};
use crate::emc::common_frequency;
use crate::schematic::{Schematic, SymbolData};
use crate::{
    simulate_circuit_project, CircuitAnalysis, CircuitAnalysisMode, CircuitController, OutputKind,
    Project, ProjectDocument, Study,
};

/// Largest number of frequencies (count).
pub const MAX_FREQUENCY_POINTS: usize = 1000;

fn default_points() -> usize {
    100
}

/// What to calculate over the frequency (`analysis.frequency_response` of an own-circuit study).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrequencyAnalysis {
    /// Lowest frequency in Hz (finite, > 0).
    pub f_min: f64,
    /// Highest frequency in Hz (finite, > `f_min`). The loop gain ends below half the sampling
    /// frequency.
    pub f_max: f64,
    /// Number of frequencies, evenly spaced on a logarithmic axis (count, 2 to [`MAX_FREQUENCY_POINTS`]).
    #[serde(default = "default_points")]
    pub points: usize,
    /// The quantity.
    pub quantity: FrequencyQuantity,
}

/// The quantity of a [`FrequencyAnalysis`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FrequencyQuantity {
    /// From a small signal to voltages and currents, with the switches at their drawn duty cycles (no
    /// controller).
    Response {
        /// Where the small sine goes in.
        input: SmallSignal,
        /// The signals: `v(net)`, `v(net, net)` or `i(element)`.
        outputs: Vec<String>,
    },
    /// Impedance in Ω that a voltage source sees, without the controller.
    InputImpedance {
        /// Name of the voltage source.
        source: String,
    },
    /// Impedance in Ω of the circuit between two nets, without the controller.
    OutputImpedance {
        /// The nets as a voltage: `v(net)` or `v(net, net)`.
        at: String,
    },
    /// Loop gain of the enabled controller, measured in the simulation with a small test signal at one of
    /// its outputs, and its margins.
    LoopGain {
        /// Name of the output of the controller: a duty cycle, a frequency, a phase shift or a threshold.
        output: String,
        /// Peak value of the test signal in the unit of the output (finite, > 0).
        amplitude: f64,
        /// Time in s (finite, ≥ 0) until the loop has settled; `None`: `t_stop` of the analysis.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        t_settle: Option<f64>,
    },
}

/// Where the small sine of a [`FrequencyQuantity::Response`] goes in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SmallSignal {
    /// Value of a voltage or current source (per V or per A).
    Source {
        /// Name of the source.
        symbol: String,
    },
    /// Duty cycle of switches (per 1).
    Duty {
        /// Names of the switches, both of a phase leg.
        gates: Vec<String>,
        /// When the modulator reads it.
        #[serde(default)]
        sampling: PwmSampling,
    },
    /// Phase shift of switches, or the firing angle of thyristors (per period, positive later).
    Phase {
        /// Names of the switches.
        gates: Vec<String>,
        /// When the modulator reads it.
        #[serde(default)]
        sampling: PwmSampling,
    },
    /// Switching frequency (per Hz).
    Frequency {
        /// Names of the switches, normally all of the converter.
        gates: Vec<String>,
    },
}

/// One curve of a [`FrequencyRun`].
#[derive(Debug, Clone, PartialEq)]
pub struct FrequencyCurve {
    /// Name: the signal, `Z_in`, `Z_out` or `L` (loop gain).
    pub name: String,
    /// SI unit of the magnitude, e.g. `V` for a voltage per unit of a duty cycle, `Ω`, `1`.
    pub unit: String,
    /// Complex values at [`FrequencyRun::f`].
    pub values: Vec<Complex>,
}

impl FrequencyCurve {
    /// Magnitude in dB, 20·log₁₀|x| (−∞ for 0).
    pub fn db(&self) -> Vec<f64> {
        self.values.iter().map(|x| 20.0 * x.abs().log10()).collect()
    }

    /// Phase in °, continued without jumps of 360° from the first point, which lies in (−180°, 180°].
    pub fn phase_deg(&self) -> Vec<f64> {
        let mut last = 0.0;
        (self.values.iter().enumerate())
            .map(|(k, x)| {
                let mut p = x.arg().to_degrees();
                if k > 0 {
                    p += 360.0 * ((last - p) / 360.0).round();
                }
                last = p;
                p
            })
            .collect()
    }
}

/// What a [`FrequencyRun`] does not contain or where it is not exact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
#[non_exhaustive]
pub enum FrequencyNote {
    /// The controller of the project is not part of this quantity: the switches keep their drawn duty
    /// cycles.
    ControllerIgnored,
    /// Points above half the switching frequency `f_sw` (Hz): sidebands of the switching frequency lie in
    /// this range, and an averaged model has no counterpart.
    AboveHalfSwitchingFrequency {
        /// Switching frequency in Hz.
        f_sw: f64,
    },
    /// The loop gain still changed by the part `change` (1) at the end of the measurement: the loop had not
    /// settled, or it is not linear (a limit cycle).
    NotSettled {
        /// Relative change.
        change: f64,
    },
    /// The switch `name` works at less than a tenth of the switching frequency, such as one that steps the
    /// load: it makes the period of the steady state long, and in a loop gain its steps disturb the
    /// measurement.
    SlowSwitch {
        /// Name of the switch.
        name: String,
        /// Its switching frequency in Hz.
        f_sw: f64,
    },
}

/// A [`FrequencyNote::SlowSwitch`] for every one in `c`.
fn slow_switches(c: &jouleon_core::circuit::Circuit) -> Vec<FrequencyNote> {
    let gates: Vec<_> = (c.elements.iter())
        .filter_map(|e| Some((&e.name, e.gate()?.f_sw)))
        .collect();
    let fastest = gates.iter().map(|g| g.1).fold(0.0, f64::max);
    (gates.into_iter())
        .filter(|(_, f_sw)| *f_sw < 0.1 * fastest)
        .map(|(name, f_sw)| FrequencyNote::SlowSwitch {
            name: name.clone(),
            f_sw,
        })
        .collect()
}

/// Largest change of a loop gain (1) at the end of the measurement at which crossover and margins still say
/// something.
const MAX_CHANGE_OF_MARGINS: f64 = 0.1;

/// Result of [`analyse_frequency`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FrequencyRun {
    /// Frequencies in Hz, ascending.
    pub f: Vec<f64>,
    /// The curves, each with a value per frequency.
    pub curves: Vec<FrequencyCurve>,
    /// Crossover and margins of a loop gain; `None` for other quantities, and if the loop gain still changed by
    /// more than 10 % at the end of the measurement ([`FrequencyNote::NotSettled`]).
    pub margins: Option<LoopMargins>,
    /// Notes.
    pub notes: Vec<FrequencyNote>,
}

impl FrequencyRun {
    /// The curves as CSV: frequency in Hz, then magnitude in dB and phase in ° of each curve.
    pub fn to_csv(&self) -> String {
        use std::fmt::Write;
        let quoted = |text: String| format!("\"{}\"", text.replace('"', "\"\""));
        let mut out = String::from("\"f (Hz)\"");
        let mut columns = Vec::new();
        for c in &self.curves {
            let db = match c.unit.as_str() {
                "1" | "" => "dB".to_string(),
                u => format!("dB re 1 {u}"),
            };
            for (head, y) in [(db, c.db()), ("phase °".to_string(), c.phase_deg())] {
                let _ = write!(out, ",{}", quoted(format!("{} ({head})", c.name)));
                columns.push(y);
            }
        }
        out.push('\n');
        for (k, f) in self.f.iter().enumerate() {
            let _ = write!(out, "{f}");
            for y in &columns {
                let _ = write!(out, ",{}", y[k]);
            }
            out.push('\n');
        }
        out
    }
}

fn settings(m: impl Into<String>) -> CircuitRunError {
    CircuitRunError::Settings(m.into())
}

impl FrequencyAnalysis {
    /// Checks the ranges documented on the fields; names are checked against the circuit in
    /// [`analyse_frequency`].
    pub fn validate(&self) -> Result<(), String> {
        let positive = |x: f64| x.is_finite() && x > 0.0;
        if !(positive(self.f_min) && self.f_max.is_finite() && self.f_max > self.f_min) {
            return Err(format!(
                "frequency_response needs 0 < f_min < f_max, got {} and {} Hz",
                self.f_min, self.f_max
            ));
        }
        if !(2..=MAX_FREQUENCY_POINTS).contains(&self.points) {
            return Err(format!(
                "frequency_response needs 2 to {MAX_FREQUENCY_POINTS} points, got {}",
                self.points
            ));
        }
        if let FrequencyQuantity::LoopGain {
            amplitude,
            t_settle,
            ..
        } = &self.quantity
        {
            if !(positive(*amplitude) && t_settle.unwrap_or(0.0) >= 0.0)
                || t_settle.is_some_and(|t| !t.is_finite())
            {
                return Err(
                    "frequency_response: the loop gain needs an amplitude > 0 and t_settle >= 0 s"
                        .into(),
                );
            }
        }
        Ok(())
    }
}

/// The own circuit of `project` over the frequency, as `analysis` says. `components` are the embedded
/// parts of the project; `observer` sees the progress of every simulation and may stop it.
///
/// Response and impedances belong to the periodic steady state at the drawn duty cycles, whatever analysis
/// the project has set. The loop gain runs the transient with the controller.
///
/// # Errors
///
/// [`CircuitRunError::Settings`] for values out of range or a name that the circuit does not have, and
/// those of [`simulate_circuit_project`].
pub fn analyse_frequency(
    project: &Project,
    components: &Library,
    analysis: &FrequencyAnalysis,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<FrequencyRun, CircuitRunError> {
    analysis.validate().map_err(settings)?;
    let Study::Circuit {
        schematic,
        analysis: study,
        ..
    } = &project.study
    else {
        return Err(settings(
            "the frequency response needs an own circuit; open the template as a schematic",
        ));
    };
    let f = log_frequencies(analysis.f_min, analysis.f_max, analysis.points)
        .map_err(CircuitRunError::Solver)?;
    if let FrequencyQuantity::LoopGain {
        output,
        amplitude,
        t_settle,
    } = &analysis.quantity
    {
        let t_settle = t_settle.unwrap_or(study.t_stop);
        return controller_loop_gain(
            project, components, schematic, study, &f, output, *amplitude, t_settle, observer,
        );
    }

    let circuit = schematic.to_circuit().map_err(CircuitRunError::Schematic)?;
    let mut settings_of_run = CircuitAnalysis {
        mode: CircuitAnalysisMode::PeriodicShooting,
        controller: None,
        junction_over_time: None,
        passives: Vec::new(),
        ..study.clone()
    };
    let period = period_of(&circuit.circuit, study, analysis.f_max)?;
    settings_of_run.period = Some(period);
    settings_of_run.h_max = study.h_max.min(period / 100.0);
    let circuit = at_temperature(
        project,
        components,
        schematic,
        settings_of_run.clone(),
        observer,
    )?
    .unwrap_or(circuit);
    let c = &circuit.circuit;
    let steady = steady_state(c, period, settings_of_run.h_max, observer)
        .map_err(CircuitRunError::Solver)?;
    let signal = |text: &str| parse_signal(schematic, &circuit, text).map_err(settings);

    let curve = |name: &str, unit: &str, values| FrequencyCurve {
        name: name.into(),
        unit: unit.into(),
        values,
    };
    let solver = CircuitRunError::Solver;
    let curves = match &analysis.quantity {
        FrequencyQuantity::Response { input, outputs } => {
            if outputs.is_empty() {
                return Err(settings(
                    "frequency_response needs at least one output signal",
                ));
            }
            let mut signals: Vec<(ControlSignal, &str)> = Vec::new();
            for o in outputs {
                signals.push(signal(o)?);
            }
            let read: Vec<ControlSignal> = signals.iter().map(|s| s.0.clone()).collect();
            let (injection, per) = injection(c, input)?;
            let r: FrequencyResponse =
                frequency_response(c, &steady, &injection, &read, &f).map_err(solver)?;
            (outputs.iter().zip(&signals).zip(r.outputs))
                .map(|((name, (_, unit)), v)| curve(name, &quotient(unit, per), v))
                .collect()
        }
        FrequencyQuantity::InputImpedance { source } => {
            vec![curve(
                "Z_in",
                "Ω",
                input_impedance(c, &steady, source, &f).map_err(solver)?,
            )]
        }
        FrequencyQuantity::OutputImpedance { at } => {
            let (ControlSignal::Voltage { a, b }, _) = signal(at)? else {
                return Err(settings(format!(
                    "the output impedance needs two nets as v(net) or v(net, net), not \"{at}\""
                )));
            };
            vec![curve(
                "Z_out",
                "Ω",
                output_impedance(c, &steady, a, b, &f).map_err(solver)?,
            )]
        }
        FrequencyQuantity::LoopGain { .. } => unreachable!("handled above"),
    };
    let mut notes = slow_switches(c);
    if study.controller.as_ref().is_some_and(|c| c.enabled) {
        notes.push(FrequencyNote::ControllerIgnored);
    }
    let gates = c.elements.iter().filter_map(|e| e.gate());
    let f_sw = gates.map(|g| g.f_sw).fold(0.0, f64::max);
    if f_sw > 0.0 && analysis.f_max > 0.5 * f_sw {
        notes.push(FrequencyNote::AboveHalfSwitchingFrequency { f_sw });
    }
    Ok(FrequencyRun {
        f,
        curves,
        margins: None,
        notes,
    })
}

/// [`analyse_frequency`] of a [`ProjectDocument`] with its own settings
/// (`study.analysis.frequency_response`), or `analysis` if given.
pub fn analyse_document_frequency(
    doc: &ProjectDocument,
    analysis: Option<&FrequencyAnalysis>,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<FrequencyRun, CircuitRunError> {
    let stored = match &doc.project.study {
        Study::Circuit { analysis, .. } => analysis.frequency_response.as_ref(),
        _ => None,
    };
    let analysis = analysis.or(stored).ok_or_else(|| {
        settings("the project has no settings for the frequency response (frequency_response)")
    })?;
    analyse_frequency(&doc.project, &doc.components, analysis, observer)
}

/// Unit of `unit` per `per`, where V per V and A per A have none.
fn quotient(unit: &str, per: &str) -> String {
    match (unit, per) {
        (u, "1") => u.into(),
        (u, p) if u == p => "1".into(),
        ("V", "A") => "Ω".into(),
        ("A", "V") => "S".into(),
        (u, p) => format!("{u}/{p}"),
    }
}

/// The small signal in the core's terms, and its unit.
fn injection(c: &Circuit, s: &SmallSignal) -> Result<(Injection, &'static str), CircuitRunError> {
    let gates = |names: &[String]| -> Result<Vec<String>, CircuitRunError> {
        if names.is_empty() {
            return Err(settings("frequency_response: choose at least one switch"));
        }
        for n in names {
            let e = c.elements.iter().find(|e| e.name == *n);
            if e.and_then(|e| e.gate()).is_none() {
                return Err(settings(format!(
                    "frequency_response: {n} is not a switch with a gate signal"
                )));
            }
        }
        Ok(names.to_vec())
    };
    Ok(match s {
        SmallSignal::Source { symbol } => {
            let unit = c.elements.iter().find(|e| e.name == *symbol);
            let unit = match unit.map(|e| &e.kind) {
                Some(ElementKind::VoltageSource(_)) => "V",
                Some(ElementKind::CurrentSource(_)) => "A",
                _ => {
                    return Err(settings(format!(
                        "frequency_response: {symbol} is not a voltage or current source"
                    )))
                }
            };
            let element = symbol.clone();
            (Injection::Source { element }, unit)
        }
        SmallSignal::Duty { gates: g, sampling } => (
            Injection::Duty {
                gates: gates(g)?,
                sampling: *sampling,
            },
            "1",
        ),
        SmallSignal::Phase { gates: g, sampling } => (
            Injection::Phase {
                gates: gates(g)?,
                sampling: *sampling,
            },
            "1",
        ),
        SmallSignal::Frequency { gates: g } => (Injection::Frequency { gates: gates(g)? }, "Hz"),
    })
}

/// Period in s of the steady state: that of a periodic analysis, else that of the gates and sources. A
/// circuit with constant sources and no gate has any period; the result does not depend on it.
fn period_of(c: &Circuit, study: &CircuitAnalysis, f_max: f64) -> Result<f64, CircuitRunError> {
    if let (Some(t), true) = (study.period, study.mode != CircuitAnalysisMode::Transient) {
        return Ok(t);
    }
    let mut constant = true;
    for e in &c.elements {
        constant &= e.gate().is_none();
        if let ElementKind::VoltageSource(w) | ElementKind::CurrentSource(w) = &e.kind {
            match w {
                Waveform::Dc { .. } => {}
                Waveform::Sine { .. } | Waveform::Pulse { .. } => constant = false,
                _ => {
                    return Err(settings(format!(
                        "{}: the frequency response needs sources that repeat (DC, sine or pulse), because it \
                         belongs to a periodic steady state",
                        e.name
                    )))
                }
            }
        }
    }
    if constant {
        return Ok(1.0 / f_max);
    }
    Ok(1.0 / common_frequency(c)?)
}

/// The netlist of `schematic` with the on-state values at the junction temperatures of a run with
/// `analysis`, and the resistors that heat the thermal network at their R(T); `None` if nothing in it depends
/// on the temperature (no library part, no heating resistor with a temperature coefficient).
fn at_temperature(
    project: &Project,
    components: &Library,
    schematic: &Schematic,
    analysis: CircuitAnalysis,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<Option<crate::schematic::SchematicNetlist>, CircuitRunError> {
    let varies = (schematic.heating_resistors().iter()).any(|(_, r)| !r.is_constant());
    if !varies && schematic.symbols.iter().all(|s| s.part.is_none()) {
        return Ok(None);
    }
    let mut p = project.clone();
    if let Study::Circuit { analysis: a, .. } = &mut p.study {
        *a = analysis;
    }
    let run = simulate_circuit_project(&p, components, observer)?;
    Ok(Some(run.run.netlist))
}

/// Periodic steady state by shooting, or period after period where that finds none.
fn steady_state(
    c: &Circuit,
    period: f64,
    h_max: f64,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> jouleon_core::Result<PeriodicSolution> {
    use jouleon_core::Error::{NoConvergence, SingularMatrix};
    let mut search = |mode| {
        let options = PeriodicOptions::new(mode, h_max);
        periodic_steady_state_observed(c, period, None, &options, observer)
    };
    match search(PeriodicMode::Shooting) {
        Err(NoConvergence { .. } | SingularMatrix) => search(PeriodicMode::BruteForce),
        found => found,
    }
}

#[allow(clippy::too_many_arguments)]
fn controller_loop_gain(
    project: &Project,
    components: &Library,
    schematic: &Schematic,
    study: &CircuitAnalysis,
    f: &[f64],
    output: &str,
    amplitude: f64,
    t_settle: f64,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<FrequencyRun, CircuitRunError> {
    let Some(controller) = &study.controller else {
        return Err(settings(
            "the loop gain needs a controller; the circuit has none",
        ));
    };
    if f.len() > MAX_LOOP_FREQUENCIES {
        return Err(settings(format!(
            "the loop gain has at most {MAX_LOOP_FREQUENCIES} frequencies"
        )));
    }
    let place = (controller.outputs.iter())
        .position(|o| o.name == output && o.kind != OutputKind::State)
        .ok_or_else(|| {
            settings(format!(
                "the controller has no output \"{output}\" with a duty cycle, frequency, phase shift or \
                 threshold"
            ))
        })?;
    // The core checks this as well, but only after the search for the operating point.
    let half = controller.t_sample.map_or(f64::INFINITY, |t| 0.5 / t);
    if f.last().is_some_and(|f| *f >= half) {
        return Err(CircuitRunError::Solver(
            jouleon_core::Error::InvalidParameter(format!(
                "loop gain: the frequencies must be below half the sampling frequency, {half} Hz"
            )),
        ));
    }
    if controller.reads_temperature() {
        return Err(settings(
            "the loop gain has fixed junction temperatures: the controller must not read one",
        ));
    }
    let mut on = study.clone();
    on.mode = CircuitAnalysisMode::Transient;
    on.junction_over_time = None;
    on.passives = Vec::new();
    if let Some(c) = &mut on.controller {
        c.enabled = true;
    }
    let netlist = match at_temperature(project, components, schematic, on, observer)? {
        Some(n) => n,
        None => schematic.to_circuit().map_err(CircuitRunError::Schematic)?,
    };
    let c = &netlist.circuit;
    let script = ScriptController::new(controller, schematic, &netlist)?;
    let options = LoopGainOptions::new(script.place(place), amplitude, t_settle);
    let opts = SwitchingOptions::new(study.t_stop, study.h_max);
    let x0 = match study.dc_start {
        true => Some(
            c.switching_dc_state(0.0, opts.abs_tol)
                .map_err(CircuitRunError::Solver)?,
        ),
        false => None,
    };
    let failed = RefCell::new(None);
    let r = script
        .measure(&failed, |(control, run)| {
            loop_gain(c, control, run, f, &options, &opts, x0.as_deref(), observer)
        })
        .map_err(|e| {
            let script_error = failed.borrow_mut().take();
            script_error.map_or(CircuitRunError::Solver(e), CircuitRunError::Controller)
        })?;
    let margins = LoopMargins::of(&r.f, &r.gain).map_err(CircuitRunError::Solver)?;
    let mut notes = slow_switches(c);
    if r.change > options.tolerance {
        notes.push(FrequencyNote::NotSettled { change: r.change });
    }
    Ok(FrequencyRun {
        f: r.f,
        curves: vec![FrequencyCurve {
            name: "L".into(),
            unit: "1".into(),
            values: r.gain,
        }],
        margins: (r.change <= MAX_CHANGE_OF_MARGINS).then_some(margins),
        notes,
    })
}

/// Starting settings for `schematic`, for the user to change: from the duty cycle of the switches in phase
/// with the first one, else from the first source, to the output voltage, from a thousandth to 0.45 of
/// the switching frequency (without one from 10 Hz to 1 MHz). With thyristors as the only switches: from their
/// common firing angle to the current of the load at the cathode of the first one.
pub fn new_frequency_analysis(schematic: &Schematic) -> FrequencyAnalysis {
    let c = crate::new_controller(schematic, crate::ControllerTemplate::Pi);
    let thyristors = only_thyristors(schematic);
    let mut gates = c.outputs[0].gates.clone();
    let mut output = c.inputs[0].signal.clone();
    if let Some((names, load)) = &thyristors {
        gates = names.clone();
        output = load.clone().unwrap_or(output);
    }
    let f_sw = (schematic.symbols.iter())
        .find(|s| gates.contains(&s.name))
        .and_then(|s| match &s.data {
            SymbolData::Switch { gate, .. }
            | SymbolData::Mosfet { gate, .. }
            | SymbolData::Igbt { gate, .. } => Some(gate.f_sw),
            SymbolData::Thyristor { firing, .. } => Some(firing.f_line),
            _ => None,
        })
        .filter(|f| f.is_finite() && *f > 0.0);
    let source = (schematic.symbols.iter())
        .find(|s| {
            matches!(
                s.data,
                SymbolData::VoltageSource { .. } | SymbolData::CurrentSource { .. }
            )
        })
        .map_or_else(|| "V1".to_string(), |s| s.name.clone());
    let (f_min, f_max) = f_sw.map_or((10.0, 1e6), |f| (1e-3 * f, 0.45 * f));
    FrequencyAnalysis {
        f_min,
        f_max,
        points: default_points(),
        quantity: FrequencyQuantity::Response {
            input: match gates.is_empty() {
                true => SmallSignal::Source { symbol: source },
                false if thyristors.is_some() => SmallSignal::Phase {
                    gates,
                    sampling: PwmSampling::default(),
                },
                false => SmallSignal::Duty {
                    gates,
                    sampling: PwmSampling::default(),
                },
            },
            outputs: vec![output],
        },
    }
}

/// [`new_frequency_analysis`] for a loop gain of `controller`: it ends at 0.45 of the sampling frequency if
/// that is lower.
pub fn new_loop_frequencies(
    schematic: &Schematic,
    controller: &CircuitController,
) -> FrequencyAnalysis {
    let mut a = new_frequency_analysis(schematic);
    if let Some(t) = controller.t_sample.filter(|t| *t > 0.0) {
        a.f_max = a.f_max.min(0.45 / t);
        a.f_min = a.f_min.min(1e-2 * a.f_max);
    }
    a
}

/// Names of the thyristors, and the current of the element at the cathode of the first one; `None` without
/// thyristors or with another switch that has a gate.
fn only_thyristors(schematic: &Schematic) -> Option<(Vec<String>, Option<String>)> {
    let mut names = Vec::new();
    let mut first = None;
    for (k, s) in schematic.symbols.iter().enumerate() {
        match &s.data {
            SymbolData::Thyristor { .. } => {
                first = first.or(Some(k));
                names.push(s.name.clone());
            }
            SymbolData::Switch { .. } | SymbolData::Mosfet { .. } | SymbolData::Igbt { .. } => {
                return None
            }
            _ => {}
        }
    }
    let pins = schematic.nets().pins;
    // Pins: anode, cathode.
    let cathode = *pins[first?].get(1)?;
    let load = |k: usize| {
        let s = &schematic.symbols[k];
        let passive = matches!(
            s.data,
            SymbolData::Inductor { .. } | SymbolData::Resistor { .. }
        );
        passive && !s.name.is_empty() && pins[k].contains(&cathode)
    };
    let load = (0..pins.len()).find(|k| load(*k));
    Some((
        names,
        load.map(|k| format!("i({})", schematic.symbols[k].name)),
    ))
}
