//! Closer look at a switching edge with real devices: maps datasheet records
//! ([`DetailedMosfet`]) and the run of a circuit with ideal switches to the detailed transient of
//! `jouleon-core` ([`jouleon_core::circuit::detailed`]).
//!
//! - [`gate_edges`] lists the edges of a run, [`nearest_edge`] finds the one a user points at.
//! - [`look_closer`] calculates a short window around such an edge with the real devices.
//! - [`DoublePulseSetup`] is the double-pulse test of a device, without a circuit.
//!
//! Nothing is calculated here except the choice of the window.

use jouleon_core::circuit::detailed::{
    DetailWindow, DetailedResult, DiodeModel, DoublePulse, DoublePulseResult, Freewheel, GateDrive,
    Package, WindowDevice, WindowDeviceKind,
};
use jouleon_core::circuit::{Circuit, Control, ElementKind, NodeId, Progress, SwitchingResult};
use jouleon_core::{Error, Result};
use jouleon_library::DetailedMosfet;
use serde::{Deserialize, Serialize};

/// Corner width of a drawn diode in V (numerical).
const DIODE_CORNER: f64 = 0.05;

/// Smallest slope resistance of a drawn diode in Ω: an ideal one (0 Ω) has no detailed model.
const DIODE_R_MIN: f64 = 1e-3;

/// Edges closer than this in s happen at one instant of the ideal run.
const SAME_INSTANT: f64 = 1e-12;

/// Negative voltage in V that a switch may hold in the ideal run without a note: more than the
/// forward voltage of any body diode.
const REVERSE_LIMIT: f64 = 6.0;

/// First window of a double-pulse edge in s; it grows until the edge finishes.
const FIRST_WINDOW: f64 = 400e-9;

fn above_rating(name: &str, peak: f64, max: f64) -> String {
    format!("{name}: the peak voltage of {peak:.0} V is above the rating of {max:.0} V")
}

fn bad(m: String) -> Error {
    Error::InvalidParameter(m)
}

/// Edge of a controlled switch in a run with ideal switches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateEdge {
    /// Time in s.
    pub t: f64,
    /// Name of the switch.
    pub element: String,
    /// `true`: turned on.
    pub on: bool,
    /// Commutated current in A (`SwitchingEvent::current`).
    pub current: f64,
}

/// The edges of the MOSFETs (switches) of `c` in `run`, in time order. Diodes and IGBTs are left
/// out: a detail window has no IGBTs.
pub fn gate_edges(c: &Circuit, run: &SwitchingResult) -> Vec<GateEdge> {
    run.events
        .iter()
        .filter_map(|e| {
            let el = c.elements.get(e.element)?;
            matches!(el.kind, ElementKind::Switch { .. }).then(|| GateEdge {
                t: e.t,
                element: el.name.clone(),
                on: e.on,
                current: e.current,
            })
        })
        .collect()
}

/// The edge of `edges` closest to `t` (s); of `element` only, if given.
pub fn nearest_edge<'a>(
    edges: &'a [GateEdge],
    t: f64,
    element: Option<&str>,
) -> Option<&'a GateEdge> {
    edges
        .iter()
        .filter(|e| element.is_none_or(|n| e.element == n))
        .min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs()))
}

/// Real device of one switch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceChoice {
    /// Name of the switch in the circuit.
    pub element: String,
    /// Its datasheet values.
    pub device: DetailedMosfet,
}

fn default_before() -> f64 {
    150e-9
}

fn default_after() -> f64 {
    400e-9
}

fn default_t_j() -> f64 {
    25.0
}

/// Settings of [`look_closer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetailSettings {
    /// Time of the edge in s ([`GateEdge::t`]).
    pub t_edge: f64,
    /// Window before the edge in s (> 0): the devices settle in it from the ideal on-state
    /// voltages to their own.
    #[serde(default = "default_before")]
    pub t_before: f64,
    /// Window after the edge in s (> 0), counted from the end of `t_dead`.
    #[serde(default = "default_after")]
    pub t_after: f64,
    /// Extra delay of every turn-on in s (≥ 0). A bridge drawn without dead time needs one: real
    /// devices would short the bus.
    #[serde(default)]
    pub t_dead: f64,
    /// Junction temperature of all devices in °C.
    #[serde(default = "default_t_j")]
    pub t_j: f64,
    /// Stray inductance of the circuit in the drain lead of every MOSFET in H (≥ 0), added to its
    /// package. Enter half of the commutation loop of a half bridge with two MOSFETs, all of it
    /// for a MOSFET with a drawn diode, which gets none. It is entered here and not drawn, because an ideal switch that interrupts
    /// the current of an inductor gives a voltage without a limit in the ideal run.
    #[serde(default)]
    pub l_stray: f64,
    /// Gate drive of every MOSFET.
    pub drive: GateDrive,
    /// Datasheet values of every MOSFET that `devices` does not name.
    pub device: DetailedMosfet,
    /// MOSFETs with values of their own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceChoice>,
}

