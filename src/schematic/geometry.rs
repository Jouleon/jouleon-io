//! Symbol geometry: the one table of pin offsets per symbol kind and the rotation / mirror
//! transform. The app draws pins from these functions and never keeps its own copy.

use serde::{Deserialize, Serialize};

use super::GridPoint;

/// Kind of a schematic symbol, without its parameters (the `kind` string of the JSON).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    /// Resistor (`ElementKind::Resistor`).
    Resistor,
    /// Capacitor (`ElementKind::Capacitor`).
    Capacitor,
    /// Inductor (`ElementKind::Inductor`).
    Inductor,
    /// Independent voltage source (`ElementKind::VoltageSource`).
    VoltageSource,
    /// Independent current source (`ElementKind::CurrentSource`).
    CurrentSource,
    /// Controlled switch (`ElementKind::Switch`).
    Switch,
    /// Diode (`ElementKind::Diode`).
    Diode,
    /// Thyristor (anode, cathode) with firing pulses.
    Thyristor,
    /// MOSFET: a switch plus an optional antiparallel body diode (`Circuit::mosfet`).
    Mosfet,
    /// IGBT (`ElementKind::Igbt`) plus an optional antiparallel diode (`Circuit::igbt`).
    Igbt,
    /// Transformer with 2, 3 or 4 windings (`ElementKind::Transformer` plus
    /// `ElementKind::Winding`s, `Circuit::transformer`); pins `a1`, `b1`, `a2`, `b2`
    /// (, `a3`, `b3` (, `a4`, `b4`)), the `a` pin of each winding is its dotted end.
    Transformer,
    /// Voltage-controlled voltage source (`ElementKind::Vcvs`): output pins `plus`, `minus`,
    /// control pins `ctrl_plus`, `ctrl_minus`.
    Vcvs,
    /// Voltage-controlled current source (`ElementKind::Vccs`): output pins `a`, `b` (the
    /// current flows a → b through the source), control pins `ctrl_plus`, `ctrl_minus`.
    Vccs,
    /// Ideal operational amplifier (`ElementKind::OpAmp`, nullor): pins `out`, `ref` (output
    /// reference, usually ground), `in_plus`, `in_minus`.
    OpAmp,
    /// Artificial network (LISN) in both supply lines (`jouleon_core::emc::ArtificialNetwork`):
    /// pins `supply_1`, `supply_2`, `out_1`, `out_2`, `pe`.
    Lisn,
    /// Common-mode choke: two windings with the pins `a1`, `b1` (line 1) and `a2`, `b2` (line 2),
    /// dots at `a1` and `a2`.
    CmChoke,
    /// Ground: its pin is node 0.
    Ground,
    /// Net label: every pin on a net label with the same name is one net.
    NetLabel,
    /// Voltage probe: names the net under its pin in the results; not a circuit element.
    Probe,
    /// Thermal resistance between two thermal nets.
    ThermalResistor,
    /// Heat capacity of a thermal net.
    ThermalCapacitor,
    /// Constant heat flow into a thermal net.
    HeatSource,
    /// Given temperature of a thermal net.
    FixedTemperature,
    /// Ambient temperature of the thermal setup.
    ThermalAmbient,
    /// Place of a semiconductor of the circuit in the thermal network.
    DeviceHeat,
}

impl SymbolKind {
    /// Every symbol kind, in the order of this enum.
    pub const ALL: [SymbolKind; 25] = [
        SymbolKind::Resistor,
        SymbolKind::Capacitor,
        SymbolKind::Inductor,
        SymbolKind::VoltageSource,
        SymbolKind::CurrentSource,
        SymbolKind::Switch,
        SymbolKind::Diode,
        SymbolKind::Thyristor,
        SymbolKind::Mosfet,
        SymbolKind::Igbt,
        SymbolKind::Transformer,
        SymbolKind::Vcvs,
        SymbolKind::Vccs,
        SymbolKind::OpAmp,
        SymbolKind::Lisn,
        SymbolKind::CmChoke,
        SymbolKind::Ground,
        SymbolKind::NetLabel,
        SymbolKind::Probe,
        SymbolKind::ThermalResistor,
        SymbolKind::ThermalCapacitor,
        SymbolKind::HeatSource,
        SymbolKind::FixedTemperature,
        SymbolKind::ThermalAmbient,
        SymbolKind::DeviceHeat,
    ];

