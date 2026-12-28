//! SPICE netlist writer: the inverse of [`crate::spice::parse`] on its subset.

use std::collections::BTreeSet;

use jouleon_core::circuit::{Circuit, ElementKind, NodeId, Pwm, Waveform};

use super::SchematicError;
use crate::spice::{card_name, Tran, IGBT_SUFFIX};

/// Writes `circuit` as a SPICE netlist that [`crate::spice::parse`] reads back to the same
/// circuit, with `title` as the title line (line breaks become blanks)
/// and an optional `.tran` card.
///
/// Mapping, the inverse of the import:
///
/// - Numbers in the shortest decimal form that parses to the same `f64`, so values come back
///   bit-exact. Two values pass through a division on import: the sine phase (degrees →
///   rad) and the gate of a switch that gets a new control source (f_sw = 1/per,
///   duty = pw/per, phase = td/per). For those the writer picks the decimal number that
///   gives the value back exactly when one exists within 64 ulps, else the nearest one, and
///   the value comes back within a few ulps (relative error ~1e-16).
/// - Node names are written in lower case (the import lowercases them); ground is `0`.
/// - Element names are kept when their first letter is the card letter (any case), else the
///   card letter and `_` are put in front (`HS` → `S_HS`, `HS.body` → `D_HS.body`); the
///   import then gives the prefixed name.
/// - `C`/`L` always carry `IC=`; sources are `DC`, `PULSE(v1 v2 td 0 0 pw per)`,
///   `SIN(vo va f 0 0 phase_deg)`, `PWL(…)`, or for a `Step` `PULSE(v0 v1 t0 0 0)` (pulse
///   width and period omitted: SPICE defaults both to TSTOP, so v1 holds to the end of the
///   run; t0 ≥ 0).
/// - An IGBT `Q1` becomes a switch `S_Q1 c q1#ce …` (RON = r_on, ROFF = r_off) in series
///   with a diode `D_Q1#ce q1#ce e` (RON = 0, ROFF = r_off, VF = v_ce0) over the inner node
///   `q1#ce`, with a gate control like a switch; the import merges the pair back (module docs
///   of [`crate::spice`], "IGBT mapping"). Its antiparallel diode `Q1.diode` is a normal diode
///   card `D_Q1.diode`.
/// - Each diode gets its own `.model … D(RON= ROFF= VF=)`.
/// - A switch gets a `.model … SW(RON= ROFF= VT= VH=0)` and control nodes: if the circuit
///   has a voltage source with a `Pulse` waveform whose import mapping gives exactly the
///   switch's gate, its terminals are the control nodes and VT is the middle of its two
///   levels (so a switch imported from SPICE keeps its control source and the round trip
///   import → export → import is exact). Otherwise a control source
///   `VG_<switch>` (node `g_<switch>`, PULSE 0 → 1 V, VT = 0.5 V) is added after the
///   elements; the re-imported circuit then has this extra source and node.
///
/// - A transformer winding k (element `T`, `T.2`, … of `Circuit::transformer`) becomes
///   `R_T.r<k> a x R_k` (only for R_k > 0), the leakage `L_T.s<k> x y L_σk IC=i0` and the
///   magnetizing inductor `L_T.m<k> y b n_k²·L_m NT=N_k IC=i0` (n_k = N_k/N_1, dot at its
///   first node), with internal nodes `t.x<k>`, `t.y<k>`; the transformer gets `K_T
///   L_T.m1 L_T.m2 1` (two windings) or one `K_T.<p><q> … 1` per pair of windings, after
///   the other cards. Coupling 1 between the magnetizing inductors plus explicit leakage is
///   exactly the model of the core (L_kj = L_m·n_k·n_j + δ_kj·L_σk); the import merges these
///   cards back into the transformer elements. The core data of a transformer is not
///   written (SPICE has no place for it).
///
/// # Errors
///
/// [`SchematicError::Unsupported`] naming the element for what the import cannot read:
/// `Step` waveforms with t0 < 0, gates with dead time or sine modulation or with phase + duty > 1,
/// names with blanks or `, ( ) = ;`, and node names `0`/`gnd` or names equal ignoring case.
pub fn write_spice(
    circuit: &Circuit,
    title: &str,
    tran: Option<&Tran>,
) -> Result<String, SchematicError> {
    circuit
        .validate()
        .map_err(|e| SchematicError::Unsupported(e.to_string()))?;
    let unsupported = |m: String| Err(SchematicError::Unsupported(m));
    let token_ok =
        |s: &str| !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || ",()=;".contains(c));

    // Node names.
    let mut node_names = Vec::with_capacity(circuit.nodes.len() + 1);
    node_names.push("0".to_string());
    let mut seen = BTreeSet::new();
    for n in &circuit.nodes {
        let l = n.to_lowercase();
        if !token_ok(&l) || l == "0" || l == "gnd" {
            return unsupported(format!(
                "node \"{n}\" cannot be written to SPICE (blank, separator, or a ground name)"
            ));
        }
        if !seen.insert(l.clone()) {
            return unsupported(format!(
                "node \"{n}\": node names must differ ignoring case in SPICE"
            ));
        }
        node_names.push(l);
    }
    let node = |id: NodeId| node_names[id.0].as_str();

    let mut cards = Vec::new();
    let mut models = Vec::new();
    let mut controls = Vec::new();
    let mut couplings = Vec::new();
    let mut el_names: BTreeSet<String> = BTreeSet::new();
    for (j, e) in circuit.elements.iter().enumerate() {
        if e.is_winding() {
            let w = write_winding(circuit, j, &node_names, &mut seen, &mut el_names)?;
            cards.extend(w.0);
            couplings.extend(w.1);
            continue;
        }
        if let ElementKind::Igbt {
            r_on,
            r_off,
            v_ce0,
            gate,
        } = &e.kind
        {
            // Switch + series diode over an inner node (module docs of `crate::spice`,
            // "IGBT mapping").
            if !token_ok(&e.name) {
                return unsupported(format!(
                    "{}: element names must not contain blanks or , ( ) = ;",
                    e.name
                ));
            }
            let s_name = card_name('S', &e.name);
            let d_name = card_name('D', &format!("{}{IGBT_SUFFIX}", e.name));
            for n in [&s_name, &d_name] {
                if !el_names.insert(n.to_ascii_lowercase()) {
                    return unsupported(format!(
                        "{}: element name \"{n}\" is used twice ignoring case",
                        e.name
                    ));
                }
            }
            let x = format!("{}{IGBT_SUFFIX}", e.name.to_lowercase());
            if !seen.insert(x.clone()) {
                return unsupported(format!(
                    "{}: inner node \"{x}\" of the IGBT exists already",
                    e.name
                ));
            }
            let (nc_p, nc_n, vt) = control(
                circuit,
                &e.name,
                gate,
                &node_names,
                &mut seen,
                &mut el_names,
                &mut controls,
            )?;
            let sm = format!("sm{}", models.len() + 1);
            models.push(format!(
                ".model {sm} SW(RON={} ROFF={} VT={} VH=0)",
                num(*r_on),
                num(*r_off),
                num(vt)
            ));
            let dm = format!("dm{}", models.len() + 1);
            models.push(format!(
                ".model {dm} D(RON=0 ROFF={} VF={})",
                num(*r_off),
                num(*v_ce0)
            ));
            cards.push(format!("{s_name} {} {x} {nc_p} {nc_n} {sm}", node(e.a)));
            cards.push(format!("{d_name} {x} {} {dm}", node(e.b)));
            continue;
        }
        let letter = match &e.kind {
            ElementKind::Resistor { .. } => 'R',
            ElementKind::Capacitor { .. } => 'C',
            ElementKind::Inductor { .. } => 'L',
            ElementKind::VoltageSource(_) => 'V',
            ElementKind::CurrentSource(_) => 'I',
            ElementKind::Switch { .. } => 'S',
            ElementKind::Diode { .. } => 'D',
            ElementKind::SaturableInductor { .. } | ElementKind::NonlinearCapacitor { .. } => {
                return unsupported(format!(
                    "{}: the SPICE subset has no saturating inductor and no voltage-dependent \
                     capacitor; give the part a constant value for the export",
                    e.name
                ))
            }
            _ => {
                return unsupported(format!(
                    "{}: this element kind has no card in the SPICE subset (supported: R, C, \
                     L, V, I, S, D, IGBT as S + D, transformer as L + K)",
                    e.name
                ))
            }
        };
        if !token_ok(&e.name) {
            return unsupported(format!(
                "{}: element names must not contain blanks or , ( ) = ;",
                e.name
            ));
        }
        let name = card_name(letter, &e.name);
        if !el_names.insert(name.to_ascii_lowercase()) {
            return unsupported(format!(
                "{}: element name \"{name}\" is used twice ignoring case",
                e.name
            ));
        }
        let (a, b) = (node(e.a), node(e.b));
        let card = match &e.kind {
            ElementKind::Resistor { r } => format!("{name} {a} {b} {}", num(*r)),
            ElementKind::Capacitor { c, v0 } => {
                format!("{name} {a} {b} {} IC={}", num(*c), num(*v0))
            }
            ElementKind::Inductor { l, i0 } => {
                format!("{name} {a} {b} {} IC={}", num(*l), num(*i0))
            }
            ElementKind::VoltageSource(w) | ElementKind::CurrentSource(w) => {
                format!("{name} {a} {b} {}", source(w, &e.name)?)
            }
            ElementKind::Diode { r_on, r_off, v_f0 } => {
                let m = format!("dm{}", models.len() + 1);
                models.push(format!(
                    ".model {m} D(RON={} ROFF={} VF={})",
                    num(*r_on),
                    num(*r_off),
                    num(*v_f0)
                ));
                format!("{name} {a} {b} {m}")
            }
            ElementKind::Switch { r_on, r_off, gate } => {
                let (nc_p, nc_n, vt) = control(
                    circuit,
                    &e.name,
                    gate,
                    &node_names,
                    &mut seen,
                    &mut el_names,
                    &mut controls,
                )?;
                let m = format!("sm{}", models.len() + 1);
                models.push(format!(
                    ".model {m} SW(RON={} ROFF={} VT={} VH=0)",
                    num(*r_on),
                    num(*r_off),
                    num(vt)
                ));
                format!("{name} {a} {b} {nc_p} {nc_n} {m}")
            }
            _ => return unsupported(format!("{}: unsupported element kind", e.name)),
        };
        cards.push(card);
    }
    let mut out = String::new();
    let title = title.replace(['\r', '\n'], " ");
    out.push_str(if title.trim().is_empty() {
        "jouleon netlist"
    } else {
        title.trim()
    });
    out.push('\n');
    for c in cards
        .iter()
        .chain(&controls)
        .chain(&couplings)
        .chain(&models)
    {
        out.push_str(c);
        out.push('\n');
    }
    if let Some(t) = tran {
        out.push_str(&format!(".tran {} {}", num(t.t_step), num(t.t_stop)));
        if t.t_start != 0.0 || t.t_max.is_some() {
            out.push_str(&format!(" {}", num(t.t_start)));
        }
        if let Some(m) = t.t_max {
            out.push_str(&format!(" {}", num(m)));
        }
        if t.uic {
            out.push_str(" UIC");
        }
        out.push('\n');
    }
    out.push_str(".end\n");
    Ok(out)
}

