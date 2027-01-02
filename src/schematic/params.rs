//! Numeric symbol parameters by key, for the parameter sweep of an own-circuit project
//! ([`crate::CircuitSweep`]). The keys are those of the schematic editor's flat parameter
//! list (`jouleon-ffi` `schematic_param_defs`): e.g. `r` of a resistor, `value` of a DC
//! source, `f_sw` / `duty` of a gate. Every value is SI. Data mapping only.

use jouleon_core::circuit::{Pwm, Waveform};

use super::{CapacitorBias, Saturation, Symbol, SymbolData, SymbolKind};

const GATE: [&str; 4] = ["f_sw", "duty", "phase", "t_dead"];
const SINE: [&str; 3] = ["sine_amplitude", "sine_f_m", "sine_angle"];
/// Keys of transformer winding k (1-based): `w{k}_turns`, `w{k}_r` (Ω), `w{k}_l_leak` (H),
/// `w{k}_i0` (A).
const WINDING: [[&str; 4]; 4] = [
    ["w1_turns", "w1_r", "w1_l_leak", "w1_i0"],
    ["w2_turns", "w2_r", "w2_l_leak", "w2_i0"],
    ["w3_turns", "w3_r", "w3_l_leak", "w3_i0"],
    ["w4_turns", "w4_r", "w4_l_leak", "w4_i0"],
];

fn waveform_keys(w: &Waveform) -> Vec<&'static str> {
    match w {
        Waveform::Dc { .. } => vec!["value"],
        Waveform::Step { .. } => vec!["v0", "v1", "t0"],
        Waveform::Pulse { .. } => vec!["v_low", "v_high", "delay", "width", "period"],
        Waveform::Sine { .. } => vec!["offset", "amplitude", "f", "phase"],
        _ => Vec::new(),
    }
}

fn gate_keys(g: &Pwm) -> Vec<&'static str> {
    let sine = g.sine.is_some();
    GATE.into_iter()
        .chain(SINE.into_iter().filter(|_| sine))
        .collect()
}

