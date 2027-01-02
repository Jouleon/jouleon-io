//! Schematic file format (`*.jsch.json`, own `format_version` 1) and netlist extraction for
//! the graphical schematic editor.
//!
//! A [`Schematic`] holds symbols on an integer grid, orthogonal wires and junction dots.
//! [`Schematic::to_circuit`] extracts the nets and returns the
//! [`jouleon_core::circuit::Circuit`] of the transient solver; [`Schematic::validate`] lists
//! every problem at once, each naming its symbol, for the editor to show at the symbol.
//! [`Schematic::from_circuit`] / [`Schematic::from_spice`] place an existing netlist on the
//! grid automatically, and [`write_spice`] writes a netlist that [`crate::spice::parse`] reads
//! back. This module stores and converts data only; it holds no physics.
//!
//! # Coordinates
//!
//! Every coordinate is an integer in **grid units**: x to the right, y downwards (screen
//! convention). The grid pitch is purely visual: the editor chooses how many pixels a grid
//! unit has; nothing electrical depends on it. Pin positions come from the single table
//! [`pin_offsets`] and the transform [`transform`] (mirror, then clockwise rotation), so the
//! app draws pins from Rust data and never keeps its own geometry.
//!
//! # JSON
//!
//! ```json
//! {
//!   "format_version": 1,
//!   "title": "RC",
//!   "symbols": [
//!     { "name": "V1", "kind": "voltage_source",
//!       "params": { "waveform": { "Dc": { "value": 10.0 } } },
//!       "position": { "x": 0, "y": 4 }, "rotation": 0, "mirror": false },
//!     { "name": "R1", "kind": "resistor", "params": { "r": 1000.0 },
//!       "position": { "x": 2, "y": 0 }, "rotation": 90 },
//!     { "kind": "ground", "position": { "x": 0, "y": 6 } },
//!     { "kind": "net_label", "params": { "net": "out" }, "position": { "x": 4, "y": 0 } }
//!   ],
//!   "wires": [ { "points": [ { "x": 0, "y": 2 }, { "x": 0, "y": 0 } ] } ],
//!   "junctions": []
//! }
//! ```
//!
//! `kind` and `params` are given by [`SymbolData`]; every parameter is SI (Ω, F, H, V, A, s,
//! Hz) and the waveforms and PWM gates are the core's serialised [`Waveform`] and [`Pwm`].
//! `rotation` (default 0), `mirror` (default false), `name` (default empty), `wires` and
//! `junctions` (default empty) may be left out. Unknown fields are ignored (forward
//! compatibility); a newer `format_version` is rejected.
//!
//! # Connectivity
//!
//! - All segments of one wire are one net.
//! - A wire vertex (end or corner), a pin or a junction dot connects everything that lies on
//!   it: pins at that point, and wires whose segments pass through it (a T-joint connects).
//! - Two wires that only cross (no vertex of either at the crossing) are **not** connected,
//!   unless a junction dot sits at the crossing.
//! - Pins at the same point are connected; a pin on a wire (end or interior) is connected.
//! - Net labels with the same name (exact, case-sensitive) are one net; the label names it.
//!   A label named `0` or `gnd` (any case) is ground, like a ground symbol.
//! - Ground symbols are node 0. Other nets with element pins are numbered in order of first
//!   appearance, symbol by symbol, pin `a` before pin `b` (the order of [`crate::spice::parse`]);
//!   unlabelled nets are called `n1`, `n2`, … (skipping label names).
//!
//! # Thermal network
//!
//! Thermal symbols ([`SymbolKind::is_thermal`]) are connected in the same way, on nets of their own: a
//! net with pins of the circuit and of a thermal symbol is an error, and so is a ground symbol on a
//! thermal net. Every thermal net needs a path through thermal resistances to the ambient symbol or a
//! fixed temperature. [`SymbolData::DeviceHeat`] says which net a semiconductor of the circuit heats.
//! A schematic may hold a thermal network alone. The result is [`SchematicNetlist::thermal`]; the
//! project run solves it together with the losses ([`crate::simulate_circuit_project`]).
//!
//! # Elements
//!
//! Symbols become elements in symbol order, with the symbol name as element name. A MOSFET
//! adds its body diode `"{name}.body"` and an IGBT its diode `"{name}.diode"` right after it
//! (as `Circuit::mosfet` / `Circuit::igbt`, the diode's off-state resistance is the switch's
//! `r_off`). A MOSFET marked as synchronous rectifier becomes an ideal diode source → drain
//! instead of a switch ([`SymbolData::Mosfet`]). A transformer symbol `T1` becomes the winding elements `T1`, `T1.2` (, `T1.3`)
//! (`Circuit::transformer`). A winding circuit that is connected to the rest only through a
//! transformer (an isolated secondary) needs no ground of its own: the core references it
//! (module `jouleon_core::circuit::transformer`).

mod geometry;
mod netlist;
mod params;
mod place;
mod reactive;
mod spice_out;
pub mod templates;
mod thermal;

use jouleon_core::circuit::{
    Circuit, Element, ElementKind, NodeId, OpAmpModel, Pwm, TransformerCore, TransformerWinding,
    Waveform,
};
use jouleon_core::emc::{ArtificialNetwork, CommonModeChoke, NetworkPort, PermeabilityPoint};
use jouleon_core::losses::ResistorParams;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use geometry::{pin_offsets, transform, transformer_pin_offsets, PinDef, Rotation, SymbolKind};
pub use params::{
    parasitic_parameter, parasitic_parameter_unit, parasitic_parameters, set_parasitic_parameter,
    set_symbol_parameter, symbol_parameter, symbol_parameter_unit, symbol_parameters,
};
pub use reactive::{inductor_from_core, CapacitorBias, CoreInductor, Saturation};
pub use spice_out::write_spice;
pub use thermal::{DeviceMount, HeatEntry, ThermalLink, ThermalNetlist, ThermalPlace};

use crate::spice::SpiceError;

/// Current schematic file format version (independent of the project [`crate::FORMAT_VERSION`]).
pub const SCHEMATIC_FORMAT_VERSION: u32 = 1;

/// File name extension of a schematic file, without the leading dot.
pub const SCHEMATIC_EXTENSION: &str = "jsch.json";

/// A point on the schematic grid, in grid units (x to the right, y downwards).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct GridPoint {
    /// x in grid units.
    pub x: i32,
    /// y in grid units (positive is downwards).
    pub y: i32,
}

impl GridPoint {
    /// The point (`x`, `y`) in grid units.
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    fn add(self, o: GridPoint) -> GridPoint {
        GridPoint::new(self.x.saturating_add(o.x), self.y.saturating_add(o.y))
    }
}