    /// True for kinds that become circuit elements (all but ground, net label, probe and the
    /// thermal kinds).
    pub fn is_element(self) -> bool {
        !matches!(
            self,
            SymbolKind::Ground | SymbolKind::NetLabel | SymbolKind::Probe
        ) && !self.is_thermal()
    }

    /// True for the kinds of the thermal network: their pins lie on thermal nets.
    pub fn is_thermal(self) -> bool {
        matches!(
            self,
            SymbolKind::ThermalResistor
                | SymbolKind::ThermalCapacitor
                | SymbolKind::HeatSource
                | SymbolKind::FixedTemperature
                | SymbolKind::ThermalAmbient
                | SymbolKind::DeviceHeat
        )
    }

    /// True for the controlled kinds (VCVS, VCCS, operational amplifier): pins 1 and 2 are
    /// the output (terminals `a`, `b`), pins 3 and 4 the control nodes, which carry no
    /// current.
    pub fn is_controlled(self) -> bool {
        matches!(
            self,
            SymbolKind::Vcvs | SymbolKind::Vccs | SymbolKind::OpAmp
        )
    }
}

/// One pin of a symbol: its name and its offset from the symbol position in grid units, for
/// rotation 0 without mirror (x to the right, y downwards, as on screen).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PinDef {
    /// Pin name, e.g. `"drain"`.
    pub name: &'static str,
    /// Offset in x, grid units.
    pub x: i32,
    /// Offset in y, grid units (positive is downwards).
    pub y: i32,
}

const fn pin(name: &'static str, x: i32, y: i32) -> PinDef {
    PinDef { name, x, y }
}

const TWO_PIN_AB: [PinDef; 2] = [pin("a", 0, -2), pin("b", 0, 2)];
const SOURCE_V: [PinDef; 2] = [pin("plus", 0, -2), pin("minus", 0, 2)];
const DIODE: [PinDef; 2] = [pin("anode", 0, -2), pin("cathode", 0, 2)];
const MOSFET: [PinDef; 2] = [pin("drain", 0, -2), pin("source", 0, 2)];
const IGBT: [PinDef; 2] = [pin("collector", 0, -2), pin("emitter", 0, 2)];
/// Two windings: winding 1 on the left, winding 2 on the right, dots at the top pins.
const TRANSFORMER_2: [PinDef; 4] = [
    pin("a1", -2, -2),
    pin("b1", -2, 2),
    pin("a2", 2, -2),
    pin("b2", 2, 2),
];
/// Three windings: winding 1 on the left, windings 2 (upper) and 3 (lower) on the right, dots
/// at the top pin of each winding; a centre tap is a wire from `b2` to `a3`.
const TRANSFORMER_3: [PinDef; 6] = [
    pin("a1", -2, -2),
    pin("b1", -2, 2),
    pin("a2", 2, -4),
    pin("b2", 2, -2),
    pin("a3", 2, 2),
    pin("b3", 2, 4),
];
/// Four windings: windings 1 (upper) and 2 (lower) on the left, 3 (upper) and 4 (lower) on
/// the right, dots at the top pin of each winding; a centre-tapped primary is a wire from
/// `b1` to `a2`, a centre-tapped secondary one from `b3` to `a4` (push-pull).
const TRANSFORMER_4: [PinDef; 8] = [
    pin("a1", -2, -4),
    pin("b1", -2, -2),
    pin("a2", -2, 2),
    pin("b2", -2, 4),
    pin("a3", 2, -4),
    pin("b3", 2, -2),
    pin("a4", 2, 2),
    pin("b4", 2, 4),
];
/// Controlled source: output on the vertical axis as a voltage source, control pins on the
/// left.
const VCVS: [PinDef; 4] = [
    pin("plus", 0, -2),
    pin("minus", 0, 2),
    pin("ctrl_plus", -2, -1),
    pin("ctrl_minus", -2, 1),
];
const VCCS: [PinDef; 4] = [
    pin("a", 0, -2),
    pin("b", 0, 2),
    pin("ctrl_plus", -2, -1),
    pin("ctrl_minus", -2, 1),
];
/// Operational amplifier: triangle pointing right, inputs on the left (inverting on top),
/// output on the right, output reference below.
const OP_AMP: [PinDef; 4] = [
    pin("out", 3, 0),
    pin("ref", 0, 2),
    pin("in_plus", -3, 1),
    pin("in_minus", -3, -1),
];
/// Artificial network: supply on the left, converter on the right, reference below.
const LISN: [PinDef; 5] = [
    pin("supply_1", -3, -2),
    pin("supply_2", -3, 2),
    pin("out_1", 3, -2),
    pin("out_2", 3, 2),
    pin("pe", 0, 4),
];
/// Common-mode choke: line 1 on top, line 2 below, dots on the left.
const CM_CHOKE: [PinDef; 4] = [
    pin("a1", -2, -2),
    pin("b1", 2, -2),
    pin("a2", -2, 2),
    pin("b2", 2, 2),
];
const GROUND: [PinDef; 1] = [pin("gnd", 0, 0)];
const NET_LABEL: [PinDef; 1] = [pin("net", 0, 0)];
const PROBE: [PinDef; 1] = [pin("p", 0, 0)];
/// Heat capacity and heat source: the thermal net on top, the other side below.
const THERMAL_TWO_PIN: [PinDef; 2] = [pin("t", 0, -2), pin("ref", 0, 2)];
/// Fixed temperature: the symbol hangs below its pin.
const FIXED_TEMPERATURE: [PinDef; 1] = [pin("t", 0, -2)];
const THERMAL_AMBIENT: [PinDef; 1] = [pin("t", 0, 0)];
/// The semiconductor sits on its net.
const DEVICE_HEAT: [PinDef; 1] = [pin("t", 0, 2)];