/// Cards of transformer winding `j` of `circuit` (module docs of [`write_spice`]) and, for
/// the last winding of its transformer, the `K` cards of the transformer.
fn write_winding(
    circuit: &Circuit,
    j: usize,
    node_names: &[String],
    seen: &mut BTreeSet<String>,
    el_names: &mut BTreeSet<String>,
) -> Result<(Vec<String>, Vec<String>), SchematicError> {
    let e = &circuit.elements[j];
    let unsupported = |m: String| Err(SchematicError::Unsupported(m));
    // The transformer element (winding 1) and the windings of the group in element order.
    let t = match &e.kind {
        ElementKind::Winding { transformer, .. } => circuit
            .elements
            .iter()
            .position(|o| &o.name == transformer)
            .unwrap_or(j),
        _ => j,
    };
    let base = &circuit.elements[t].name;
    let (l_m, turns_1) = match &circuit.elements[t].kind {
        ElementKind::Transformer { l_m, turns, .. } => (*l_m, *turns),
        _ => return unsupported(format!("{}: transformer element not found", e.name)),
    };
    let group: Vec<usize> = (0..circuit.elements.len())
        .filter(|&i| {
            i == t
                || matches!(&circuit.elements[i].kind,
                    ElementKind::Winding { transformer, .. } if transformer == base)
        })
        .collect();
    let k = group.iter().position(|&i| i == j).unwrap_or(0) + 1;
    let (turns, r, l_leak, i0) = match &e.kind {
        ElementKind::Transformer {
            turns,
            r,
            l_leak,
            i0,
            ..
        }
        | ElementKind::Winding {
            turns,
            r,
            l_leak,
            i0,
            ..
        } => (*turns, *r, *l_leak, *i0),
        _ => return unsupported(format!("{}: not a winding", e.name)),
    };
    if base
        .chars()
        .any(|c| c.is_whitespace() || ",()=;".contains(c))
        || base.is_empty()
    {
        return unsupported(format!(
            "{base}: element names must not contain blanks or , ( ) = ;"
        ));
    }
    let mut fresh_node = |n: String| -> Result<String, SchematicError> {
        if !seen.insert(n.clone()) {
            return Err(SchematicError::Unsupported(format!(
                "{}: internal node \"{n}\" of the winding exists already",
                e.name
            )));
        }
        Ok(n)
    };
    let mut fresh_name = |n: String| -> Result<String, SchematicError> {
        if !el_names.insert(n.to_ascii_lowercase()) {
            return Err(SchematicError::Unsupported(format!(
                "{}: element name \"{n}\" is used twice ignoring case",
                e.name
            )));
        }
        Ok(n)
    };
    let (a, b) = (node_names[e.a.0].clone(), node_names[e.b.0].clone());
    let lower = base.to_lowercase();
    let mut cards = Vec::new();
    let mut from = a;
    if r > 0.0 {
        let x = fresh_node(format!("{lower}.x{k}"))?;
        let name = fresh_name(format!("R_{base}.r{k}"))?;
        cards.push(format!("{name} {from} {x} {}", num(r)));
        from = x;
    }
    let y = fresh_node(format!("{lower}.y{k}"))?;
    let ls = fresh_name(format!("L_{base}.s{k}"))?;
    cards.push(format!("{ls} {from} {y} {} IC={}", num(l_leak), num(i0)));
    let lm = fresh_name(format!("L_{base}.m{k}"))?;
    let n = turns / turns_1;
    cards.push(format!(
        "{lm} {y} {b} {} NT={} IC={}",
        num(n * n * l_m),
        num(turns),
        num(i0)
    ));
    let mut ks = Vec::new();
    if k == group.len() {
        let m = |w: usize| format!("L_{base}.m{w}");
        if group.len() == 2 {
            ks.push(format!(
                "{} {} {} 1",
                fresh_name(format!("K_{base}"))?,
                m(1),
                m(2)
            ));
        } else {
            for p in 1..=group.len() {
                for q in p + 1..=group.len() {
                    let kn = fresh_name(format!("K_{base}.{p}{q}"))?;
                    ks.push(format!("{kn} {} {} 1", m(p), m(q)));
                }
            }
        }
    }
    Ok((cards, ks))
}