impl std::fmt::Display for GridPoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "({}, {})", self.x, self.y)
    }
}

/// Antiparallel diode of a MOSFET (body diode) or IGBT: on v_F = `v_f0` + `r_on`·i. Its
/// off-state resistance is the `r_off` of the switch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AntiparallelDiode {
    /// On-state slope resistance in Ω (finite, ≥ 0; 0 is ideal).
    pub r_on: f64,
    /// Forward threshold voltage in V (finite, ≥ 0).
    pub v_f0: f64,
}

/// One winding of a transformer symbol ([`SymbolData::Transformer`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SymbolWinding {
    /// Turns N_k (finite, > 0).
    pub turns: f64,
    /// Winding resistance in Ω (finite, ≥ 0; default 0).
    #[serde(default)]
    pub r: f64,
    /// Leakage inductance in H (finite, > 0).
    pub l_leak: f64,
    /// Initial winding current (A, from the dotted pin `a_k` into the winding; default 0).
    #[serde(default)]
    pub i0: f64,
}

/// Values of a common-mode choke ([`SymbolData::CmChoke`]), see
/// [`jouleon_core::emc::CommonModeChoke`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChokeData {
    /// Magnetizing inductance L_m at low frequency in H (finite, > 0), referred to one winding.
    /// The common-mode inductance of a datasheet (one winding, the other one open) is
    /// L_m + `l_leak`.
    pub l_m: f64,
    /// Leakage inductance of each winding in H (finite, > 0): half the inductance of both windings
    /// in series opposition.
    pub l_leak: f64,
    /// Resistance of each winding in Ω (finite, ≥ 0).
    pub r: f64,
    /// Permeability of the core over the frequency; its first µ' belongs to `l_m`. Empty: constant
    /// and without loss.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permeability: Vec<PermeabilityPoint>,
    /// Core for the flux density; `None`: not calculated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<ChokeCore>,
}

impl ChokeData {
    /// The choke of `jouleon-core` with the winding capacitance `c_par` in F.
    pub fn choke(&self, c_par: f64) -> CommonModeChoke {
        CommonModeChoke {
            l_m: self.l_m,
            l_leak: self.l_leak,
            r: self.r,
            c_par,
            permeability: self.permeability.clone(),
        }
    }
}

/// Core of a common-mode choke.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ChokeCore {
    /// Turns of each winding (≥ 1).
    pub turns: u32,
    /// Effective cross-section in m² (finite, > 0).
    pub a_e: f64,
    /// Saturation flux density in T (finite, > 0) at the operating temperature of the core.
    pub b_sat: f64,
}