/// Keys of the numeric parameters of `symbol` that [`set_symbol_parameter`] can set, in the
/// editor's order. A diode, thyristor, MOSFET or IGBT symbol with a library part ([`Symbol::part`]) has
/// no on-state keys (`r_on`, `v_f0`, `v_t0`, `t_q`, `v_ce0`, `body_*`, `diode_*`): the part's model sets
/// them. A thyristor has the angles `natural`, `alpha` and `width` (rad) and `f_line` (Hz); one that follows
/// another has `natural` alone. An inductor with a data-sheet saturation has `i_sat` (A), `drop` (1) and `l_min` (H), one with
/// a core `gap` (m); a table that replaces the nominal value leaves out `l` or `c`. A transformer has `l_m` (H) and per winding k `w{k}_turns`, `w{k}_r` (Ω),
/// `w{k}_l_leak` (H), `w{k}_i0` (A) (no core keys). A VCVS has `gain` (V/V), a VCCS `gm`
/// (S), an operational amplifier with a single-pole model `a_ol` (V/V), `gbw` (Hz) and
/// `r_out` (Ω), an artificial network `l` (H), `c_supply` and `c_couple` (F), `r_measure`
/// and `r_bleed` (Ω), a thermal resistance `r_th` (K/W), a heat capacity `c_th` (J/K), a heat source
/// `p` (W), a fixed temperature `t` (°C), a common-mode choke `l_m`, `l_leak` (H) and `r` (Ω). The ideal operational amplifier, ground, net label, probe and piecewise-linear sources have
/// none.
pub fn symbol_parameters(symbol: &Symbol) -> Vec<&'static str> {
    let part = symbol.part.is_some();
    let on = |keys: &[&'static str]| -> Vec<&'static str> {
        if part {
            Vec::new()
        } else {
            keys.to_vec()
        }
    };
    match &symbol.data {
        SymbolData::Resistor { .. } => vec!["r", "tc", "t_ref"],
        SymbolData::Capacitor { bias, .. } => match bias {
            None | Some(CapacitorBias::Derating { .. }) => vec!["c", "v0"],
            Some(CapacitorBias::Incremental { .. } | CapacitorBias::Charge { .. }) => vec!["v0"],
        },
        SymbolData::Inductor { saturation, .. } => match saturation {
            None => vec!["l", "i0"],
            Some(Saturation::SoftKnee { .. }) => vec!["l", "i0", "i_sat", "drop", "l_min"],
            Some(Saturation::Core { .. }) => vec!["i0", "gap"],
            Some(
                Saturation::Incremental { .. }
                | Saturation::Apparent { .. }
                | Saturation::Flux { .. },
            ) => vec!["i0"],
        },
        SymbolData::VoltageSource { waveform } | SymbolData::CurrentSource { waveform } => {
            waveform_keys(waveform)
        }
        SymbolData::Switch { gate, .. } => ["r_on", "r_off"]
            .into_iter()
            .chain(gate_keys(gate))
            .collect(),
        SymbolData::Diode { .. } => {
            let mut v = on(&["r_on"]);
            v.push("r_off");
            v.extend(on(&["v_f0"]));
            v
        }
        SymbolData::Thyristor { firing, .. } => {
            let mut v = on(&["r_on"]);
            v.push("r_off");
            v.extend(on(&["v_t0", "t_q"]));
            v.push("natural");
            // The others are those of the thyristor that it follows.
            if firing.follows.is_none() {
                v.extend(["f_line", "alpha", "width"]);
            }
            v
        }
        SymbolData::Mosfet {
            gate,
            body_diode,
            synchronous_rectifier,
            ..
        } => {
            let mut v = on(&["r_on"]);
            v.push("r_off");
            // A synchronous rectifier does not use its gate.
            if !synchronous_rectifier {
                v.extend(gate_keys(gate));
            }
            if body_diode.is_some() {
                v.extend(on(&["body_r_on", "body_v_f0"]));
            }
            v
        }
        SymbolData::Igbt { gate, diode, .. } => {
            let mut v = on(&["r_on"]);
            v.push("r_off");
            v.extend(on(&["v_ce0"]));
            v.extend(gate_keys(gate));
            if diode.is_some() {
                v.extend(on(&["diode_r_on", "diode_v_f0"]));
            }
            v
        }
        SymbolData::Transformer { windings, .. } => std::iter::once("l_m")
            .chain(WINDING.iter().take(windings.len()).flatten().copied())
            .collect(),
        SymbolData::Vcvs { .. } => vec!["gain"],
        SymbolData::Vccs { .. } => vec!["gm"],
        SymbolData::OpAmp { model: Some(_) } => vec!["a_ol", "gbw", "r_out"],
        SymbolData::CmChoke(_) => vec!["l_m", "l_leak", "r"],
        SymbolData::Lisn(_) => vec!["l", "c_supply", "c_couple", "r_measure", "r_bleed"],
        SymbolData::ThermalResistor { .. } => vec!["r_th"],
        SymbolData::ThermalCapacitor { .. } => vec!["c_th"],
        SymbolData::HeatSource { .. } => vec!["p"],
        SymbolData::FixedTemperature { .. } => vec!["t"],
        SymbolData::OpAmp { model: None }
        | SymbolData::Ground
        | SymbolData::NetLabel { .. }
        | SymbolData::Probe
        | SymbolData::ThermalAmbient
        | SymbolData::DeviceHeat { .. } => Vec::new(),
    }
}

fn gate_field<'a>(g: &'a mut Pwm, key: &str) -> Option<&'a mut f64> {
    Some(match key {
        "f_sw" => &mut g.f_sw,
        "duty" => &mut g.duty,
        "phase" => &mut g.phase,
        "t_dead" => &mut g.t_dead,
        "sine_amplitude" => &mut g.sine.as_mut()?.amplitude,
        "sine_f_m" => &mut g.sine.as_mut()?.f_m,
        "sine_angle" => &mut g.sine.as_mut()?.angle,
        _ => return None,
    })
}

fn waveform_field<'a>(w: &'a mut Waveform, key: &str) -> Option<&'a mut f64> {
    Some(match (w, key) {
        (Waveform::Dc { value }, "value") => value,
        (Waveform::Step { v0, .. }, "v0") => v0,
        (Waveform::Step { v1, .. }, "v1") => v1,
        (Waveform::Step { t0, .. }, "t0") => t0,
        (Waveform::Pulse { v_low, .. }, "v_low") => v_low,
        (Waveform::Pulse { v_high, .. }, "v_high") => v_high,
        (Waveform::Pulse { delay, .. }, "delay") => delay,
        (Waveform::Pulse { width, .. }, "width") => width,
        (Waveform::Pulse { period, .. }, "period") => period,
        (Waveform::Sine { offset, .. }, "offset") => offset,
        (Waveform::Sine { amplitude, .. }, "amplitude") => amplitude,
        (Waveform::Sine { f, .. }, "f") => f,
        (Waveform::Sine { phase, .. }, "phase") => phase,
        _ => return None,
    })
}