/// Figures of one device over the whole window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceFigures {
    /// Name of the switch or diode.
    pub element: String,
    /// Heat in the chip over the window in J.
    pub heat: f64,
    /// Largest drain-source (diode: reverse) voltage in V; the signed maximum, below 0 for a
    /// device that conducts in reverse over the whole window.
    pub v_ds_peak: f64,
    /// Largest drain current in A (diode: against its forward direction); the signed maximum as
    /// in `v_ds_peak`.
    pub i_d_peak: f64,
    /// Largest gate-source voltage in V; `None` for a diode.
    pub v_gs_peak: Option<f64>,
    /// Voltage rating in V; `None` for a diode.
    pub v_ds_max: Option<f64>,
}

/// Result of [`look_closer`].
#[derive(Debug, Clone, PartialEq)]
pub struct DetailView {
    /// The window that was calculated.
    pub window: DetailWindow,
    /// Waveforms with the times of the ideal run.
    pub result: DetailedResult,
    /// Figures per device, in the order of the waveforms.
    pub devices: Vec<DeviceFigures>,
    /// What to know about the result.
    pub notes: Vec<String>,
}

/// The window of `s` in `run`, the ideal run of `c`. It is cut at the ends of the run.
///
/// A drawn diode that is not the body diode of a MOSFET keeps its drawn threshold voltage and
/// slope resistance (at least 1 mΩ) and has neither a capacitance nor a recovery.
///
/// Errors ([`Error::InvalidParameter`]): settings out of range, an edge outside the run, a
/// device for a switch that does not exist, invalid datasheet values.
pub fn detail_window(
    c: &Circuit,
    run: &SwitchingResult,
    s: &DetailSettings,
) -> Result<DetailWindow> {
    for (name, t) in [("t_before", s.t_before), ("t_after", s.t_after)] {
        if !(t.is_finite() && t > 0.0) {
            return Err(bad(format!("{name} must be finite and > 0 s, got {t}")));
        }
    }
    let (first, last) = match (run.times.first(), run.times.last()) {
        (Some(a), Some(b)) => (*a, *b),
        _ => return Err(bad("the ideal run has no points".into())),
    };
    if !(s.t_edge >= first && s.t_edge <= last) {
        return Err(bad(format!(
            "t_edge = {} s is outside the run, {first} to {last} s",
            s.t_edge
        )));
    }
    let devices = window_devices(c, s.t_j, s.l_stray, &s.drive, Some(&s.device), &s.devices)?;
    Ok(DetailWindow {
        t_start: (s.t_edge - s.t_before).max(first),
        // Every turn-on comes later by t_dead.
        t_stop: (s.t_edge + s.t_dead + s.t_after).min(last),
        t_dead: s.t_dead,
        devices,
    })
}

/// Real device models of all switches and diodes of `c` for a detail window: MOSFETs with the
/// datasheet values of `own`, or `device` where it does not name them, at the junction temperature
/// `t_j` (°C), with `l_stray` (H) in the drain lead; drawn diodes as in [`detail_window`]. IGBTs and
/// their diodes `<name>.diode` are left out.
///
/// Errors ([`Error::InvalidParameter`]): a value out of range, a device for a switch that does not
/// exist, invalid datasheet values.
pub(crate) fn window_devices(
    c: &Circuit,
    t_j: f64,
    l_stray: f64,
    drive: &GateDrive,
    device: Option<&DetailedMosfet>,
    own: &[DeviceChoice],
) -> Result<Vec<WindowDevice>> {
    if !(l_stray.is_finite() && l_stray >= 0.0) {
        return Err(bad(format!(
            "l_stray must be finite and >= 0 H, got {l_stray}"
        )));
    }
    drive.validate()?;
    let is_switch = |name: &str| {
        c.elements
            .iter()
            .any(|e| e.name == name && matches!(e.kind, ElementKind::Switch { .. }))
    };
    if let Some(d) = own.iter().find(|d| !is_switch(&d.element)) {
        return Err(bad(format!(
            "the circuit has no MOSFET called {}",
            d.element
        )));
    }
    // The body diode follows its MOSFET, antiparallel, with the name `<name>.body`.
    let body_of = |name: &str| {
        let body = format!("{name}.body");
        let found = c
            .elements
            .iter()
            .any(|e| e.name == body && matches!(e.kind, ElementKind::Diode { .. }));
        found.then_some(body)
    };
    let mut devices = Vec::new();
    for e in &c.elements {
        let kind = match e.kind {
            ElementKind::Switch { .. } => {
                let d = own
                    .iter()
                    .find(|d| d.element == e.name)
                    .map(|d| &d.device)
                    .or(device)
                    .ok_or_else(|| bad(format!("no datasheet values for the MOSFET {}", e.name)))?;
                WindowDeviceKind::Mosfet {
                    body: body_of(&e.name),
                    model: Box::new(d.model()?),
                    package: Package {
                        l_d: d.package.l_d + l_stray,
                        ..d.package
                    },
                    drive: *drive,
                }
            }
            ElementKind::Diode { r_on, v_f0, .. } => {
                let is_igbt = |name: &str| {
                    c.elements
                        .iter()
                        .any(|x| x.name == name && matches!(x.kind, ElementKind::Igbt { .. }))
                };
                if e.name.strip_suffix(".body").is_some_and(is_switch)
                    || e.name.strip_suffix(".diode").is_some_and(is_igbt)
                {
                    continue;
                }
                WindowDeviceKind::Diode(DiodeModel {
                    v_f0,
                    v_f0_tc: 0.0,
                    r_f: r_on.max(DIODE_R_MIN),
                    r_f_tc: 0.0,
                    v_smooth: DIODE_CORNER,
                    c_j: None,
                    recovery: None,
                })
            }
            _ => continue,
        };
        devices.push(WindowDevice {
            element: e.name.clone(),
            t_j,
            kind,
        });
    }
    Ok(devices)
}