/// Kind and SI parameters of a symbol. Serialised as `"kind": "<snake_case>"` plus
/// `"params": { … }` (no `params` for ground and probe). Ranges as in
/// [`jouleon_core::circuit::ElementKind`], checked by [`Schematic::validate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "params", rename_all = "snake_case")]
pub enum SymbolData {
    /// Resistor `r` in Ω (finite, > 0). With a symbol for its heat ([`Self::DeviceHeat`]) its losses heat a
    /// thermal net, and its resistance follows the temperature there:
    /// R(T) = r·(1 + tc·(T − t_ref)) ([`jouleon_core::losses::ResistorParams`]). Without one, and in the EMC
    /// analysis, it is `r`. The frequency response uses R(T) of the operating point.
    Resistor {
        /// Resistance in Ω, at `t_ref`.
        r: f64,
        /// Temperature coefficient of the resistance in 1/K (finite; since project format version 24);
        /// default 0, a constant resistance.
        #[serde(default, skip_serializing_if = "is_zero")]
        tc: f64,
        /// Temperature in °C at which the resistance is `r` (finite, above −273.15; since project format
        /// version 24); default 25.
        #[serde(default = "t_ref_default", skip_serializing_if = "is_t_ref_default")]
        t_ref: f64,
    },
    /// Capacitor `c` in F (finite, > 0), initial voltage `v0` = v_a − v_b in V (default 0).
    Capacitor {
        /// Capacitance in F.
        c: f64,
        /// Initial voltage in V.
        #[serde(default)]
        v0: f64,
        /// Dependence of the capacitance on the voltage, `None` (or absent) for a constant one (since
        /// project format version 20).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bias: Option<CapacitorBias>,
    },
    /// Inductor `l` in H (finite, > 0), initial current `i0` a → b in A (default 0).
    Inductor {
        /// Inductance in H.
        l: f64,
        /// Initial current in A.
        #[serde(default)]
        i0: f64,
        /// Saturation of the core, `None` (or absent) for a constant inductance (since project format
        /// version 20).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        saturation: Option<Saturation>,
    },
    /// Voltage source v_plus − v_minus = waveform(t) in V.
    VoltageSource {
        /// Source value over time (V).
        waveform: Waveform,
    },
    /// Current source: waveform(t) in A flows from `a` through the source into `b`.
    CurrentSource {
        /// Source value over time (A).
        waveform: Waveform,
    },
    /// Controlled switch from `a` to `b`: `r_on`, `r_off` in Ω, on while `gate` is high.
    Switch {
        /// On-state resistance in Ω (finite, ≥ 0).
        r_on: f64,
        /// Off-state resistance in Ω (finite, > r_on).
        r_off: f64,
        /// Gate signal.
        gate: Pwm,
    },
    /// Diode, anode `a`, cathode `b`: `r_on`, `r_off` in Ω, `v_f0` in V.
    Diode {
        /// On-state slope resistance in Ω (finite, ≥ 0).
        r_on: f64,
        /// Off-state resistance in Ω (finite, > r_on).
        r_off: f64,
        /// Forward threshold voltage in V (finite, ≥ 0).
        v_f0: f64,
    },
    /// Thyristor, anode `a`, cathode `b` (since project format version 21, jouleon/jouleon#426): `r_on`,
    /// `r_off` in Ω, `v_t0` in V, `t_q` in s and the firing pulses. It conducts from a pulse with forward
    /// voltage until its current ends.
    Thyristor {
        /// On-state slope resistance r_T in Ω (finite, ≥ 0).
        r_on: f64,
        /// Off-state resistance in Ω (finite, > r_on).
        r_off: f64,
        /// On-state threshold voltage V_T0 in V (finite, ≥ 0).
        v_t0: f64,
        /// Turn-off time t_q in s (finite, ≥ 0); 0: not known, then nothing checks it.
        #[serde(default)]
        t_q: f64,
        /// Firing pulses.
        firing: Firing,
    },
    /// MOSFET drain → source: channel as a switch (`r_on`, `r_off` in Ω, `gate`) plus an
    /// optional body diode `"{name}.body"` (anode = source).
    ///
    /// With `synchronous_rectifier` the channel is driven as an ideal synchronous rectifier
    /// instead of by `gate`: it conducts whenever current flows from source to drain, so it
    /// becomes the ideal diode `ElementKind::Diode` source → drain (anode = source) with
    /// `r_on`, `r_off` and V_F0 = 0 V, the way the resonant converter templates model their
    /// receiving bridge (`jouleon_core::circuit::templates`). `gate` is kept but not used.
    Mosfet {
        /// Channel on-state resistance R_DS(on) in Ω (finite, ≥ 0).
        r_on: f64,
        /// Off-state resistance in Ω (finite, > r_on), also of the body diode.
        r_off: f64,
        /// Gate signal (not used with `synchronous_rectifier`).
        gate: Pwm,
        /// Body diode, `None` (or absent) for none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body_diode: Option<AntiparallelDiode>,
        /// Ideal synchronous rectification (see the variant docs); `false` (or absent) for a
        /// gate-driven channel.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        synchronous_rectifier: bool,
    },
    /// IGBT collector → emitter (`ElementKind::Igbt`: `v_ce0` in V, `r_on`, `r_off` in Ω,
    /// `gate`) plus an optional antiparallel diode `"{name}.diode"` (anode = emitter).
    Igbt {
        /// On-state slope resistance in Ω (finite, ≥ 0).
        r_on: f64,
        /// Off-state resistance in Ω (finite, > r_on), also of the diode.
        r_off: f64,
        /// On-state threshold voltage V_CE0 in V (finite, ≥ 0).
        v_ce0: f64,
        /// Gate signal.
        gate: Pwm,
        /// Antiparallel diode, `None` (or absent) for none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diode: Option<AntiparallelDiode>,
    },
    /// Transformer with 2, 3 or 4 `windings` (pins `a_k`, `b_k` per winding, `a_k` dotted) and
    /// magnetizing inductance `l_m` in H referred to winding 1; optional `core` data for the
    /// core loss. Becomes `Circuit::transformer`: the element `name` (winding 1) and
    /// `"{name}.2"`, `"{name}.3"`, `"{name}.4"`.
    ///
    /// ```json
    /// { "name": "T1", "kind": "transformer",
    ///   "params": { "l_m": 1e-3,
    ///               "windings": [ { "turns": 20, "r": 0.05, "l_leak": 2e-6 },
    ///                             { "turns": 5, "r": 0.01, "l_leak": 1e-7, "i0": 0 } ] },
    ///   "position": { "x": 0, "y": 0 } }
    /// ```
    Transformer {
        /// Magnetizing inductance L_m in H (finite, > 0), referred to winding 1.
        l_m: f64,
        /// Windings in order (2, 3 or 4).
        windings: Vec<SymbolWinding>,
        /// Core data (Steinmetz parameters, A_e in m², V_e in m³), `None` (or absent) for
        /// none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        core: Option<TransformerCore>,
    },
    /// Voltage-controlled voltage source (`ElementKind::Vcvs`, SPICE `E`): v_plus − v_minus =
    /// `gain`·(v_ctrl_plus − v_ctrl_minus); no current flows into the control pins.
    Vcvs {
        /// Voltage gain in V/V (finite).
        gain: f64,
    },
    /// Voltage-controlled current source (`ElementKind::Vccs`, SPICE `G`): the current
    /// `gm`·(v_ctrl_plus − v_ctrl_minus) flows from `a` through the source into `b`; no
    /// current flows into the control pins.
    Vccs {
        /// Transconductance g_m in S (A/V, finite).
        gm: f64,
    },
    /// Operational amplifier, pins `out`, `ref`, `in_plus`, `in_minus`. No current flows into
    /// the inputs; it needs a feedback path from the output to the inputs.
    ///
    /// Without `model` (`"params": {}`) the ideal amplifier (`ElementKind::OpAmp`, nullor):
    /// the output against `ref` supplies whatever current makes v_in_plus = v_in_minus. With
    /// `model` the amplifier with finite open-loop gain, one pole and an output resistance
    /// (`Circuit::op_amp_single_pole`): it adds the elements `{name}.gm`, `{name}.r`,
    /// `{name}.c`, `{name}.buf` (and `{name}.ro` for r_out > 0) and the internal nodes
    /// `{name}.x` (and `{name}.o`).
    ///
    /// ```json
    /// { "name": "U1", "kind": "op_amp",
    ///   "params": { "model": { "a_ol": 1e5, "gbw": 1e6, "r_out": 0.0 } },
    ///   "position": { "x": 0, "y": 0 } }
    /// ```
    OpAmp {
        /// Open-loop gain A_OL (V/V), gain-bandwidth product GBW (Hz) and output resistance
        /// (Ω) of the single-pole model; `None` (or absent) for the ideal amplifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<OpAmpModel>,
    },
    /// Artificial network (line impedance stabilisation network, LISN) in both supply lines:
    /// pins `supply_1`, `supply_2` towards the supply, `out_1`, `out_2` towards the converter,
    /// `pe` the reference (ground plane, protective earth). Both lines have the same values.
    ///
    /// Line k adds the elements and the measuring node of
    /// [`ArtificialNetwork::add_to`](jouleon_core::emc::ArtificialNetwork::add_to) with the name
    /// `{name}.{k}`, e.g. the inductor `LISN1.1.L` and the node `LISN1.1.m`. The EMC analysis
    /// ([`crate::emc`]) reads the disturbance voltage at these nodes.
    ///
    /// ```json
    /// { "name": "LISN1", "kind": "lisn",
    ///   "params": { "l": 5e-5, "c_supply": 1e-6, "c_couple": 1e-7, "r_measure": 50,
    ///               "r_bleed": 1e6 },
    ///   "position": { "x": 0, "y": 0 } }
    /// ```
    Lisn(ArtificialNetwork),
    /// Common-mode choke, pins `a1`, `b1` (line 1), `a2`, `b2` (line 2), dots at `a1` and `a2`
    /// (since project format version 17). Becomes a transformer 1:1 with the elements `name`
    /// (line 1) and `"{name}.2"` (line 2) and a constant inductance; the permeability over the
    /// frequency and the winding capacitance act in the EMC analysis only.
    ///
    /// ```json
    /// { "name": "LCM1", "kind": "cm_choke",
    ///   "params": { "l_m": 1e-3, "l_leak": 5e-6, "r": 0.01 },
    ///   "position": { "x": 0, "y": 0 } }
    /// ```
    CmChoke(ChokeData),
    /// Ground (node 0).
    Ground,
    /// Net label naming the net under its pin.
    NetLabel {
        /// Net name, non-empty. `0` and `gnd` (any case) mean ground.
        net: String,
    },
    /// Voltage probe: reports the node under its pin as `name` in [`SchematicNetlist::probes`]. On a
    /// thermal net it reports the temperature.
    Probe,
    /// Thermal resistance between two thermal nets (since project format version 20). The thermal
    /// symbols form a network of their own (section "Thermal network" of the module docs).
    ThermalResistor {
        /// Thermal resistance in K/W (finite, > 0).
        r_th: f64,
    },
    /// Heat capacity of a thermal net, e.g. of a heat sink. Its second pin belongs to ambient or a fixed
    /// temperature; open, it counts as connected to ambient. It acts in runs with the temperature over
    /// time and in load profiles; the steady state does not depend on it.
    ThermalCapacitor {
        /// Heat capacity in J/K (finite, > 0).
        c_th: f64,
    },
    /// Constant heat flow into the thermal net at pin `t`, e.g. of a part without a loss calculation. It
    /// comes out of the net at pin `ref`; an open `ref` counts as connected to ambient.
    HeatSource {
        /// Heat flow in W (finite; negative: heat is taken away).
        p: f64,
    },
    /// Given temperature of a thermal net, e.g. of a cooling liquid.
    FixedTemperature {
        /// Temperature in °C (finite, above −273.15).
        t: f64,
    },
    /// Ambient temperature of the thermal setup of the project.
    ThermalAmbient,
    /// Place of a semiconductor or a resistor of the circuit in the thermal network: its losses heat this net,
    /// and the calculated temperature sets its on-state values and losses. A semiconductor needs a
    /// library part; the drawn network replaces its entry in the thermal setup. Of a resistor (since project
    /// format version 24) the net is its body, whatever `at` says: it needs no library part.
    ///
    /// ```json
    /// { "name": "TQ1", "kind": "device_heat", "params": { "device": "Q1", "at": "case" },
    ///   "position": { "x": 0, "y": 0 } }
    /// ```
    DeviceHeat {
        /// Name of the diode, MOSFET or IGBT symbol, or `<name>.diode` for the diode of an IGBT.
        device: String,
        /// Whether the net is the case (default) or the junction.
        #[serde(default)]
        at: HeatEntry,
    },
}

fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

fn t_ref_default() -> f64 {
    25.0
}

fn is_t_ref_default(x: &f64) -> bool {
    *x == t_ref_default()
}

impl SymbolData {
    /// A resistor of `r` in Ω whose resistance does not depend on its temperature.
    pub fn resistor(r: f64) -> Self {
        Self::Resistor {
            r,
            tc: 0.0,
            t_ref: t_ref_default(),
        }
    }

    /// The kind without parameters.
    pub fn kind(&self) -> SymbolKind {
        match self {
            SymbolData::Resistor { .. } => SymbolKind::Resistor,
            SymbolData::Capacitor { .. } => SymbolKind::Capacitor,
            SymbolData::Inductor { .. } => SymbolKind::Inductor,
            SymbolData::VoltageSource { .. } => SymbolKind::VoltageSource,
            SymbolData::CurrentSource { .. } => SymbolKind::CurrentSource,
            SymbolData::Switch { .. } => SymbolKind::Switch,
            SymbolData::Diode { .. } => SymbolKind::Diode,
            SymbolData::Thyristor { .. } => SymbolKind::Thyristor,
            SymbolData::Mosfet { .. } => SymbolKind::Mosfet,
            SymbolData::Igbt { .. } => SymbolKind::Igbt,
            SymbolData::Transformer { .. } => SymbolKind::Transformer,
            SymbolData::Vcvs { .. } => SymbolKind::Vcvs,
            SymbolData::Vccs { .. } => SymbolKind::Vccs,
            SymbolData::OpAmp { .. } => SymbolKind::OpAmp,
            SymbolData::Lisn(_) => SymbolKind::Lisn,
            SymbolData::CmChoke(_) => SymbolKind::CmChoke,
            SymbolData::Ground => SymbolKind::Ground,
            SymbolData::NetLabel { .. } => SymbolKind::NetLabel,
            SymbolData::Probe => SymbolKind::Probe,
            SymbolData::ThermalResistor { .. } => SymbolKind::ThermalResistor,
            SymbolData::ThermalCapacitor { .. } => SymbolKind::ThermalCapacitor,
            SymbolData::HeatSource { .. } => SymbolKind::HeatSource,
            SymbolData::FixedTemperature { .. } => SymbolKind::FixedTemperature,
            SymbolData::ThermalAmbient => SymbolKind::ThermalAmbient,
            SymbolData::DeviceHeat { .. } => SymbolKind::DeviceHeat,
        }
    }