/// Shortest decimal form of a finite `v` that parses back to `v` (Rust's `Display` and
/// `LowerExp` both print the shortest round-trip digits).
fn num(v: f64) -> String {
    let a = v.abs();
    if v == 0.0 || (1e-3..1e6).contains(&a) {
        format!("{v}")
    } else {
        format!("{v:e}")
    }
}

/// A value `x` near `guess` (within 64 ulps) with `f(x) == target`, if there is one.
fn solve(target: f64, guess: f64, f: impl Fn(f64) -> f64) -> Option<f64> {
    if !guess.is_finite() {
        return None;
    }
    if f(guess) == target {
        return Some(guess);
    }
    let (mut up, mut down) = (guess, guess);
    for _ in 0..64 {
        up = up.next_up();
        down = down.next_down();
        if f(up) == target {
            return Some(up);
        }
        if f(down) == target {
            return Some(down);
        }
    }
    None
}

fn source(w: &Waveform, name: &str) -> Result<String, SchematicError> {
    Ok(match w {
        Waveform::Dc { value } => format!("DC {}", num(*value)),
        Waveform::Pulse {
            v_low,
            v_high,
            delay,
            width,
            period,
        } => format!(
            "PULSE({} {} {} 0 0 {} {})",
            num(*v_low),
            num(*v_high),
            num(*delay),
            num(*width),
            num(*period)
        ),
        Waveform::Sine {
            offset,
            amplitude,
            f,
            phase,
        } => {
            let deg =
                solve(*phase, phase.to_degrees(), f64::to_radians).unwrap_or(phase.to_degrees());
            format!(
                "SIN({} {} {} 0 0 {})",
                num(*offset),
                num(*amplitude),
                num(*f),
                num(deg)
            )
        }
        Waveform::Pwl { points } => {
            let v: Vec<String> = points
                .iter()
                .map(|(t, v)| format!("{} {}", num(*t), num(*v)))
                .collect();
            format!("PWL({})", v.join(" "))
        }
        Waveform::Step { v0, v1, t0 } => {
            if *t0 < 0.0 {
                return Err(SchematicError::Unsupported(format!(
                    "{name}: a Step at t0 < 0 has no SPICE PULSE form (the default pulse width \
                     TSTOP would end it before the run ends)"
                )));
            }
            // PW and PER omitted: both default to TSTOP, so v1 holds to the end of the run.
            format!("PULSE({} {} {} 0 0)", num(*v0), num(*v1), num(*t0))
        }
    })
}