fn field<'a>(data: &'a mut SymbolData, key: &str) -> Option<&'a mut f64> {
    match data {
        SymbolData::Resistor { r, tc, t_ref } => match key {
            "r" => Some(r),
            "tc" => Some(tc),
            "t_ref" => Some(t_ref),
            _ => None,
        },
        SymbolData::Capacitor { c, v0, .. } => match key {
            "c" => Some(c),
            "v0" => Some(v0),
            _ => None,
        },
        SymbolData::Inductor { l, i0, saturation } => match (key, saturation) {
            ("l", _) => Some(l),
            ("i0", _) => Some(i0),
            ("i_sat", Some(Saturation::SoftKnee { i_sat, .. })) => Some(i_sat),
            ("drop", Some(Saturation::SoftKnee { drop, .. })) => Some(drop),
            ("l_min", Some(Saturation::SoftKnee { l_min, .. })) => Some(l_min),
            ("gap", Some(Saturation::Core { path, .. })) => Some(&mut path.l_g),
            _ => None,
        },
        SymbolData::VoltageSource { waveform } | SymbolData::CurrentSource { waveform } => {
            waveform_field(waveform, key)
        }
        SymbolData::Switch { r_on, r_off, gate } => match key {
            "r_on" => Some(r_on),
            "r_off" => Some(r_off),
            _ => gate_field(gate, key),
        },
        SymbolData::Diode { r_on, r_off, v_f0 } => match key {
            "r_on" => Some(r_on),
            "r_off" => Some(r_off),
            "v_f0" => Some(v_f0),
            _ => None,
        },
        SymbolData::Thyristor {
            r_on,
            r_off,
            v_t0,
            t_q,
            firing,
        } => match key {
            "r_on" => Some(r_on),
            "r_off" => Some(r_off),
            "v_t0" => Some(v_t0),
            "t_q" => Some(t_q),
            "natural" => Some(&mut firing.natural),
            "f_line" => Some(&mut firing.f_line),
            "alpha" => Some(&mut firing.alpha),
            "width" => Some(&mut firing.width),
            _ => None,
        },
        SymbolData::Mosfet {
            r_on,
            r_off,
            gate,
            body_diode,
            ..
        } => match key {
            "r_on" => Some(r_on),
            "r_off" => Some(r_off),
            "body_r_on" => body_diode.as_mut().map(|d| &mut d.r_on),
            "body_v_f0" => body_diode.as_mut().map(|d| &mut d.v_f0),
            _ => gate_field(gate, key),
        },
        SymbolData::Igbt {
            r_on,
            r_off,
            v_ce0,
            gate,
            diode,
        } => match key {
            "r_on" => Some(r_on),
            "r_off" => Some(r_off),
            "v_ce0" => Some(v_ce0),
            "diode_r_on" => diode.as_mut().map(|d| &mut d.r_on),
            "diode_v_f0" => diode.as_mut().map(|d| &mut d.v_f0),
            _ => gate_field(gate, key),
        },
        SymbolData::Transformer { l_m, windings, .. } => {
            if key == "l_m" {
                return Some(l_m);
            }
            let (k, j) = WINDING
                .iter()
                .enumerate()
                .find_map(|(k, keys)| keys.iter().position(|x| *x == key).map(|j| (k, j)))?;
            let w = windings.get_mut(k)?;
            Some(match j {
                0 => &mut w.turns,
                1 => &mut w.r,
                2 => &mut w.l_leak,
                _ => &mut w.i0,
            })
        }
        SymbolData::Vcvs { gain } => (key == "gain").then_some(gain),
        SymbolData::Vccs { gm } => (key == "gm").then_some(gm),
        SymbolData::OpAmp { model: Some(m) } => match key {
            "a_ol" => Some(&mut m.a_ol),
            "gbw" => Some(&mut m.gbw),
            "r_out" => Some(&mut m.r_out),
            _ => None,
        },
        SymbolData::CmChoke(d) => match key {
            "l_m" => Some(&mut d.l_m),
            "l_leak" => Some(&mut d.l_leak),
            "r" => Some(&mut d.r),
            _ => None,
        },
        SymbolData::Lisn(an) => match key {
            "l" => Some(&mut an.l),
            "c_supply" => Some(&mut an.c_supply),
            "c_couple" => Some(&mut an.c_couple),
            "r_measure" => Some(&mut an.r_measure),
            "r_bleed" => Some(&mut an.r_bleed),
            _ => None,
        },
        SymbolData::ThermalResistor { r_th } => (key == "r_th").then_some(r_th),
        SymbolData::ThermalCapacitor { c_th } => (key == "c_th").then_some(c_th),
        SymbolData::HeatSource { p } => (key == "p").then_some(p),
        SymbolData::FixedTemperature { t } => (key == "t").then_some(t),
        SymbolData::OpAmp { model: None }
        | SymbolData::Ground
        | SymbolData::NetLabel { .. }
        | SymbolData::Probe
        | SymbolData::ThermalAmbient
        | SymbolData::DeviceHeat { .. } => None,
    }
}