/// Switches that are off and hold a negative voltage somewhere in the window of the ideal run.
fn blocks_in_reverse<'a>(
    c: &'a Circuit,
    run: &SwitchingResult,
    w: &DetailWindow,
) -> impl Iterator<Item = &'a str> {
    let v = |n: NodeId, k: usize| n.0.checked_sub(1).map_or(0.0, |j| run.node_voltages[j][k]);
    let inside: Vec<_> = (0..run.times.len())
        .filter(|&k| run.times[k] >= w.t_start && run.times[k] <= w.t_stop)
        .collect();
    let blocks = move |j: usize| {
        let e = &c.elements[j];
        matches!(e.kind, ElementKind::Switch { .. })
            && inside
                .iter()
                .any(|&k| !run.on_states[j][k] && v(e.a, k) - v(e.b, k) < -REVERSE_LIMIT)
    };
    let blocking: Vec<_> = (0..c.elements.len()).filter(|&j| blocks(j)).collect();
    blocking.into_iter().map(|j| c.elements[j].name.as_str())
}

/// Calculates the window of `s` with the real devices. `observer` gets the progress and may stop
/// the run ([`Error::Cancelled`]).
///
/// Errors: those of [`detail_window`] and [`DetailWindow::run`], e.g. a circuit with IGBTs or
/// transformers ([`Error::Unsupported`]).
pub fn look_closer(
    c: &Circuit,
    run: &SwitchingResult,
    s: &DetailSettings,
    observer: &mut dyn FnMut(Progress) -> Control,
) -> Result<DetailView> {
    let window = detail_window(c, run, s)?;
    let result = window.run_observed(c, run, observer)?;
    let peak = |y: &[f64]| y.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut devices = Vec::with_capacity(result.devices.len());
    let mut notes = Vec::new();
    for (t, w) in result.devices.iter().zip(&window.devices) {
        let mosfet = matches!(w.kind, WindowDeviceKind::Mosfet { .. });
        let v_ds_max = mosfet.then(|| {
            s.devices
                .iter()
                .find(|d| d.element == t.name)
                .map_or(s.device.v_ds_max, |d| d.device.v_ds_max)
        });
        let f = DeviceFigures {
            element: t.name.clone(),
            heat: t.e_heat.last().copied().unwrap_or(0.0),
            v_ds_peak: peak(&t.v_ds),
            i_d_peak: peak(&t.i_d),
            v_gs_peak: mosfet.then(|| peak(&t.v_gs)),
            v_ds_max,
        };
        if let Some(max) = f.v_ds_max.filter(|m| f.v_ds_peak > *m) {
            notes.push(above_rating(&f.element, f.v_ds_peak, max));
        }
        devices.push(f);
    }
    if s.t_dead == 0.0 {
        let edges = gate_edges(c, run);
        let inside = |t: f64| t >= window.t_start && t <= window.t_stop;
        let pair = edges.iter().filter(|e| !e.on && inside(e.t)).find_map(|a| {
            let b = edges
                .iter()
                .find(|b| b.on && b.element != a.element && (a.t - b.t).abs() <= SAME_INSTANT)?;
            Some((a, b))
        });
        if let Some((a, b)) = pair {
            notes.push(format!(
                "{} turns on at the instant at which {} turns off: without a dead time real \
                 devices may short the bus",
                b.element, a.element
            ));
        }
    }
    if window.t_stop < s.t_edge + s.t_dead + s.t_after {
        notes.push(format!(
            "the run ends {:.3e} s after the edge: the window is shorter than asked for",
            window.t_stop - s.t_edge
        ));
    }
    let ideal: Vec<_> = window
        .devices
        .iter()
        .filter(|d| matches!(d.kind, WindowDeviceKind::Diode(_)))
        .map(|d| d.element.as_str())
        .collect();
    if !ideal.is_empty() {
        notes.push(format!(
            "{}: a drawn diode has no capacitance and no reverse recovery here; a real one makes \
             the turn-on loss larger",
            ideal.join(", ")
        ));
    }
    for name in blocks_in_reverse(c, run, &window) {
        notes.push(format!(
            "{name}: blocks a negative voltage in the ideal run; a real MOSFET conducts in reverse \
             there"
        ));
    }
    let drawn = c
        .elements
        .iter()
        .any(|e| matches!(e.kind, ElementKind::Inductor { l, .. } if l <= 1e-6));
    if !drawn && s.l_stray == 0.0 {
        notes.push(
            "no stray inductance is given: overshoot and ringing come from the packages alone; \
             enter the inductance of the commutation loop for real values"
                .into(),
        );
    }
    Ok(DetailView {
        window,
        result,
        devices,
        notes,
    })
}