/// The pin table: pins of `kind` at rotation 0 without mirror, in element terminal order.
///
/// Every element symbol has two pins, 4 grid units apart on the vertical axis: the first pin
/// (terminal `a` of the core element) at (0, −2), the second (terminal `b`) at (0, +2).
///
/// | Kind | Pin `a` (0, −2) | Pin `b` (0, +2) |
/// |------|-----------------|-----------------|
/// | resistor, capacitor, inductor, switch | `a` | `b` |
/// | voltage source (v_a − v_b = w(t)) | `plus` | `minus` |
/// | current source (w(t) flows a → b through the source; arrow points to `b`) | `a` | `b` |
/// | diode, thyristor | `anode` | `cathode` |
/// | MOSFET (body diode anode at `source`) | `drain` | `source` |
/// | IGBT (diode anode at `emitter`) | `collector` | `emitter` |
///
/// The controlled kinds have four pins: the output (terminals `a`, `b` of the core element)
/// first, then the control nodes [cp, cn] (the inputs [non-inverting, inverting] of an
/// amplifier):
///
/// | Kind | Pins |
/// |------|------|
/// | VCVS (v_plus − v_minus = gain·(v_ctrl_plus − v_ctrl_minus)) | `plus` (0, −2), `minus` (0, 2), `ctrl_plus` (−2, −1), `ctrl_minus` (−2, 1) |
/// | VCCS (gm·(v_ctrl_plus − v_ctrl_minus) flows a → b) | `a` (0, −2), `b` (0, 2), `ctrl_plus` (−2, −1), `ctrl_minus` (−2, 1) |
/// | operational amplifier | `out` (3, 0), `ref` (0, 2), `in_plus` (−3, 1), `in_minus` (−3, −1) |
///
/// The artificial network has five pins: `supply_1` (−3, −2), `supply_2` (−3, 2), `out_1` (3, −2),
/// `out_2` (3, 2), `pe` (0, 4).
///
/// The common-mode choke has the pins `a1` (−2, −2), `b1` (2, −2), `a2` (−2, 2), `b2` (2, 2): line
/// k runs from the dotted end `a_k` to `b_k`.
///
/// Ground (`gnd`), net label (`net`) and probe (`p`) have one pin at (0, 0). The gate of a
/// switch, MOSFET, IGBT or thyristor is a PWM parameter, not a pin.
///
/// The thermal resistance has the pins `a` and `b` of a resistor. A heat capacity and a heat source have
/// the pins `t` (0, −2) and `ref` (0, 2); heat flows from `ref` through the source to `t`. An open `ref` is
/// the surroundings. The other thermal kinds have the pin `t`: at (0, −2) for a fixed temperature, at
/// (0, 0) for ambient, at (0, 2) for the place of a semiconductor.
///
/// A transformer has two pins per winding, in winding order, the dotted end `a_k` first
/// (terminal `a` of the winding element). This table is the two-winding symbol; the
/// three- and four-winding symbols have [`transformer_pin_offsets`]`(3)` and `(4)`:
///
/// | Windings | Pins |
/// |----------|------|
/// | 2 | `a1` (−2, −2), `b1` (−2, 2), `a2` (2, −2), `b2` (2, 2) |
/// | 3 | `a1` (−2, −2), `b1` (−2, 2), `a2` (2, −4), `b2` (2, −2), `a3` (2, 2), `b3` (2, 4) |
/// | 4 | `a1` (−2, −4), `b1` (−2, −2), `a2` (−2, 2), `b2` (−2, 4), `a3` (2, −4), `b3` (2, −2), `a4` (2, 2), `b4` (2, 4) |
pub fn pin_offsets(kind: SymbolKind) -> &'static [PinDef] {
    match kind {
        SymbolKind::Resistor
        | SymbolKind::Capacitor
        | SymbolKind::Inductor
        | SymbolKind::CurrentSource
        | SymbolKind::Switch
        | SymbolKind::ThermalResistor => &TWO_PIN_AB,
        SymbolKind::VoltageSource => &SOURCE_V,
        SymbolKind::Diode | SymbolKind::Thyristor => &DIODE,
        SymbolKind::Mosfet => &MOSFET,
        SymbolKind::Igbt => &IGBT,
        SymbolKind::Transformer => &TRANSFORMER_2,
        SymbolKind::Vcvs => &VCVS,
        SymbolKind::Vccs => &VCCS,
        SymbolKind::OpAmp => &OP_AMP,
        SymbolKind::Lisn => &LISN,
        SymbolKind::CmChoke => &CM_CHOKE,
        SymbolKind::Ground => &GROUND,
        SymbolKind::NetLabel => &NET_LABEL,
        SymbolKind::Probe => &PROBE,
        SymbolKind::ThermalCapacitor | SymbolKind::HeatSource => &THERMAL_TWO_PIN,
        SymbolKind::FixedTemperature => &FIXED_TEMPERATURE,
        SymbolKind::ThermalAmbient => &THERMAL_AMBIENT,
        SymbolKind::DeviceHeat => &DEVICE_HEAT,
    }
}