    /// Pins of this symbol at rotation 0 without mirror ([`pin_offsets`], for a transformer
    /// [`transformer_pin_offsets`] of its winding count).
    pub fn pin_offsets(&self) -> &'static [PinDef] {
        match self {
            SymbolData::Transformer { windings, .. } => transformer_pin_offsets(windings.len()),
            d => pin_offsets(d.kind()),
        }
    }

    /// Adds the core elements of a symbol `name` with the node of each pin in `nodes` (in
    /// [`Self::pin_offsets`] order; missing pins are ground) to `circuit`: those of
    /// [`Self::elements_at`], and for an operational amplifier with a single-pole model and an
    /// artificial network the elements and internal nodes of the core's builders.
    ///
    /// # Errors
    ///
    /// The core's [`jouleon_core::Error::InvalidParameter`] for a single-pole model, an artificial
    /// network, a saturation or a voltage dependence out of range.
    pub fn add_to(
        &self,
        circuit: &mut Circuit,
        name: &str,
        nodes: &[NodeId],
    ) -> Result<(), jouleon_core::Error> {
        let node = |j: usize| nodes.get(j).copied().unwrap_or(NodeId::GROUND);
        if let SymbolData::OpAmp { model: Some(m) } = self {
            circuit.op_amp_single_pole(name, node(0), node(1), [node(2), node(3)], m)?;
        } else if let SymbolData::Lisn(an) = self {
            for k in 0..2 {
                let port = NetworkPort {
                    supply: node(k),
                    equipment: node(2 + k),
                    reference: node(4),
                };
                an.add_to(circuit, &lisn_line(name, k), port)?;
            }
        } else {
            self.characteristic()?;
            circuit.elements.extend(self.elements_at(name, nodes));
        }
        Ok(())
    }

    /// The core elements of a symbol `name` with the node of each pin in `nodes` (in
    /// [`Self::pin_offsets`] order; missing pins are ground). Empty for ground, net label and
    /// probe. An operational amplifier is always the ideal one here, and an artificial network
    /// is empty: [`Self::add_to`] builds the symbols with internal nodes. A saturation or voltage
    /// dependence out of range, which [`Self::add_to`] reports, is left out here.
    pub fn elements_at(&self, name: &str, nodes: &[NodeId]) -> Vec<Element> {
        let node = |j: usize| nodes.get(j).copied().unwrap_or(NodeId::GROUND);
        match self {
            SymbolData::Transformer {
                l_m,
                windings,
                core,
            } => {
                let ws: Vec<TransformerWinding> = windings
                    .iter()
                    .enumerate()
                    .map(|(k, w)| TransformerWinding {
                        a: node(2 * k),
                        b: node(2 * k + 1),
                        turns: w.turns,
                        r: w.r,
                        l_leak: w.l_leak,
                        i0: w.i0,
                    })
                    .collect();
                let mut c = Circuit::new();
                c.transformer(name, *l_m, &ws, core.clone());
                c.elements
            }
            SymbolData::CmChoke(d) => {
                let winding = |a, b| TransformerWinding {
                    a: node(a),
                    b: node(b),
                    turns: 1.0,
                    r: d.r,
                    l_leak: d.l_leak,
                    i0: 0.0,
                };
                let mut c = Circuit::new();
                c.transformer(name, d.l_m, &[winding(0, 1), winding(2, 3)], None);
                c.elements
            }
            SymbolData::Vcvs { gain } => vec![Element {
                name: name.to_string(),
                a: node(0),
                b: node(1),
                kind: ElementKind::Vcvs {
                    gain: *gain,
                    control: [node(2), node(3)],
                },
            }],
            SymbolData::Vccs { gm } => vec![Element {
                name: name.to_string(),
                a: node(0),
                b: node(1),
                kind: ElementKind::Vccs {
                    gm: *gm,
                    control: [node(2), node(3)],
                },
            }],
            // The single-pole model adds internal nodes: only `Self::add_to` builds it.
            SymbolData::OpAmp { .. } => vec![Element {
                name: name.to_string(),
                a: node(0),
                b: node(1),
                kind: ElementKind::OpAmp {
                    inputs: [node(2), node(3)],
                },
            }],
            d => d.elements(name, node(0), node(1)),
        }
    }

    /// The core elements of a two-pin symbol `name` between `a` and `b` (empty for ground,
    /// net label and probe). A transformer gets `a`, `b` for winding 1 and ground for the
    /// other pins, a controlled kind ground for its control pins; use [`Self::elements_at`]
    /// for them.
    pub fn elements(&self, name: &str, a: NodeId, b: NodeId) -> Vec<Element> {
        let el = |name: &str, a, b, kind| Element {
            name: name.to_string(),
            a,
            b,
            kind,
        };
        let anti = |suffix: &str, r_off: f64, d: &AntiparallelDiode| {
            el(
                &format!("{name}.{suffix}"),
                b,
                a,
                ElementKind::Diode {
                    r_on: d.r_on,
                    r_off,
                    v_f0: d.v_f0,
                },
            )
        };
        let one = |kind| vec![el(name, a, b, kind)];
        match self {
            SymbolData::Resistor { r, .. } => one(ElementKind::Resistor { r: *r }),
            SymbolData::Capacitor { c, v0, .. } => one(match self.characteristic() {
                Ok(Some(charge)) => ElementKind::NonlinearCapacitor { charge, v0: *v0 },
                _ => ElementKind::Capacitor { c: *c, v0: *v0 },
            }),
            SymbolData::Inductor { l, i0, .. } => one(match self.characteristic() {
                Ok(Some(flux)) => ElementKind::SaturableInductor { flux, i0: *i0 },
                _ => ElementKind::Inductor { l: *l, i0: *i0 },
            }),
            SymbolData::VoltageSource { waveform } => {
                one(ElementKind::VoltageSource(waveform.clone()))
            }
            SymbolData::CurrentSource { waveform } => {
                one(ElementKind::CurrentSource(waveform.clone()))
            }
            SymbolData::Switch { r_on, r_off, gate } => one(ElementKind::Switch {
                r_on: *r_on,
                r_off: *r_off,
                gate: gate.clone(),
            }),
            SymbolData::Diode { r_on, r_off, v_f0 } => one(ElementKind::Diode {
                r_on: *r_on,
                r_off: *r_off,
                v_f0: *v_f0,
            }),
            SymbolData::Thyristor {
                r_on,
                r_off,
                v_t0,
                t_q,
                firing,
            } => one(ElementKind::Thyristor {
                r_on: *r_on,
                r_off: *r_off,
                v_t0: *v_t0,
                t_q: *t_q,
                gate: firing.gate(),
            }),
            SymbolData::Mosfet {
                r_on,
                r_off,
                gate,
                body_diode,
                synchronous_rectifier,
            } => {
                let mut v = if *synchronous_rectifier {
                    // The channel as an ideal diode, anode = source (pin b).
                    vec![el(
                        name,
                        b,
                        a,
                        ElementKind::Diode {
                            r_on: *r_on,
                            r_off: *r_off,
                            v_f0: 0.0,
                        },
                    )]
                } else {
                    one(ElementKind::Switch {
                        r_on: *r_on,
                        r_off: *r_off,
                        gate: gate.clone(),
                    })
                };
                v.extend(body_diode.iter().map(|d| anti("body", *r_off, d)));
                v
            }
            SymbolData::Igbt {
                r_on,
                r_off,
                v_ce0,
                gate,
                diode,
            } => {
                let mut v = one(ElementKind::Igbt {
                    r_on: *r_on,
                    r_off: *r_off,
                    v_ce0: *v_ce0,
                    gate: gate.clone(),
                });
                v.extend(diode.iter().map(|d| anti("diode", *r_off, d)));
                v
            }
            SymbolData::Transformer { .. }
            | SymbolData::CmChoke(_)
            | SymbolData::Vcvs { .. }
            | SymbolData::Vccs { .. }
            | SymbolData::OpAmp { .. } => self.elements_at(name, &[a, b]),
            SymbolData::Lisn(_)
            | SymbolData::Ground
            | SymbolData::NetLabel { .. }
            | SymbolData::Probe
            | SymbolData::ThermalResistor { .. }
            | SymbolData::ThermalCapacitor { .. }
            | SymbolData::HeatSource { .. }
            | SymbolData::FixedTemperature { .. }
            | SymbolData::ThermalAmbient
            | SymbolData::DeviceHeat { .. } => Vec::new(),
        }
    }
}