/// The value of the numeric parameter `key` (one of [`symbol_parameters`]) of `symbol` in its
/// SI unit ([`symbol_parameter_unit`]); `None` for a key the symbol does not have (or that its
/// library part sets).
pub fn symbol_parameter(symbol: &Symbol, key: &str) -> Option<f64> {
    if !symbol_parameters(symbol).contains(&key) {
        return None;
    }
    field(&mut symbol.data.clone(), key).map(|x| *x)
}

/// SI unit symbol of the parameter `key` of `symbol`: that of the source for the levels of a
/// waveform (`"V"` or `"A"`), `"1"` for a dimensionless value (duty, phase of a gate as a
/// fraction of the period, turns, gain).
pub fn symbol_parameter_unit(symbol: &Symbol, key: &str) -> &'static str {
    let source = match &symbol.data {
        SymbolData::VoltageSource { .. } => Some("V"),
        SymbolData::CurrentSource { .. } => Some("A"),
        _ => None,
    };
    if let Some(level) = source {
        return match key {
            "t0" | "delay" | "width" | "period" => "s",
            "f" => "Hz",
            "phase" => "rad",
            _ => level,
        };
    }
    match key {
        "r" | "r_on" | "r_off" | "r_out" | "body_r_on" | "diode_r_on" | "r_measure" | "r_bleed" => {
            "Ω"
        }
        "c" | "c_supply" | "c_couple" => "F",
        "l" | "l_m" | "l_leak" | "l_min" => "H",
        "v0" | "v_f0" | "v_t0" | "v_ce0" | "body_v_f0" | "diode_v_f0" => "V",
        "i0" | "i_sat" => "A",
        "gap" => "m",
        "r_th" => "K/W",
        "c_th" => "J/K",
        "p" => "W",
        "t" | "t_ref" => "°C",
        "tc" => "1/K",
        "f_sw" | "sine_f_m" | "gbw" | "f_line" => "Hz",
        "t_dead" | "t_q" => "s",
        "sine_angle" | "natural" | "alpha" | "width" => "rad",
        "gm" => "S",
        k if k.ends_with("_l_leak") => "H",
        k if k.ends_with("_i0") => "A",
        k if k.starts_with('w') && k.ends_with("_r") => "Ω",
        _ => "1",
    }
}

/// Sets the numeric parameter `key` (one of [`symbol_parameters`]) of `symbol` to `value`
/// (SI unit of the key, finite). Ranges are checked when the circuit is built
/// ([`super::Schematic::validate`]).
///
/// Errors: a message naming the symbol for a key the symbol does not have (or that its
/// library part sets) or a non-finite value.
pub fn set_symbol_parameter(symbol: &mut Symbol, key: &str, value: f64) -> Result<(), String> {
    if !value.is_finite() {
        return Err(format!("{}.{key} = {value} is not finite", symbol.label()));
    }
    if !symbol_parameters(symbol).contains(&key) {
        return Err(format!(
            "{} has no parameter \"{key}\" to set (parameters: {})",
            symbol.label(),
            symbol_parameters(symbol).join(", ")
        ));
    }
    let label = symbol.label();
    let f = field(&mut symbol.data, key)
        .ok_or_else(|| format!("{label} has no parameter \"{key}\""))?;
    *f = value;
    Ok(())
}