/// Pins of a transformer symbol with `windings` windings (2, 3 or 4; other counts give the
/// two-winding table, and [`super::Schematic::validate`] reports them), see [`pin_offsets`].
pub fn transformer_pin_offsets(windings: usize) -> &'static [PinDef] {
    match windings {
        3 => &TRANSFORMER_3,
        4 => &TRANSFORMER_4,
        _ => &TRANSFORMER_2,
    }
}

/// Rotation of a symbol about its position, clockwise as seen on screen (y downwards), in
/// steps of 90°. Serialised as the integer 0, 90, 180 or 270 (degrees).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub enum Rotation {
    /// 0°.
    #[default]
    R0,
    /// 90° clockwise: an offset (0, −2) (up) becomes (2, 0) (right).
    R90,
    /// 180°.
    R180,
    /// 270° clockwise (90° counter-clockwise).
    R270,
}

impl Rotation {
    /// The angle in degrees: 0, 90, 180 or 270.
    pub fn degrees(self) -> u16 {
        match self {
            Rotation::R0 => 0,
            Rotation::R90 => 90,
            Rotation::R180 => 180,
            Rotation::R270 => 270,
        }
    }
}

impl From<Rotation> for u16 {
    fn from(r: Rotation) -> u16 {
        r.degrees()
    }
}

impl TryFrom<u16> for Rotation {
    type Error = String;

    fn try_from(deg: u16) -> Result<Self, String> {
        match deg {
            0 => Ok(Rotation::R0),
            90 => Ok(Rotation::R90),
            180 => Ok(Rotation::R180),
            270 => Ok(Rotation::R270),
            d => Err(format!("rotation {d} must be 0, 90, 180 or 270")),
        }
    }
}

/// Maps a pin `offset` (rotation 0, no mirror) to the symbol's frame: first the mirror
/// (x → −x, about the vertical axis through the symbol position), then the clockwise
/// `rotation` (90°: (x, y) → (−y, x) with y downwards).
///
/// This is the order of a Flutter `Canvas` drawing a symbol with `translate(position)`,
/// `rotate(degrees·π/180)`, `scale(mirror ? −1 : 1, 1)`. Coordinates saturate at the `i32`
/// range.
pub fn transform(offset: GridPoint, rotation: Rotation, mirror: bool) -> GridPoint {
    let x = if mirror {
        offset.x.saturating_neg()
    } else {
        offset.x
    };
    let y = offset.y;
    let (x, y) = match rotation {
        Rotation::R0 => (x, y),
        Rotation::R90 => (y.saturating_neg(), x),
        Rotation::R180 => (x.saturating_neg(), y.saturating_neg()),
        Rotation::R270 => (y, x.saturating_neg()),
    };
    GridPoint { x, y }
}