/// Name of line `k` (0 or 1) of the artificial network symbol `name`: `{name}.1`, `{name}.2`.
pub(crate) fn lisn_line(name: &str, k: usize) -> String {
    format!("{name}.{}", k + 1)
}

/// Firing pulses of a thyristor, one per period of the line voltage. All angles in rad, of the line
/// voltage; at t = 0 the angle is 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Firing {
    /// Frequency of the line voltage in Hz (finite, > 0).
    pub f_line: f64,
    /// Natural commutation point in rad (finite): the angle from which a diode in this place would conduct.
    /// With v = V̂·sin(2π·f_line·t) it is 0 and π in the single-phase bridge and π/6 + k·π/3 in the
    /// three-phase bridge ([`jouleon_core::circuit::thyristor`]).
    #[serde(default)]
    pub natural: f64,
    /// Firing angle α in rad (finite), counted from `natural`.
    pub alpha: f64,
    /// Width of the pulse in rad (0 < width < 2π).
    pub width: f64,
    /// Name of another thyristor whose `f_line`, `alpha` and `width` this one uses instead of its own, so
    /// that one firing angle sets a whole bridge. That one must not follow a third one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<String>,
}

impl Firing {
    /// Checks the ranges documented on the fields; the message has no name of the symbol.
    pub fn validate(&self) -> Result<(), String> {
        let ok = self.f_line.is_finite()
            && self.f_line > 0.0
            && self.natural.is_finite()
            && self.alpha.is_finite()
            && self.width > 0.0
            && self.width < std::f64::consts::TAU;
        if ok {
            return Ok(());
        }
        Err(format!(
            "firing needs f_line > 0 Hz, finite angles and 0 < width < 2π rad, got f_line = {} Hz, natural = {} \
             rad, alpha = {} rad, width = {} rad",
            self.f_line, self.natural, self.alpha, self.width
        ))
    }

    /// The gate signal for the values given here; [`Schematic::to_circuit`] puts in those of `follows`.
    pub fn gate(&self) -> Pwm {
        Pwm::firing(self.f_line, self.natural, self.alpha, self.width)
    }
}

/// The firing pulses of symbol `k`, a thyristor, with the values of the one that it follows; `None` for
/// another kind.
///
/// # Errors
///
/// A message without the name of the symbol, if it follows something else than a thyristor with firing
/// pulses of its own.
pub fn resolved_firing(s: &Schematic, k: usize) -> Result<Option<Firing>, String> {
    let Some(SymbolData::Thyristor { firing, .. }) = s.symbols.get(k).map(|y| &y.data) else {
        return Ok(None);
    };
    let mut out = firing.clone();
    if let Some(name) = &firing.follows {
        let lead = s
            .symbols
            .iter()
            .enumerate()
            .find(|(j, y)| *j != k && y.name == *name)
            .and_then(|(_, y)| match &y.data {
                SymbolData::Thyristor { firing, .. } if firing.follows.is_none() => Some(firing),
                _ => None,
            })
            .ok_or_else(|| {
                format!("the firing angle follows \"{name}\", which is not a thyristor with a firing angle of its own")
            })?;
        out.f_line = lead.f_line;
        out.alpha = lead.alpha;
        out.width = lead.width;
    }
    Ok(Some(out))
}

/// Parasitics of a part, since project format version 16. They act in the EMC analysis
/// ([`crate::emc`]) only: the loss calculation and [`Schematic::to_circuit`] do not use them, so
/// they never change a loss result.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Parasitics {
    /// Capacitor: equivalent series resistance (ESR) in Ω (finite, > 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub esr: Option<f64>,
    /// Capacitor: equivalent series inductance (ESL) in H (finite, > 0). It acts with real
    /// switching edges only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub esl: Option<f64>,
    /// Inductor: capacitance of the winding in parallel, in F (finite, > 0); common-mode choke: that
    /// of each winding (since project format version 17).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c_par: Option<f64>,
    /// Inductor: resistance in parallel with the winding in Ω (finite, > 0), since project format
    /// version 17. It stands for the losses of core and winding at high frequencies, which damp the
    /// resonance with `c_par`; it is the impedance at that resonance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r_par: Option<f64>,
    /// Transformer: capacitance between winding 1 and every other winding in F (finite, > 0), since
    /// project format version 17. Half of it acts between the dotted ends, half between the other
    /// ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c_winding: Option<f64>,
    /// Switch, diode, MOSFET, IGBT: capacitance in F (finite, > 0) from the cooled terminal to
    /// the heat sink, which is taken as connected to the reference of the artificial network.
    /// The cooled terminal is `a` of a switch, the cathode, the drain or the collector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c_case: Option<f64>,
}

impl Parasitics {
    /// True if no value is given.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A placed symbol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Symbol {
    /// Name: the element name for element symbols (non-empty, unique), the probe name for a
    /// probe (non-empty, unique among probes); free (may be empty) for ground and net labels.
    #[serde(default)]
    pub name: String,
    /// Kind and parameters.
    #[serde(flatten)]
    pub data: SymbolData,
    /// Position (origin of the pin offsets) in grid units.
    pub position: GridPoint,
    /// Rotation about `position`, clockwise.
    #[serde(default)]
    pub rotation: Rotation,
    /// Mirrored about the vertical axis through `position` (applied before the rotation).
    #[serde(default)]
    pub mirror: bool,
    /// Library part of a diode, MOSFET or IGBT symbol in a project: the
    /// [`crate::PartRef::id`] of a placement in the project's `parts` (since project format
    /// version 10). The project run ([`crate::simulate_circuit_project`]) then takes the
    /// on-state parameters from the part's datasheet model at the junction temperature and
    /// evaluates its losses; the symbol's own on-state values are ignored. `None` (absent):
    /// the ideal element as given. A standalone schematic file keeps the key but does not use
    /// it ([`Schematic::to_circuit`] always builds the symbol's own values).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// Parasitics for the EMC analysis (since project format version 16); empty: none.
    #[serde(default, skip_serializing_if = "Parasitics::is_empty")]
    pub parasitics: Parasitics,
}

impl Symbol {
    /// The kind without parameters.
    pub fn kind(&self) -> SymbolKind {
        self.data.kind()
    }