/// Keys of the parasitics ([`super::Parasitics`]) that a symbol of this kind can have: `esr`,
/// `esl` of a capacitor, `c_par` of an inductor or common-mode choke, `r_par` of an inductor, `c_winding` of a transformer,
/// `c_case` of a switch, diode, MOSFET or IGBT.
///
/// They are kept apart from [`symbol_parameters`], because they do not act in the loss
/// calculation: a sweep over one would show no effect.
pub fn parasitic_parameters(kind: SymbolKind) -> &'static [&'static str] {
    match kind {
        SymbolKind::Capacitor => &["esr", "esl"],
        SymbolKind::Inductor => &["c_par", "r_par"],
        SymbolKind::CmChoke => &["c_par"],
        SymbolKind::Transformer => &["c_winding"],
        SymbolKind::Switch
        | SymbolKind::Diode
        | SymbolKind::Thyristor
        | SymbolKind::Mosfet
        | SymbolKind::Igbt => &["c_case"],
        _ => &[],
    }
}

/// SI unit symbol of the parasitic `key`.
pub fn parasitic_parameter_unit(key: &str) -> &'static str {
    match key {
        "esr" | "r_par" => "Ω",
        "esl" => "H",
        _ => "F",
    }
}

/// The parasitic `key` of `symbol` in its SI unit; `None` if it is not given or not a key of the
/// symbol ([`parasitic_parameters`]).
pub fn parasitic_parameter(symbol: &Symbol, key: &str) -> Option<f64> {
    if !parasitic_parameters(symbol.kind()).contains(&key) {
        return None;
    }
    let p = &symbol.parasitics;
    match key {
        "esr" => p.esr,
        "esl" => p.esl,
        "c_par" => p.c_par,
        "r_par" => p.r_par,
        "c_winding" => p.c_winding,
        _ => p.c_case,
    }
}