/// The gate that [`crate::spice::parse`] derives from a control PULSE (module docs there).
fn gate_of_pulse(delay: f64, width: f64, period: f64, complementary: bool) -> Option<Pwm> {
    if !(width > 0.0 && width < period && delay + width <= period) {
        return None;
    }
    Some(Pwm {
        phase: delay / period,
        complementary,
        ..Pwm::new(1.0 / period, width / period)
    })
}

/// A voltage source of `circuit` that gives exactly `gate`: (nc+, nc−, VT). Both node
/// orders are tried (the reversed order negates the control voltage on import).
fn existing_control(circuit: &Circuit, gate: &Pwm) -> Option<(NodeId, NodeId, f64)> {
    circuit.elements.iter().find_map(|e| {
        let ElementKind::VoltageSource(Waveform::Pulse {
            v_low,
            v_high,
            delay,
            width,
            period,
        }) = &e.kind
        else {
            return None;
        };
        [(1.0, e.a, e.b), (-1.0, e.b, e.a)]
            .into_iter()
            .find_map(|(sign, p, n)| {
                // Control voltage outside (v_o) and inside (v_c) the pulse.
                let (v_o, v_c) = (sign * v_low, sign * v_high);
                if v_o == v_c {
                    return None;
                }
                let compl = v_o > v_c;
                let g = gate_of_pulse(*delay, *width, *period, compl)?;
                let vt = v_o + (v_c - v_o) / 2.0;
                // Import: on inside the pulse if v_c > VT and v_o <= VT, outside it if
                // v_o > VT and v_c <= VT.
                let ok = if compl {
                    v_o > vt && v_c <= vt
                } else {
                    v_c > vt && v_o <= vt
                };
                (g == *gate && ok).then_some((p, n, vt))
            })
    })
}