    /// Absolute pin positions in grid units, in the order of [`SymbolData::pin_offsets`].
    pub fn pins(&self) -> Vec<GridPoint> {
        self.data
            .pin_offsets()
            .iter()
            .map(|p| {
                self.position.add(transform(
                    GridPoint::new(p.x, p.y),
                    self.rotation,
                    self.mirror,
                ))
            })
            .collect()
    }

    /// The name used in messages: the name, or `"<kind> at (x, y)"` when it is empty.
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            let kind = serde_json::to_value(self.kind())
                .ok()
                .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
                .unwrap_or_default();
            format!("{kind} at {}", self.position)
        } else {
            self.name.clone()
        }
    }
}

/// A wire: an orthogonal polyline through `points` (at least 2, each segment horizontal or
/// vertical), grid units.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Wire {
    /// Vertices in grid units.
    pub points: Vec<GridPoint>,
}

/// A schematic (format version [`SCHEMATIC_FORMAT_VERSION`]). The version is not a field:
/// [`Schematic::to_json`] writes it and [`Schematic::from_json`] checks it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Schematic {
    /// Title (free text).
    #[serde(default)]
    pub title: String,
    /// Symbols; element symbols become circuit elements in this order.
    #[serde(default)]
    pub symbols: Vec<Symbol>,
    /// Wires.
    #[serde(default)]
    pub wires: Vec<Wire>,
    /// Junction dots: everything on such a point is connected (also crossing wires).
    #[serde(default)]
    pub junctions: Vec<GridPoint>,
}

/// How serious a [`Diagnostic`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// [`Schematic::to_circuit`] fails.
    Error,
    /// Suspicious, but the circuit is built.
    Warning,
}

/// One problem found by [`Schematic::validate`], located for the editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Error or warning.
    pub severity: Severity,
    /// Index of the symbol in [`Schematic::symbols`], if the problem is at a symbol.
    pub symbol: Option<usize>,
    /// Index of the wire in [`Schematic::wires`], if the problem is at a wire.
    pub wire: Option<usize>,
    /// Grid point to mark (the symbol position, the pin or the wire point).
    pub at: Option<GridPoint>,
    /// Message; it starts with the symbol name ([`Symbol::label`]) when there is a symbol.
    pub message: String,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{s}: {}", self.message)
    }
}

/// A probe resolved to a circuit node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeNode {
    /// Probe name.
    pub name: String,
    /// The node under the probe ([`NodeId::GROUND`] on ground).
    pub node: NodeId,
}

/// Result of [`Schematic::to_circuit`].
#[derive(Debug, Clone, PartialEq)]
pub struct SchematicNetlist {
    /// The circuit of the transient solver.
    pub circuit: Circuit,
    /// Probes with a node, in symbol order (probes on nets without elements are left out).
    pub probes: Vec<ProbeNode>,
    /// Per symbol, per pin: the node of the pin, `None` for a net without element pins.
    pub symbol_nodes: Vec<Vec<Option<NodeId>>>,
    /// Warnings of [`Schematic::validate`].
    pub warnings: Vec<Diagnostic>,
    /// The drawn thermal network; empty without thermal symbols.
    pub thermal: ThermalNetlist,
}

/// Connectivity of a schematic for the editor ([`Schematic::nets`]): the net index of every
/// wire, pin and junction dot. Two items are on the same net exactly when their indices are
/// equal; this includes the joining by net labels of the same name and by ground (every
/// ground symbol and `0` / `gnd` label is one net). Indices are dense (0 … `count` − 1) and
/// numbered in order of first appearance over the wires, then the pins symbol by symbol. They
/// are not the circuit node numbers (nets without element pins, e.g. an open wire, have an
/// index too).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SchematicNets {
    /// Number of nets.
    pub count: usize,
    /// Per wire of [`Schematic::wires`]: its net.
    pub wires: Vec<usize>,
    /// Per symbol of [`Schematic::symbols`], per pin (order of [`Symbol::pins`]): its net.
    pub pins: Vec<Vec<usize>>,
    /// Per junction of [`Schematic::junctions`]: its net, `None` for a dot on no wire or pin.
    pub junctions: Vec<Option<usize>>,
}

/// Error of the schematic functions.
#[derive(Debug, Clone, PartialEq)]
pub enum SchematicError {
    /// Malformed JSON or a wrong field type.
    Json(String),
    /// The file has a format version this build cannot read.
    UnsupportedVersion {
        /// Version in the file.
        found: u64,
        /// Newest version this build reads.
        supported: u32,
    },
    /// [`Schematic::validate`] found errors (the list holds errors and warnings).
    Invalid(Vec<Diagnostic>),
    /// The circuit or netlist cannot be represented (message names the element).
    Unsupported(String),
    /// SPICE import error.
    Spice(SpiceError),
}

impl std::fmt::Display for SchematicError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SchematicError::Json(m) => write!(f, "schematic JSON: {m}"),
            SchematicError::UnsupportedVersion { found, supported } => write!(
                f,
                "schematic format version {found} is not supported (this build reads 1 to \
                 {supported})"
            ),
            SchematicError::Invalid(d) => {
                let errors: Vec<String> = d
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .map(|d| d.message.clone())
                    .collect();
                write!(f, "invalid schematic: {}", errors.join("; "))
            }
            SchematicError::Unsupported(m) => write!(f, "{m}"),
            SchematicError::Spice(e) => write!(f, "SPICE: {e}"),
        }
    }
}

impl std::error::Error for SchematicError {}

impl From<SpiceError> for SchematicError {
    fn from(e: SpiceError) -> Self {
        SchematicError::Spice(e)
    }
}

#[derive(Serialize)]
struct FileOut<'a> {
    format_version: u32,
    #[serde(flatten)]
    schematic: &'a Schematic,
}

impl Schematic {
    /// Reads a schematic file. Checks `format_version` (missing, not an integer, 0 or newer
    /// than [`SCHEMATIC_FORMAT_VERSION`] are errors) and the field types; unknown fields are
    /// ignored. Does not validate the circuit ([`Schematic::validate`]).
    ///
    /// A text longer than [`crate::MAX_FILE_BYTES`] is refused before parsing
    /// ([`SchematicError::Json`] with the "file too large" text of [`crate::IoError::TooLarge`]).
    pub fn from_json(text: &str) -> Result<Self, SchematicError> {
        crate::check_file_size(text.len() as u64)
            .map_err(|e| SchematicError::Json(e.to_string()))?;
        let v: Value =
            serde_json::from_str(text).map_err(|e| SchematicError::Json(e.to_string()))?;
        let version = v
            .get("format_version")
            .ok_or_else(|| SchematicError::Json("missing format_version".into()))?
            .as_u64()
            .ok_or_else(|| {
                SchematicError::Json("format_version must be a non-negative integer".into())
            })?;
        if version == 0 || version > u64::from(SCHEMATIC_FORMAT_VERSION) {
            return Err(SchematicError::UnsupportedVersion {
                found: version,
                supported: SCHEMATIC_FORMAT_VERSION,
            });
        }
        serde_json::from_value(v).map_err(|e| SchematicError::Json(e.to_string()))
    }