/// Double-pulse test of a half bridge with datasheet records.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DoublePulseSetup {
    /// Bus voltage in V (> 0).
    pub v_bus: f64,
    /// Load current in A (> 0).
    pub i_load: f64,
    /// Junction temperature of both devices in °C.
    #[serde(default = "default_t_j")]
    pub t_j: f64,
    /// Tested device.
    pub device: DetailedMosfet,
    /// Device that carries the load current meanwhile; `None`: the same as `device`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freewheel: Option<DetailedMosfet>,
    /// Gate drive of both devices.
    pub drive: GateDrive,
    /// Stray inductance of the commutation loop without the packages in H (> 0).
    pub l_loop: f64,
    /// Resistance of the commutation loop in Ω (≥ 0).
    #[serde(default)]
    pub r_loop: f64,
    /// Parallel capacitance of the load inductor in F (≥ 0).
    #[serde(default)]
    pub c_load: f64,
}

impl DoublePulseSetup {
    /// The test of `jouleon-core`.
    ///
    /// Errors ([`Error::InvalidParameter`]): invalid datasheet values or settings.
    pub fn test(&self) -> Result<DoublePulse> {
        let other = self.freewheel.as_ref().unwrap_or(&self.device);
        let test = DoublePulse {
            v_bus: self.v_bus,
            i_load: self.i_load,
            t_j: self.t_j,
            dut: self.device.model()?,
            package: self.device.package,
            drive: self.drive,
            freewheel: Freewheel::Mosfet {
                model: Box::new(other.model()?),
                package: other.package,
                drive: self.drive,
            },
            l_loop: self.l_loop,
            r_loop: self.r_loop,
            c_load: self.c_load,
            t_window: FIRST_WINDOW,
            rel_tol: 1e-4,
        };
        test.validate()?;
        self.drive.validate()?;
        Ok(test)
    }

    /// Runs the test; the window grows until both edges finish ([`DoublePulse::run_to_end`]).
    pub fn run(&self) -> Result<DoublePulseResult> {
        self.test()?.run_to_end()
    }

    /// What to know about the result `r` of [`Self::run`]: a voltage above the rating, a
    /// parasitic turn-on.
    ///
    /// Errors: invalid datasheet values.
    pub fn notes(&self, r: &DoublePulseResult) -> Result<Vec<String>> {
        let other = self.freewheel.as_ref().unwrap_or(&self.device);
        let mut notes = Vec::new();
        for (name, peak, max) in [
            ("tested MOSFET", r.off.v_ds_peak, self.device.v_ds_max),
            ("other MOSFET", r.freewheel_v_peak, other.v_ds_max),
        ] {
            if peak > max {
                notes.push(above_rating(name, peak, max));
            }
        }
        let v_th = other.model()?.threshold_voltage(self.v_bus, self.t_j);
        if let Some(v_gs) = r.freewheel_v_gs_peak.filter(|v| *v > v_th) {
            notes.push(format!(
                "other MOSFET: its gate voltage rises to {v_gs:.1} V at the turn-on, above the \
                 threshold voltage of {v_th:.1} V: parasitic turn-on"
            ));
        }
        Ok(notes)
    }
}