/// Sets the parasitic `key` of `symbol` to `value` (SI unit of the key, finite, ≥ 0); 0 removes
/// it.
///
/// Errors: a message naming the symbol for a key that it does not have or a value out of range.
pub fn set_parasitic_parameter(symbol: &mut Symbol, key: &str, value: f64) -> Result<(), String> {
    let label = symbol.label();
    if !parasitic_parameters(symbol.kind()).contains(&key) {
        return Err(format!("{label} has no parasitic \"{key}\""));
    }
    if !(value.is_finite() && value >= 0.0) {
        return Err(format!(
            "{label}.{key} = {value} must be finite and ≥ 0 (0: none)"
        ));
    }
    let p = &mut symbol.parasitics;
    let field = match key {
        "esr" => &mut p.esr,
        "esl" => &mut p.esl,
        "c_par" => &mut p.c_par,
        "r_par" => &mut p.r_par,
        "c_winding" => &mut p.c_winding,
        _ => &mut p.c_case,
    };
    *field = (value > 0.0).then_some(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::{AntiparallelDiode, GridPoint, Rotation};

    fn sym(data: SymbolData) -> Symbol {
        Symbol {
            name: "X1".into(),
            data,
            position: GridPoint::new(0, 0),
            rotation: Rotation::R0,
            mirror: false,
            part: None,
            parasitics: Default::default(),
        }
    }

    #[test]
    fn every_listed_key_can_be_set() {
        let gate = Pwm::new(100e3, 0.5);
        let d = Some(AntiparallelDiode {
            r_on: 0.01,
            v_f0: 0.7,
        });
        let all = [
            SymbolData::resistor(1.0),
            SymbolData::capacitor(1e-6, 0.0),
            SymbolData::inductor(1e-6, 0.0),
            SymbolData::Inductor {
                l: 1e-5,
                i0: 0.0,
                saturation: Some(Saturation::SoftKnee {
                    i_sat: 10.0,
                    drop: 0.2,
                    l_min: 1e-6,
                }),
            },
            SymbolData::Inductor {
                l: 1e-5,
                i0: 0.0,
                saturation: Some(Saturation::Core {
                    path: jouleon_core::passives::MagneticPath {
                        a_e: 1e-4,
                        l_e: 0.08,
                        mu_r: 2000.0,
                        l_g: 1e-3,
                        fringing_window: None,
                    },
                    turns: 10,
                    bias: jouleon_core::losses::PermeabilityBias::from_saturation(2000.0, 0.39)
                        .unwrap(),
                    i_max: 50.0,
                }),
            },
            SymbolData::VoltageSource {
                waveform: Waveform::Dc { value: 1.0 },
            },
            SymbolData::CurrentSource {
                waveform: Waveform::Sine {
                    offset: 0.0,
                    amplitude: 1.0,
                    f: 50.0,
                    phase: 0.0,
                },
            },
            SymbolData::Switch {
                r_on: 0.0,
                r_off: 1e9,
                gate: gate.clone(),
            },
            SymbolData::Diode {
                r_on: 0.0,
                r_off: 1e9,
                v_f0: 0.7,
            },
            SymbolData::Thyristor {
                r_on: 0.0,
                r_off: 1e9,
                v_t0: 1.0,
                t_q: 1e-4,
                firing: crate::schematic::Firing {
                    f_line: 50.0,
                    natural: 0.0,
                    alpha: 0.5,
                    width: 1.0,
                    follows: None,
                },
            },
            SymbolData::Mosfet {
                r_on: 0.0,
                r_off: 1e9,
                gate: gate.clone(),
                body_diode: d.clone(),
                synchronous_rectifier: false,
            },
            SymbolData::Igbt {
                r_on: 0.0,
                r_off: 1e9,
                v_ce0: 1.0,
                gate,
                diode: d,
            },
            SymbolData::Transformer {
                l_m: 1e-3,
                windings: vec![
                    crate::schematic::SymbolWinding {
                        turns: 1.0,
                        r: 0.0,
                        l_leak: 1e-6,
                        i0: 0.0,
                    };
                    3
                ],
                core: None,
            },
            SymbolData::CmChoke(crate::schematic::ChokeData {
                l_m: 1e-3,
                l_leak: 5e-6,
                r: 0.01,
                permeability: vec![],
                core: None,
            }),
            SymbolData::Vcvs { gain: 10.0 },
            SymbolData::Vccs { gm: 1e-3 },
            SymbolData::ThermalResistor { r_th: 1.0 },
            SymbolData::ThermalCapacitor { c_th: 1.0 },
            SymbolData::HeatSource { p: 1.0 },
            SymbolData::FixedTemperature { t: 40.0 },
            SymbolData::OpAmp {
                model: Some(jouleon_core::circuit::OpAmpModel {
                    a_ol: 1e5,
                    gbw: 1e6,
                    r_out: 10.0,
                }),
            },
        ];
        for data in all {
            let mut s = sym(data);
            for key in symbol_parameters(&s) {
                set_symbol_parameter(&mut s, key, 0.123).unwrap();
                let v = field(&mut s.data, key).unwrap();
                assert_eq!(*v, 0.123, "{key}");
                assert_eq!(symbol_parameter(&s, key), Some(0.123), "{key}");
            }
        }
    }

    /// A value without effect is not offered: the table replaces it.
    #[test]
    fn a_table_replaces_the_nominal_value() {
        let l = sym(SymbolData::Inductor {
            l: 1e-5,
            i0: 0.0,
            saturation: Some(Saturation::Apparent {
                i: vec![1.0, 2.0],
                l: vec![1e-5, 8e-6],
            }),
        });
        assert_eq!(symbol_parameters(&l), ["i0"]);
        let c = |bias| {
            sym(SymbolData::Capacitor {
                c: 1e-5,
                v0: 0.0,
                bias: Some(bias),
            })
        };
        let (v, ratio) = (vec![0.0, 10.0], vec![1.0, 0.5]);
        let relative = c(CapacitorBias::Derating { v, ratio });
        assert_eq!(symbol_parameters(&relative), ["c", "v0"]);
        let (v, q) = (vec![1.0, 2.0], vec![1e-5, 1.5e-5]);
        let absolute = c(CapacitorBias::Charge { v, q });
        assert_eq!(symbol_parameters(&absolute), ["v0"]);
    }

    #[test]
    fn unknown_key_and_part_owned_keys_are_rejected() {
        let mut s = sym(SymbolData::resistor(1.0));
        assert!(set_symbol_parameter(&mut s, "c", 1.0).is_err());
        assert!(set_symbol_parameter(&mut s, "r", f64::NAN).is_err());
        let mut m = sym(SymbolData::Mosfet {
            r_on: 0.01,
            r_off: 1e9,
            gate: Pwm::new(1e3, 0.5),
            body_diode: None,
            synchronous_rectifier: false,
        });
        m.part = Some("M1".into());
        assert!(set_symbol_parameter(&mut m, "r_on", 1.0).is_err());
        set_symbol_parameter(&mut m, "f_sw", 2e3).unwrap();
        assert!(!symbol_parameters(&m).contains(&"body_r_on"));
    }
}