    /// Writes the schematic as pretty JSON with `format_version` = [`SCHEMATIC_FORMAT_VERSION`].
    pub fn to_json(&self) -> String {
        let out = FileOut {
            format_version: SCHEMATIC_FORMAT_VERSION,
            schematic: self,
        };
        // Serialising plain data with finite or non-finite f64 cannot fail with serde_json
        // except for non-string map keys, which this type has none of.
        serde_json::to_string_pretty(&out).unwrap_or_default()
    }

    /// Every problem of the schematic (errors and warnings), in a stable order: wires, then
    /// symbols. Error kinds: malformed wires, symbols without or with duplicate names,
    /// parameters out of range (core message), both pins on one net (shorted part), floating
    /// pins (a non-ground net with a single element pin; only a warning for voltage sources,
    /// e.g. a SPICE switch control source), loops of voltage sources, no ground, parts with no
    /// path to ground, empty net labels and probe names, and the errors of the thermal network (module
    /// docs).
    pub fn validate(&self) -> Vec<Diagnostic> {
        netlist::analyse(self).diags
    }

    /// The net of every wire, pin and junction ([`SchematicNets`]), by the connectivity rules
    /// of the module docs (the same extraction as [`Schematic::to_circuit`]). Works on an
    /// invalid schematic too (malformed wires still connect at their points).
    pub fn nets(&self) -> SchematicNets {
        netlist::analyse(self).nets
    }

    /// The resistors whose losses heat the drawn thermal network, each once: index of the symbol and its model.
    pub(crate) fn heating_resistors(&self) -> Vec<(usize, ResistorParams)> {
        let heats = |name: &str| {
            (self.symbols.iter())
                .any(|h| matches!(&h.data, SymbolData::DeviceHeat { device, .. } if device == name))
        };
        let resistor = |(k, s): (usize, &Symbol)| match s.data {
            SymbolData::Resistor { r, tc, t_ref } if heats(&s.name) => {
                Some((k, ResistorParams { r, tc, t_ref }))
            }
            _ => None,
        };
        self.symbols
            .iter()
            .enumerate()
            .filter_map(resistor)
            .collect()
    }

    /// Extracts the nets and builds the circuit (module docs for the rules).
    ///
    /// # Errors
    ///
    /// [`SchematicError::Invalid`] with the whole list of [`Schematic::validate`] if it holds
    /// an error.
    pub fn to_circuit(&self) -> Result<SchematicNetlist, SchematicError> {
        let a = netlist::analyse(self);
        if a.diags.iter().any(|d| d.severity == Severity::Error) {
            return Err(SchematicError::Invalid(a.diags));
        }
        let mut circuit = Circuit {
            nodes: a.nodes.clone(),
            elements: Vec::new(),
        };
        let mut probes = Vec::new();
        for (k, (s, pins)) in self.symbols.iter().zip(&a.pin_node).enumerate() {
            match s.data {
                SymbolData::Probe => {
                    if let Some(node) = pins[0] {
                        probes.push(ProbeNode {
                            name: s.name.clone(),
                            node,
                        });
                    }
                }
                _ if s.kind().is_element() => {
                    let Some(nodes) = pins.iter().copied().collect::<Option<Vec<NodeId>>>() else {
                        continue;
                    };
                    // Parameters were checked by the validation above.
                    let mut data = std::borrow::Cow::Borrowed(&s.data);
                    if let Ok(Some(f)) = resolved_firing(self, k) {
                        if let SymbolData::Thyristor { firing, .. } = data.to_mut() {
                            *firing = f;
                        }
                    }
                    if let Err(e) = data.add_to(&mut circuit, &s.name, &nodes) {
                        return Err(SchematicError::Invalid(vec![Diagnostic {
                            severity: Severity::Error,
                            symbol: None,
                            wire: None,
                            at: None,
                            message: format!("{}: {e}", s.label()),
                        }]));
                    }
                }
                _ => {}
            }
        }
        circuit.validate().map_err(|e| {
            SchematicError::Invalid(vec![Diagnostic {
                severity: Severity::Error,
                symbol: None,
                wire: None,
                at: None,
                message: e.to_string(),
            }])
        })?;
        Ok(SchematicNetlist {
            circuit,
            probes,
            symbol_nodes: a.pin_node,
            warnings: a.diags,
            thermal: a.thermal,
        })
    }

    /// Places `circuit` on the grid so that [`Schematic::to_circuit`] gives it back, with
    /// `title` as title.
    ///
    /// Layout: one column per element, left to right by the smallest non-ground node index
    /// of the element (stable); every element vertical, its non-ground pin on top; one
    /// horizontal bus per node above the elements (node k at y = −2k) with a net label of the
    /// node name at its left end; grounded pins get a ground symbol. A switch followed by its
    /// body diode `"{name}.body"` (anode = source, same `r_off`) becomes one MOSFET symbol, an
    /// IGBT followed by `"{name}.diode"` one IGBT symbol with its diode.
    ///
    /// Lossless when the circuit's nodes are numbered in order of first appearance over the
    /// elements (as [`crate::spice::parse`] and the core templates do) and every node is used;
    /// otherwise the result is the same netlist with the nodes renumbered in that order.
    ///
    /// # Errors
    ///
    /// [`SchematicError::Unsupported`] if `circuit.validate()` fails or for an element kind
    /// this format does not know.
    pub fn from_circuit(circuit: &Circuit, title: &str) -> Result<Self, SchematicError> {
        place::from_circuit(circuit, title)
    }

    /// Imports a SPICE netlist ([`crate::spice::parse`]) and places it with
    /// [`Schematic::from_circuit`]; the title line becomes the title. A `.tran` card is not
    /// kept (the schematic holds no analysis settings).
    pub fn from_spice(text: &str) -> Result<Self, SchematicError> {
        let n = crate::spice::parse(text)?;
        Self::from_circuit(&n.circuit, &n.title)
    }

    /// The SPICE netlist of [`Schematic::to_circuit`] ([`write_spice`], no `.tran`).
    pub fn to_spice(&self) -> Result<String, SchematicError> {
        let n = self.to_circuit()?;
        write_spice(&n.circuit, &self.title, None)
    }
}