/// Control nodes and VT of switch `name` with `gate` (module docs of [`write_spice`]): an
/// existing PULSE source that gives the gate, else a new control source pushed to
/// `controls`.
fn control(
    circuit: &Circuit,
    name: &str,
    gate: &Pwm,
    node_names: &[String],
    seen: &mut BTreeSet<String>,
    el_names: &mut BTreeSet<String>,
    controls: &mut Vec<String>,
) -> Result<(String, String, f64), SchematicError> {
    Ok(match existing_control(circuit, gate) {
        Some((p, n, vt)) => (node_names[p.0].clone(), node_names[n.0].clone(), vt),
        None => {
            let (src, g) = new_control(circuit, name, gate, seen, el_names)?;
            seen.insert(g.clone());
            let src_name = src.split(' ').next().unwrap_or_default();
            el_names.insert(src_name.to_ascii_lowercase());
            controls.push(src);
            (g, "0".to_string(), 0.5)
        }
    })
}

/// A new control source for switch `name` with `gate`: (card, gate node name).
fn new_control(
    circuit: &Circuit,
    name: &str,
    gate: &Pwm,
    nodes: &BTreeSet<String>,
    elements: &BTreeSet<String>,
) -> Result<(String, String), SchematicError> {
    let bad = |m: &str| Err(SchematicError::Unsupported(format!("{name}: {m}")));
    if gate.t_dead != 0.0 {
        return bad("a gate with dead time has no SPICE PULSE form (t_dead must be 0)");
    }
    if gate.sine.is_some() {
        return bad("a sine-modulated gate has no SPICE PULSE form");
    }
    // Exact values where some decimal number gives them back, else the nearest ones.
    let p = solve(gate.f_sw, 1.0 / gate.f_sw, |p| 1.0 / p).unwrap_or(1.0 / gate.f_sw);
    let w = solve(gate.duty, gate.duty * p, |w| w / p).unwrap_or(gate.duty * p);
    let d = solve(gate.phase, gate.phase * p, |d| d / p).unwrap_or(gate.phase * p);
    if gate_of_pulse(d, w, p, gate.complementary).is_none() {
        return bad("the gate needs phase + duty <= 1 to be a SPICE PULSE");
    }
    let base = name.to_lowercase();
    let mut node = format!("g_{base}");
    let mut src = format!("VG_{name}");
    let mut k = 1;
    while nodes.contains(&node)
        || elements.contains(&src.to_ascii_lowercase())
        || circuit
            .elements
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case(&src))
    {
        k += 1;
        node = format!("g_{base}_{k}");
        src = format!("VG_{name}_{k}");
    }
    let (v1, v2) = if gate.complementary {
        (1.0, 0.0)
    } else {
        (0.0, 1.0)
    };
    let card = format!(
        "{src} {node} 0 PULSE({} {} {} 0 0 {} {})",
        num(v1),
        num(v2),
        num(d),
        num(w),
        num(p)
    );
    Ok((card, node))
}
