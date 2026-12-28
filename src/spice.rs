//! Import of a SPICE netlist subset into a [`jouleon_core::circuit::Circuit`].
//!
//! [`parse`] is a pure function on the netlist text (no file I/O). It maps cards to circuit
//! elements one to one, in netlist order; it holds no physics and checks only syntax and the
//! documented mappings. Element parameters are checked by `jouleon-core` (`Circuit::validate`)
//! per element, so a bad value is reported with its line.
//!
//! # Syntax
//!
//! - The **first line is the title** (SPICE convention), whatever it contains.
//! - `*` as the first character of a line: comment line. `;` starts a comment that runs to
//!   the end of the line (LTspice style).
//! - A line whose first character is `+` continues the previous card.
//! - Case-insensitive: card letters, keywords, model types and parameter names. Node names
//!   are compared case-insensitively and stored in lower case; `0` and `gnd` are ground.
//!   Element names keep their spelling and must be unique ignoring case.
//! - Separators: blanks, tabs, `,`, `(` and `)`; `key=value` may have blanks around `=`.
//! - `.end` ends the netlist; later lines are ignored.
//!
//! # Numbers
//!
//! A number with an optional scale suffix (case-insensitive): `f` 1e-15, `p` 1e-12, `n` 1e-9,
//! `u` (or `µ`, also as the Greek letter) 1e-6, `m` 1e-3, `k` 1e3, `meg` 1e6, `g` 1e9, `t` 1e12, followed by optional
//! letters that are ignored as units: `10uF` = 1e-5, `2.2mH` = 2.2e-3, `1kOhm` = 1e3,
//! `5V` = 5. As in SPICE, `M` is milli and `F` is femto: `1F` = 1e-15, `1M` = 1e-3. `mil` is
//! rejected (SPICE reads it as 25.4e-6 m, a length unit with no place in a netlist here).
//! See [`parse_value`].
//!
//! # Cards
//!
//! | Card | Maps to |
//! |------|---------|
//! | `Rname n+ n- value` | `ElementKind::Resistor` (Ω) |
//! | `Cname n+ n- value [IC=v0]` | `ElementKind::Capacitor`, v0 in V (default 0) |
//! | `Lname n+ n- value [IC=i0] [NT=turns]` | `ElementKind::Inductor`, i0 in A (default 0); `NT` only matters for a coupled inductor |
//! | `Kname L1 L2 [L3 L4] k` | coupled inductors → `ElementKind::Transformer` + `Winding`s (below) |
//! | `Vname n+ n- source` / `Iname n+ n- source` | `ElementKind::VoltageSource` / `CurrentSource` |
//! | `Sname n+ n- nc+ nc- model` | `ElementKind::Switch` with a `Pwm` gate (below) |
//! | `Dname anode cathode model` | `ElementKind::Diode` |
//! | `.model name SW(RON= ROFF= VT= VH=)` | switch model |
//! | `.model name D(RON= ROFF= VF=)` | diode model (`VFWD` is accepted for `VF`) |
//! | `.tran tstep tstop [tstart [tmax]] [UIC]` | [`Tran`] |
//!
//! Sources (`source`): nothing (DC 0), `[DC] value`, or one of
//!
//! - `PULSE(v1 v2 td tr tf pw per)`, all seven values, `tr = tf = 0` (the core pulse has
//!   ideal edges; use `PWL` for finite edges) → `Waveform::Pulse { v_low: v1, v_high: v2,
//!   delay: td, width: pw, period: per }`;
//! - `PULSE(v1 v2 td 0 0)`, five values, `td ≥ 0` → `Waveform::Step { v0: v1, v1: v2, t0: td }`.
//!   SPICE defaults the omitted pulse width and period to TSTOP (ngspice user manual, table
//!   of the pulse source: PW = PER = TSTOP), so v2 holds from td to the end of the run. Six
//!   values (a width without a period) are an error;
//! - `SIN(vo va freq [td [theta [phase]]])`, `td = theta = 0`, phase in degrees →
//!   `Waveform::Sine { offset: vo, amplitude: va, f: freq, phase: phase·π/180 }`;
//! - `PWL(t1 v1 t2 v2 …)` → `Waveform::Pwl` (constant outside the time range, as in SPICE).
//!
//! A DC value together with a transient function, `AC` specifications and further arguments
//! are errors.
//!
//! Model defaults (ngspice defaults for the switch): `SW` RON = 1 Ω, ROFF = 1e12 Ω, VT = 0 V,
//! VH = 0 V; `D` RON = 0 Ω (ideal), ROFF = 1e12 Ω, VF = 0 V. Other model parameters (`IS`,
//! `N`, `RS`, …) and other model types are errors.
//!
//! # Switch mapping (documented restriction)
//!
//! The core switch is driven by a gate signal, not by a node voltage. An `S` card is accepted
//! only when its control nodes (nc+, nc-) are exactly the two terminals of one voltage source
//! of the netlist (in either order; reversed order negates the control voltage) whose
//! waveform is a `PULSE` with `0 < pw < per` and `td + pw ≤ per`. With v_c the control
//! voltage inside the pulse and v_o outside it (both after the sign of the node order):
//!
//! - v_c > VT + VH and v_o ≤ VT − VH: on during the pulse,
//!   `Pwm { f_sw: 1/per, duty: pw/per, phase: td/per, t_dead: 0, complementary: false }`;
//! - v_o > VT + VH and v_c ≤ VT − VH: on outside the pulse, the same with
//!   `complementary: true`;
//! - otherwise (the switch would never toggle, or toggles inside the hysteresis band): error.
//!
//! The condition `td + pw ≤ per` makes the periodic gate equal to the pulse for every t ≥ 0
//! (before `td` the pulse is at v1 and the previous gate period has ended). The control
//! source stays in the circuit (it is part of the netlist); it drives no current.
//!
//! # Coupled inductors (documented mapping)
//!
//! `K` cards couple inductors (a card may list two or more; every pair of a group must be
//! coupled, all with the same k). A group of 2 to 4 coupled inductors becomes one transformer
//! (`Circuit::transformer` model: magnetizing inductance L_m referred to winding 1, leakage
//! and resistance per winding). The dot of a coupled inductor is its first node (n+). Winding
//! 1 is the winding whose cards come first; the transformer is named `T` when the coupled
//! inductors are called `L_T.m1`, `L_T.m2`, … (the export of
//! [`crate::schematic::write_spice`]), else after the first `K` card; winding k ≥ 2 is
//! `"{name}.{k}"`.
//!
//! - **k = 1** (ideal coupling, leakage explicit): each coupled inductor is the magnetizing
//!   inductance n_k²·L_m of winding k, so L_m is the value of winding 1's inductor. It needs
//!   an uncoupled inductor in series, sharing a node with it and nothing else (n+ side
//!   first): that is the leakage L_σk, its IC must equal the coupled inductor's IC (same
//!   current direction). A resistor called `R_T.r<k>` in series beyond the leakage (again over
//!   a node with nothing else) becomes the winding resistance; the inner nodes disappear. The
//!   winding runs from the far end of the chain to the other node of the coupled inductor.
//!   Turns: `NT=` on every coupled inductor gives N_k, and the values must then satisfy
//!   L_k = (N_k/N_1)²·L_1 (relative 1e-9); without `NT`, N_1 = 1 and N_k = √(L_k/L_1).
//! - **0 < k < 1**, two inductors L_1, L_2 (the usual coupled-inductor card): the inductance
//!   matrix [[L_1, M], [M, L_2]] with M = k·√(L_1·L_2) is the transformer with n = N_2/N_1
//!   (from `NT=` on both, else √(L_2/L_1)), L_m = M/n, L_σ1 = L_1 − L_m,
//!   L_σ2 = L_2 − n²·L_m (with n = √(L_2/L_1): L_σk = (1 − k)·L_k); resistance 0. A leakage
//!   ≤ 0 (an `NT` ratio far from √(L_2/L_1)) is an error. More than two inductors with k < 1
//!   are an error (not representable with one magnetizing inductance in general).
//!
//! # IGBT mapping (documented convention)
//!
//! SPICE has no IGBT card in this subset; [`crate::schematic::write_spice`] writes an IGBT
//! `Q1` (collector `c`, emitter `e`) as a switch in series with a diode over an inner node
//! `q1#ce`:
//!
//! ```text
//! S_Q1 c q1#ce ctl+ ctl- sm1        .model sm1 SW(RON=r_on ROFF=r_off VT=… VH=0)
//! D_Q1#ce q1#ce e dm1               .model dm1 D(RON=0 ROFF=r_off VF=v_ce0)
//! ```
//!
//! (card names follow the export rule: kept when they start with the card letter, else the
//! letter and `_` in front). On import a diode whose name ends in `#ce` (any case) and whose
//! anode is a node with exactly two terminals (it and the cathode of a switch, control nodes
//! counted) merges with that switch into one `ElementKind::Igbt` when the switch is called
//! `<n>` or `S_<n>` for the diode name `<n>#ce` or `D_<n>#ce`: collector = switch n+, emitter =
//! diode cathode, `r_on` = switch RON + diode RON, `r_off` = switch ROFF (the diode's ROFF is
//! not used), `v_ce0` = diode VF, gate from the switch's control source. The IGBT is named
//! `<n>` (unless another element has that name; then the switch's name), and a diode
//! `D_<n>.diode` becomes `<n>.diode` (the antiparallel diode of `Circuit::igbt`). In a SPICE
//! simulator the pair is the same piecewise-linear device: forward only, on with the gate,
//! v_ce = V_F + R_on·i.
//!
//! Any other card (`E`, `F`, `G`, `H`, `M`, `Q`, `X`, `.subckt`, `.include`, `.param`,
//! `.ic`, `.options`, …) is an error naming its line.

use jouleon_core::circuit::{
    Circuit, ElementKind, InitialCondition, IntegrationMethod, NodeId, Pwm, SwitchingOptions,
    TransientOptions, Waveform,
};

/// A netlist imported by [`parse`].
#[derive(Debug, Clone, PartialEq)]
pub struct SpiceNetlist {
    /// The title line (first line), trimmed.
    pub title: String,
    /// The circuit: nodes in order of first appearance, elements in card order.
    pub circuit: Circuit,
    /// The `.tran` card, if any.
    pub tran: Option<Tran>,
}

/// A `.tran tstep tstop [tstart [tmax]] [UIC]` card (all times in s).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tran {
    /// Print / suggested step `tstep` in s.
    pub t_step: f64,
    /// End time `tstop` in s.
    pub t_stop: f64,
    /// Start of the output `tstart` in s (default 0).
    pub t_start: f64,
    /// Largest step `tmax` in s, if given.
    pub t_max: Option<f64>,
    /// `UIC`: start from the element initial conditions (`IC=`) instead of the DC operating
    /// point.
    pub uic: bool,
}

impl Tran {
    /// The step that the options below use: `tmax` if given, else `tstep` (s).
    pub fn h(&self) -> f64 {
        self.t_max.unwrap_or(self.t_step)
    }

    /// Fixed-step options for `Circuit::transient`: t_stop = `tstop`, h = [`Tran::h`],
    /// `method`, initial state `InitialCondition::Elements` with `UIC`, else
    /// `InitialCondition::OperatingPoint`.
    ///
    /// Errors with `jouleon_core::Error::InvalidParameter` for `tstart` ≠ 0 (the fixed-step
    /// analysis records from t = 0).
    pub fn transient_options(
        &self,
        method: IntegrationMethod,
    ) -> jouleon_core::Result<TransientOptions> {
        if self.t_start != 0.0 {
            return Err(jouleon_core::Error::InvalidParameter(format!(
                ".tran tstart = {} s: the fixed-step transient records from 0 s",
                self.t_start
            )));
        }
        Ok(TransientOptions {
            t_stop: self.t_stop,
            h: self.h(),
            method,
            initial: if self.uic {
                InitialCondition::Elements
            } else {
                InitialCondition::OperatingPoint
            },
        })
    }

    /// Options for `Circuit::switching_transient`: `SwitchingOptions::new(tstop, h)` with
    /// `record_from` = `tstart`.
    pub fn switching_options(&self) -> SwitchingOptions {
        SwitchingOptions {
            record_from: self.t_start,
            ..SwitchingOptions::new(self.t_stop, self.h())
        }
    }
}

/// A netlist error at `line` (1-based) and `column` (1-based, in characters).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpiceError {
    /// Line number, 1-based.
    pub line: usize,
    /// Column, 1-based, in characters.
    pub column: usize,
    /// What is wrong.
    pub message: String,
}

impl std::fmt::Display for SpiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "line {}, column {}: {}",
            self.line, self.column, self.message
        )
    }
}

impl std::error::Error for SpiceError {}

/// Parses a SPICE number with scale suffix and optional trailing unit letters (module docs).
/// `None` for anything else, including non-finite values and `mil`.
pub fn parse_value(s: &str) -> Option<f64> {
    let lower = s.to_lowercase();
    let b = lower.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let mut digits = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    let mantissa = &lower[..i];
    let mut exp: i32 = 0;
    if i < b.len() && b[i] == b'e' {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let start = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > start {
            // Saturate absurd exponents; the result is then rejected as non-finite or 0.
            exp = lower[i + 1..j]
                .parse::<i32>()
                .unwrap_or(if b[i + 1] == b'-' { -100_000 } else { 100_000 });
            i = j;
        }
    }
    let rest = &lower[i..];
    let (scale, unit) = if let Some(u) = rest.strip_prefix("meg") {
        (6, u)
    } else if rest.starts_with("mil") {
        return None;
    } else if let Some(u) = rest.strip_prefix(['µ', 'μ']) {
        // The micro sign U+00B5 and the Greek letter U+03BC look the same.
        (-6, u)
    } else {
        let scale = match rest.chars().next() {
            Some('f') => Some(-15),
            Some('p') => Some(-12),
            Some('n') => Some(-9),
            Some('u') => Some(-6),
            Some('m') => Some(-3),
            Some('k') => Some(3),
            Some('g') => Some(9),
            Some('t') => Some(12),
            _ => None,
        };
        match scale {
            Some(e) => (e, &rest[1..]),
            None => (0, rest),
        }
    };
    if !unit.chars().all(|c| c.is_alphabetic()) {
        return None;
    }
    // Decimal scaling in the exponent, so that `10u` is exactly the double nearest 1e-5.
    let v: f64 = format!("{mantissa}e{}", exp.saturating_add(scale))
        .parse()
        .ok()?;
    v.is_finite().then_some(v)
}

/// A token with its 1-based position.
#[derive(Debug, Clone)]
struct Tok {
    text: String,
    line: usize,
    col: usize,
}

impl Tok {
    fn err(&self, message: impl Into<String>) -> SpiceError {
        SpiceError {
            line: self.line,
            column: self.col,
            message: message.into(),
        }
    }

    fn lower(&self) -> String {
        self.text.to_lowercase()
    }

    fn is(&self, word: &str) -> bool {
        self.text.eq_ignore_ascii_case(word)
    }

    fn num(&self) -> Result<f64, SpiceError> {
        parse_value(&self.text)
            .ok_or_else(|| self.err(format!("\"{}\" is not a number", self.text)))
    }
}

/// Splits one physical line (comment already removed) into tokens; `=` is a token.
fn tokenize(line: &str, line_no: usize, out: &mut Vec<Tok>) {
    let mut cur = String::new();
    let mut start = 0;
    let flush = |cur: &mut String, start: usize, out: &mut Vec<Tok>| {
        if !cur.is_empty() {
            out.push(Tok {
                text: std::mem::take(cur),
                line: line_no,
                col: start,
            });
        }
    };
    for (k, c) in line.chars().enumerate() {
        let col = k + 1;
        if c.is_whitespace() || matches!(c, ',' | '(' | ')') {
            flush(&mut cur, start, out);
        } else if c == '=' {
            flush(&mut cur, start, out);
            out.push(Tok {
                text: "=".into(),
                line: line_no,
                col,
            });
        } else {
            if cur.is_empty() {
                start = col;
            }
            cur.push(c);
        }
    }
    flush(&mut cur, start, out);
}

/// Logical cards (continuations joined) after the title line, up to `.end`.
fn cards(text: &str) -> Result<(String, Vec<Vec<Tok>>), SpiceError> {
    let mut lines = text.lines();
    let title = lines.next().unwrap_or("").trim().to_string();
    let mut cards: Vec<Vec<Tok>> = Vec::new();
    for (k, raw) in lines.enumerate() {
        let line_no = k + 2;
        if raw.starts_with('*') {
            continue;
        }
        let code = raw.split(';').next().unwrap_or("");
        let (cont, body) = match code.strip_prefix('+') {
            Some(b) => (true, b),
            None => (false, code),
        };
        let mut toks = Vec::new();
        // Columns count from the start of the physical line.
        tokenize(body, line_no, &mut toks);
        if cont {
            for t in &mut toks {
                t.col += 1;
            }
        }
        if toks.is_empty() {
            continue;
        }
        if cont {
            match cards.last_mut() {
                Some(c) => c.extend(toks),
                None => {
                    return Err(SpiceError {
                        line: line_no,
                        column: 1,
                        message: "continuation line (+) without a card to continue".into(),
                    })
                }
            }
            continue;
        }
        if toks[0].is(".end") {
            break;
        }
        cards.push(toks);
    }
    Ok((title, cards))
}

/// `key = value` pairs of `toks`.
fn params(toks: &[Tok]) -> Result<Vec<(&Tok, f64)>, SpiceError> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let key = &toks[i];
        match (toks.get(i + 1), toks.get(i + 2)) {
            (Some(eq), Some(v)) if eq.text == "=" => {
                out.push((key, v.num()?));
                i += 3;
            }
            _ => return Err(key.err(format!("expected key=value, found \"{}\"", key.text))),
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy)]
enum Model {
    Switch {
        r_on: f64,
        r_off: f64,
        vt: f64,
        vh: f64,
    },
    Diode {
        r_on: f64,
        r_off: f64,
        v_f0: f64,
    },
}

fn parse_model(card: &[Tok]) -> Result<(String, Model), SpiceError> {
    let (name, kind) = match (card.get(1), card.get(2)) {
        (Some(n), Some(k)) => (n, k),
        _ => return Err(card[0].err(".model needs a name and a type")),
    };
    let ps = params(&card[3..])?;
    let get = |keys: &[&str], default: f64| {
        ps.iter()
            .rev()
            .find(|(k, _)| keys.iter().any(|w| k.is(w)))
            .map_or(default, |(_, v)| *v)
    };
    let allowed: &[&str] = if kind.is("sw") {
        &["ron", "roff", "vt", "vh"]
    } else if kind.is("d") {
        &["ron", "roff", "vf", "vfwd"]
    } else {
        return Err(kind.err(format!(
            "unsupported model type \"{}\" (supported: SW, D)",
            kind.text
        )));
    };
    if let Some((k, _)) = ps.iter().find(|(k, _)| !allowed.iter().any(|w| k.is(w))) {
        return Err(k.err(format!(
            "unsupported {} model parameter \"{}\" (supported: {})",
            kind.text.to_uppercase(),
            k.text,
            allowed.join(", ").to_uppercase()
        )));
    }
    let model = if kind.is("sw") {
        Model::Switch {
            r_on: get(&["ron"], 1.0),
            r_off: get(&["roff"], 1e12),
            vt: get(&["vt"], 0.0),
            vh: get(&["vh"], 0.0),
        }
    } else {
        Model::Diode {
            r_on: get(&["ron"], 0.0),
            r_off: get(&["roff"], 1e12),
            v_f0: get(&["vf", "vfwd"], 0.0),
        }
    };
    Ok((name.lower(), model))
}

fn parse_tran(card: &[Tok]) -> Result<Tran, SpiceError> {
    let mut rest = &card[1..];
    let uic = rest.last().is_some_and(|t| t.is("uic"));
    if uic {
        rest = &rest[..rest.len() - 1];
    }
    if !(2..=4).contains(&rest.len()) {
        return Err(card[0].err(".tran needs tstep tstop [tstart [tmax]] [UIC]"));
    }
    let v = rest.iter().map(Tok::num).collect::<Result<Vec<_>, _>>()?;
    Ok(Tran {
        t_step: v[0],
        t_stop: v[1],
        t_start: v.get(2).copied().unwrap_or(0.0),
        t_max: v.get(3).copied(),
        uic,
    })
}

/// Exactly `n` numbers from `toks`, else an error at `at`.
fn numbers(
    toks: &[Tok],
    at: &Tok,
    what: &str,
    n: std::ops::RangeInclusive<usize>,
) -> Result<Vec<f64>, SpiceError> {
    if !n.contains(&toks.len()) {
        return Err(at.err(format!(
            "{what} needs {} to {} values, found {}",
            n.start(),
            n.end(),
            toks.len()
        )));
    }
    toks.iter().map(Tok::num).collect()
}

fn parse_source(card: &[Tok]) -> Result<Waveform, SpiceError> {
    let spec = &card[3..];
    let Some(first) = spec.first() else {
        return Ok(Waveform::Dc { value: 0.0 });
    };
    let mut i = 0;
    let mut dc = None;
    if first.is("dc") {
        let v = spec.get(1).ok_or_else(|| first.err("DC needs a value"))?;
        dc = Some(v.num()?);
        i = 2;
    } else if parse_value(&first.text).is_some() {
        dc = Some(first.num()?);
        i = 1;
    }
    let Some(f) = spec.get(i) else {
        return Ok(Waveform::Dc {
            value: dc.unwrap_or(0.0),
        });
    };
    if dc.is_some() {
        return Err(f.err(format!(
            "\"{}\" after a DC value: give either a DC value or one transient function",
            f.text
        )));
    }
    let args = &spec[i + 1..];
    if f.is("pulse") {
        let v = numbers(
            args,
            f,
            "PULSE (v1 v2 td tr tf pw per, or v1 v2 td 0 0 for a step)",
            5..=7,
        )?;
        if v.len() == 6 {
            return Err(f.err(
                "PULSE with a width but no period is a single pulse, not supported (give all \
                 seven values, or v1 v2 td 0 0 for a step)",
            ));
        }
        if v[3] != 0.0 || v[4] != 0.0 {
            return Err(f.err(
                "PULSE rise and fall times must be 0 (the core pulse has ideal edges; use PWL \
                 for finite edges)",
            ));
        }
        if v.len() == 5 {
            // PW and PER default to TSTOP (ngspice manual, pulse source table): the level v2
            // holds from td to the end of the run, a step, as long as td >= 0.
            if v[2] < 0.0 {
                return Err(f.err("PULSE step (v1 v2 td 0 0) needs td >= 0"));
            }
            return Ok(Waveform::Step {
                v0: v[0],
                v1: v[1],
                t0: v[2],
            });
        }
        Ok(Waveform::Pulse {
            v_low: v[0],
            v_high: v[1],
            delay: v[2],
            width: v[5],
            period: v[6],
        })
    } else if f.is("sin") {
        let v = numbers(args, f, "SIN (vo va freq [td [theta [phase]]])", 3..=6)?;
        if v.get(3).is_some_and(|x| *x != 0.0) || v.get(4).is_some_and(|x| *x != 0.0) {
            return Err(f.err("SIN delay td and damping theta must be 0"));
        }
        Ok(Waveform::Sine {
            offset: v[0],
            amplitude: v[1],
            f: v[2],
            phase: v.get(5).copied().unwrap_or(0.0).to_radians(),
        })
    } else if f.is("pwl") {
        if args.is_empty() || !args.len().is_multiple_of(2) {
            return Err(f.err("PWL needs pairs of time and value"));
        }
        let v = args.iter().map(Tok::num).collect::<Result<Vec<_>, _>>()?;
        Ok(Waveform::Pwl {
            points: v.chunks(2).map(|p| (p[0], p[1])).collect(),
        })
    } else {
        Err(f.err(format!(
            "unsupported source specification \"{}\" (supported: DC, PULSE, SIN, PWL)",
            f.text
        )))
    }
}

/// An element before node ids are assigned and switches are resolved.
struct Pending {
    name: String,
    nodes: (String, String),
    kind: PendingKind,
    at: Tok,
    /// `NT=` (turns) of an `L` card.
    nt: Option<f64>,
}

/// A `K` card: coupled inductor names and the coupling coefficient.
struct Coupling {
    inductors: Vec<Tok>,
    k: f64,
    at: Tok,
}

enum PendingKind {
    Ready(ElementKind),
    Switch {
        control: (String, String),
        model: Tok,
    },
    Diode {
        model: Tok,
    },
}

fn node_name(t: &Tok) -> String {
    let n = t.lower();
    if n == "gnd" {
        "0".into()
    } else {
        n
    }
}

/// Parses a netlist (module docs). Never panics on bad input.
///
/// # Errors
///
/// [`SpiceError`] with line and column for syntax errors, unsupported cards, unknown or
/// duplicate models, duplicate element names, switches outside the documented mapping, and
/// element values that `jouleon-core` rejects (`Circuit::validate` per element).
pub fn parse(text: &str) -> Result<SpiceNetlist, SpiceError> {
    let (title, cards) = cards(text)?;
    let mut models: Vec<(String, Model, Tok)> = Vec::new();
    let mut tran: Option<Tran> = None;
    let mut pending: Vec<Pending> = Vec::new();
    let mut couplings: Vec<Coupling> = Vec::new();
    for card in &cards {
        let head = &card[0];
        let lower = head.lower();
        if lower.starts_with('.') {
            match lower.as_str() {
                ".model" => {
                    let (name, m) = parse_model(card)?;
                    if models.iter().any(|(n, _, _)| *n == name) {
                        return Err(card[1].err(format!("model \"{name}\" is defined twice")));
                    }
                    models.push((name, m, card[1].clone()));
                }
                ".tran" => {
                    if tran.is_some() {
                        return Err(head.err("second .tran card"));
                    }
                    tran = Some(parse_tran(card)?);
                }
                _ => {
                    return Err(head.err(format!(
                        "unsupported directive \"{}\" (supported: .model, .tran, .end)",
                        head.text
                    )))
                }
            }
            continue;
        }
        let letter = lower.chars().next().unwrap_or(' ');
        if !"rclvisdk".contains(letter) {
            return Err(head.err(format!(
                "unsupported card \"{}\" (supported elements: R, C, L, V, I, S, D, K)",
                head.text
            )));
        }
        if pending
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(&head.text))
            || couplings.iter().any(|c| c.at.is(&head.text))
        {
            return Err(head.err(format!("element name \"{}\" is used twice", head.text)));
        }
        if letter == 'k' {
            if card.len() < 4 {
                return Err(head.err(format!(
                    "card \"{}\" needs at least two inductor names and a coupling coefficient",
                    head.text
                )));
            }
            let k = card[card.len() - 1].num()?;
            couplings.push(Coupling {
                inductors: card[1..card.len() - 1].to_vec(),
                k,
                at: head.clone(),
            });
            continue;
        }
        let (n_min, n_max) = match letter {
            'r' => (4, 4),
            'c' => (4, 7),
            // `IC=i0` and `NT=turns`: three fields each.
            'l' => (4, 10),
            's' => (6, 6),
            'd' => (4, 4),
            _ => (3, usize::MAX),
        };
        if card.len() < n_min.max(3) || card.len() > n_max {
            let at = card.get(n_max).unwrap_or(head);
            return Err(at.err(format!(
                "card \"{}\" has {} fields, expected {}",
                head.text,
                card.len(),
                if n_min == n_max {
                    n_min.to_string()
                } else if n_max == usize::MAX {
                    format!("at least {n_min}")
                } else {
                    format!("{n_min} to {n_max}")
                }
            )));
        }
        let nodes = (node_name(&card[1]), node_name(&card[2]));
        let mut nt = None;
        let kind = match letter {
            'r' => PendingKind::Ready(ElementKind::Resistor { r: card[3].num()? }),
            'c' | 'l' => {
                let value = card[3].num()?;
                let ps = params(&card[4..])?;
                let nt_ok = letter == 'l';
                if let Some((k, _)) = ps
                    .iter()
                    .find(|(k, _)| !(k.is("ic") || nt_ok && k.is("nt")))
                {
                    return Err(k.err(format!(
                        "unsupported parameter \"{}\" (supported: IC{})",
                        k.text,
                        if nt_ok { ", NT" } else { "" }
                    )));
                }
                let ic = ps
                    .iter()
                    .rev()
                    .find(|(k, _)| k.is("ic"))
                    .map_or(0.0, |(_, v)| *v);
                nt = ps.iter().rev().find(|(k, _)| k.is("nt")).map(|(_, v)| *v);
                PendingKind::Ready(if letter == 'c' {
                    ElementKind::Capacitor { c: value, v0: ic }
                } else {
                    ElementKind::Inductor { l: value, i0: ic }
                })
            }
            'v' => PendingKind::Ready(ElementKind::VoltageSource(parse_source(card)?)),
            'i' => PendingKind::Ready(ElementKind::CurrentSource(parse_source(card)?)),
            's' => PendingKind::Switch {
                control: (node_name(&card[3]), node_name(&card[4])),
                model: card[5].clone(),
            },
            _ => PendingKind::Diode {
                model: card[3].clone(),
            },
        };
        pending.push(Pending {
            name: head.text.clone(),
            nodes,
            kind,
            at: head.clone(),
            nt,
        });
    }

    let model = |t: &Tok| {
        models
            .iter()
            .find(|(n, _, _)| *n == t.lower())
            .map(|(_, m, _)| *m)
            .ok_or_else(|| t.err(format!("unknown model \"{}\"", t.text)))
    };
    let mut kinds = Vec::with_capacity(pending.len());
    for p in &pending {
        kinds.push(match &p.kind {
            PendingKind::Ready(k) => k.clone(),
            PendingKind::Diode { model: m } => match model(m)? {
                Model::Diode { r_on, r_off, v_f0 } => ElementKind::Diode { r_on, r_off, v_f0 },
                Model::Switch { .. } => {
                    return Err(m.err(format!("model \"{}\" is a switch, not a diode", m.text)))
                }
            },
            PendingKind::Switch { control, model: m } => {
                let Model::Switch {
                    r_on,
                    r_off,
                    vt,
                    vh,
                } = model(m)?
                else {
                    return Err(m.err(format!("model \"{}\" is a diode, not a switch", m.text)));
                };
                let gate = switch_gate(p, control, vt, vh, &pending)?;
                ElementKind::Switch { r_on, r_off, gate }
            }
        });
    }

    let items = merge_transformers(&pending, kinds, &couplings)?;
    let items = merge_igbts(items, &pending);
    let mut circuit = Circuit::new();
    let mut winding_tok: Option<Tok> = None;
    for it in items {
        let mut id = |n: &str| {
            if n == "0" {
                NodeId::GROUND
            } else {
                circuit.node(n).unwrap_or_else(|| circuit.add_node(n))
            }
        };
        let (a, b) = (id(&it.nodes.0), id(&it.nodes.1));
        let winding = matches!(
            it.kind,
            ElementKind::Transformer { .. } | ElementKind::Winding { .. }
        );
        circuit.add(&it.name, a, b, it.kind);
        if winding {
            // Checked with its transformer after the loop.
            winding_tok.get_or_insert(it.at);
            continue;
        }
        // Check this element alone so that the error names its line.
        let mut one = Circuit {
            nodes: circuit.nodes.clone(),
            elements: Vec::new(),
        };
        one.elements
            .push(circuit.elements[circuit.elements.len() - 1].clone());
        one.validate().map_err(|e| it.at.err(e.to_string()))?;
    }
    if let Some(tok) = winding_tok {
        circuit.validate().map_err(|e| tok.err(e.to_string()))?;
    }
    Ok(SpiceNetlist {
        title,
        circuit,
        tran,
    })
}

/// One element of the imported circuit, in card order.
struct Item {
    name: String,
    nodes: (String, String),
    kind: ElementKind,
    at: Tok,
}

/// One winding found by [`merge_transformers`].
struct FoundWinding {
    /// Smallest card index of its cards (position in the circuit).
    pos: usize,
    nodes: (String, String),
    turns: Option<f64>,
    /// Magnetizing inductance of the winding alone (k = 1) or self-inductance (k < 1), H.
    l: f64,
    r: f64,
    l_leak: f64,
    i0: f64,
    /// Name of the magnetizing inductor card.
    name: String,
}

/// Relative tolerance of the `NT=` consistency check L_k = (N_k/N_1)²·L_1.
const NT_REL_TOL: f64 = 1e-9;

/// Replaces coupled inductors (`K` cards) by transformer elements (module docs, "Coupled
/// inductors"); the other cards pass through in order.
fn merge_transformers(
    pending: &[Pending],
    kinds: Vec<ElementKind>,
    couplings: &[Coupling],
) -> Result<Vec<Item>, SpiceError> {
    let pass = |p: &Pending, kind: ElementKind| Item {
        name: p.name.clone(),
        nodes: p.nodes.clone(),
        kind,
        at: p.at.clone(),
    };
    if couplings.is_empty() {
        return Ok(pending.iter().zip(kinds).map(|(p, k)| pass(p, k)).collect());
    }
    let inductor = |t: &Tok| -> Result<usize, SpiceError> {
        pending
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(&t.text))
            .filter(|&j| matches!(kinds[j], ElementKind::Inductor { .. }))
            .ok_or_else(|| t.err(format!("\"{}\" is not an inductor of the netlist", t.text)))
    };
    // Groups of coupled inductors (union-find over card indices).
    let n = pending.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut coupled = vec![false; n];
    let mut pairs: Vec<(usize, usize, f64, &Tok)> = Vec::new();
    for c in couplings {
        if !(c.k > 0.0 && c.k <= 1.0) {
            return Err(c
                .at
                .err(format!("coupling coefficient {} must be in (0, 1]", c.k)));
        }
        let js = c
            .inductors
            .iter()
            .map(inductor)
            .collect::<Result<Vec<_>, _>>()?;
        for (x, &a) in js.iter().enumerate() {
            coupled[a] = true;
            for &b in &js[x + 1..] {
                if a == b {
                    return Err(c.at.err("an inductor is coupled with itself"));
                }
                pairs.push((a.min(b), a.max(b), c.k, &c.at));
                let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
                parent[ra.max(rb)] = ra.min(rb);
            }
        }
    }
    // Terminal count per node (over the element cards).
    let mut count: std::collections::BTreeMap<&str, usize> = Default::default();
    for p in pending {
        *count.entry(p.nodes.0.as_str()).or_default() += 1;
        *count.entry(p.nodes.1.as_str()).or_default() += 1;
    }
    let internal = |node: &str| node != "0" && count.get(node).copied() == Some(2);
    // The other card at an internal node.
    let other_at = |node: &str, not: usize| {
        pending
            .iter()
            .enumerate()
            .find(|(j, p)| *j != not && (p.nodes.0 == node || p.nodes.1 == node))
            .map(|(j, _)| j)
    };
    let mut consumed = vec![false; n];
    let mut groups: Vec<(usize, Vec<FoundWinding>, &Tok, f64)> = Vec::new();
    for g in 0..n {
        if !coupled[g] || root(&mut parent, g) != g {
            continue;
        }
        let members: Vec<usize> = (0..n)
            .filter(|&j| coupled[j] && root(&mut parent, j) == g)
            .collect();
        let gp: Vec<&(usize, usize, f64, &Tok)> =
            pairs.iter().filter(|p| members.contains(&p.0)).collect();
        let at = gp[0].3;
        let k = gp[0].2;
        if gp.iter().any(|p| p.2 != k) {
            return Err(at.err("all couplings of one transformer must have the same K"));
        }
        let w = members.len();
        if w > jouleon_core::circuit::MAX_WINDINGS {
            return Err(at.err(format!(
                "at most {} coupled inductors per transformer",
                jouleon_core::circuit::MAX_WINDINGS
            )));
        }
        for (x, &a) in members.iter().enumerate() {
            for &b in &members[x + 1..] {
                if !gp.iter().any(|p| p.0 == a && p.1 == b) {
                    return Err(at.err(format!(
                        "{} and {} must be coupled with each other too (every pair of a \
                         transformer's inductors)",
                        pending[a].name, pending[b].name
                    )));
                }
            }
        }
        let l_of = |j: usize| match kinds[j] {
            ElementKind::Inductor { l, i0 } => (l, i0),
            _ => (0.0, 0.0),
        };
        let mut found = Vec::new();
        if k < 1.0 {
            if w != 2 {
                return Err(at.err(
                    "a coupling K < 1 is supported for two inductors only (use K = 1 with \
                     explicit leakage inductors for more windings)",
                ));
            }
            for &j in &members {
                let (l, i0) = l_of(j);
                consumed[j] = true;
                found.push(FoundWinding {
                    pos: j,
                    nodes: pending[j].nodes.clone(),
                    turns: pending[j].nt,
                    l,
                    r: 0.0,
                    l_leak: 0.0,
                    i0,
                    name: pending[j].name.clone(),
                });
            }
        } else {
            for &j in &members {
                let (l, i0) = l_of(j);
                let p = &pending[j];
                // Leakage: an uncoupled inductor at an internal node of the magnetizing
                // inductor (n+ side first); then a winding resistor `R_<name>.r<k>` beyond.
                let mut chain = None;
                for (side, node) in [(0, &p.nodes.0), (1, &p.nodes.1)] {
                    if !internal(node) {
                        continue;
                    }
                    let Some(q) = other_at(node, j) else { continue };
                    if coupled[q] || consumed[q] {
                        continue;
                    }
                    let ElementKind::Inductor {
                        l: l_leak,
                        i0: i_leak,
                    } = kinds[q]
                    else {
                        continue;
                    };
                    chain = Some((side, node.clone(), q, l_leak, i_leak));
                    break;
                }
                let Some((side, node, q, l_leak, i_leak)) = chain else {
                    return Err(p.at.err(format!(
                        "{}: a coupled inductor with K = 1 needs an explicit leakage inductor \
                         in series (an inductor that shares a node with it and nothing else)",
                        p.name
                    )));
                };
                let lq = &pending[q];
                // Direction a → b of the winding through the leakage card: n+ side means the
                // chain runs far end → leakage → n+ of the magnetizing inductor.
                let (far, sign) = if lq.nodes.0 == node {
                    (lq.nodes.1.clone(), if side == 0 { -1.0 } else { 1.0 })
                } else {
                    (lq.nodes.0.clone(), if side == 0 { 1.0 } else { -1.0 })
                };
                if sign * i_leak != i0 {
                    return Err(lq.at.err(format!(
                        "{}: IC = {i_leak} A differs from the IC of the coupled inductor {} \
                         in series",
                        lq.name, p.name
                    )));
                }
                consumed[j] = true;
                consumed[q] = true;
                let mut pos = j.min(q);
                let mut end = far;
                let mut r = 0.0;
                let canonical_r = winding_resistor_name(&p.name);
                if internal(&end) {
                    if let Some(x) = other_at(&end, q) {
                        let name_ok = canonical_r
                            .as_deref()
                            .is_some_and(|c| pending[x].name.eq_ignore_ascii_case(c));
                        if let (true, false, ElementKind::Resistor { r: rx }) =
                            (name_ok, consumed[x], &kinds[x])
                        {
                            r = *rx;
                            consumed[x] = true;
                            pos = pos.min(x);
                            let px = &pending[x];
                            end = if px.nodes.0 == end {
                                px.nodes.1.clone()
                            } else {
                                px.nodes.0.clone()
                            };
                        }
                    }
                }
                let nodes = if side == 0 {
                    (end, p.nodes.1.clone())
                } else {
                    (p.nodes.0.clone(), end)
                };
                found.push(FoundWinding {
                    pos,
                    nodes,
                    turns: p.nt,
                    l,
                    r,
                    l_leak,
                    i0,
                    name: p.name.clone(),
                });
            }
        }
        found.sort_by_key(|f| f.pos);
        groups.push((found[0].pos, found, at, k));
    }

    // Elements of every group.
    let mut items: Vec<(usize, Item)> = Vec::new();
    for (j, (p, kind)) in pending.iter().zip(kinds).enumerate() {
        if !consumed[j] {
            items.push((j, pass(p, kind)));
        }
    }
    for (_, found, at, k) in groups {
        let base = canonical_base(&found).unwrap_or_else(|| at.text.clone());
        let nts: Vec<Option<f64>> = found.iter().map(|f| f.turns).collect();
        let turns: Vec<f64> = if nts.iter().all(Option::is_some) {
            nts.iter().map(|t| t.unwrap_or(1.0)).collect()
        } else if nts.iter().all(Option::is_none) {
            // N_1 = 1, N_k = √(L_k/L_1) (k = 1: L_k = n_k²·L_m; k < 1: n = √(L_2/L_1)).
            found.iter().map(|f| (f.l / found[0].l).sqrt()).collect()
        } else {
            return Err(at.err("give NT= on all coupled inductors of a transformer or on none"));
        };
        let n: Vec<f64> = turns.iter().map(|t| t / turns[0]).collect();
        let mut ws: Vec<(f64, f64)> = Vec::new(); // (l_leak, l_m)
        let l_m;
        if k < 1.0 {
            // L_11 = L_1, L_22 = L_2, M = K·√(L_1·L_2) = n·L_m.
            let m = k * (found[0].l * found[1].l).sqrt();
            l_m = m / n[1];
            ws.push((found[0].l - l_m, l_m));
            ws.push((found[1].l - n[1] * n[1] * l_m, l_m));
            if ws.iter().any(|w| w.0.is_nan() || w.0 <= 0.0) {
                return Err(
                    at.err("the NT= ratio and K give a leakage inductance ≤ 0 for one winding")
                );
            }
        } else {
            l_m = found[0].l;
            for (f, nk) in found.iter().zip(&n) {
                let want = nk * nk * l_m;
                if ((f.l - want) / want).abs() > NT_REL_TOL {
                    return Err(at.err(format!(
                        "{}: L = {} H differs from (N_k/N_1)²·L_1 = {want} H of its NT= turns",
                        f.name, f.l
                    )));
                }
                ws.push((f.l_leak, l_m));
            }
        }
        for (w, (f, (l_leak, _))) in found.iter().zip(ws).enumerate() {
            let kind = if w == 0 {
                ElementKind::Transformer {
                    turns: turns[0],
                    l_m,
                    r: f.r,
                    l_leak,
                    i0: f.i0,
                    core: None,
                }
            } else {
                ElementKind::Winding {
                    transformer: base.clone(),
                    turns: turns[w],
                    r: f.r,
                    l_leak,
                    i0: f.i0,
                }
            };
            let name = if w == 0 {
                base.clone()
            } else {
                format!("{base}.{}", w + 1)
            };
            items.push((
                f.pos,
                Item {
                    name,
                    nodes: f.nodes.clone(),
                    kind,
                    at: at.clone(),
                },
            ));
        }
    }
    items.sort_by_key(|(pos, _)| *pos);
    Ok(items.into_iter().map(|(_, it)| it).collect())
}

/// `name` as written by [`crate::schematic::write_spice`] for card `letter` (upper case):
/// kept when it starts with the letter (any case), else `<letter>_<name>`.
pub(crate) fn card_name(letter: char, name: &str) -> String {
    if name
        .chars()
        .next()
        .is_some_and(|c| c.eq_ignore_ascii_case(&letter))
    {
        name.to_string()
    } else {
        format!("{letter}_{name}")
    }
}

/// Suffix of the series diode card and of the inner node of an IGBT pair (module docs,
/// "IGBT mapping").
pub(crate) const IGBT_SUFFIX: &str = "#ce";

/// Merges each IGBT pair `S… c x …` + `D…#ce x e …` into one `ElementKind::Igbt` (module
/// docs, "IGBT mapping"); the other items pass through in order.
fn merge_igbts(mut items: Vec<Item>, pending: &[Pending]) -> Vec<Item> {
    // Terminal count per node, control nodes of switches included.
    let mut count: std::collections::BTreeMap<&str, usize> = Default::default();
    for p in pending {
        *count.entry(p.nodes.0.as_str()).or_default() += 1;
        *count.entry(p.nodes.1.as_str()).or_default() += 1;
        if let PendingKind::Switch { control, .. } = &p.kind {
            *count.entry(control.0.as_str()).or_default() += 1;
            *count.entry(control.1.as_str()).or_default() += 1;
        }
    }
    let mut remove = vec![false; items.len()];
    for j in 0..items.len() {
        let ElementKind::Diode {
            r_on: d_on, v_f0, ..
        } = items[j].kind
        else {
            continue;
        };
        let dn = &items[j].name;
        let Some(base) = dn
            .len()
            .checked_sub(IGBT_SUFFIX.len())
            .filter(|&k| dn.is_char_boundary(k) && dn[k..].eq_ignore_ascii_case(IGBT_SUFFIX))
            .map(|k| dn[..k].to_string())
        else {
            continue;
        };
        let x = items[j].nodes.0.clone();
        if x == "0" || count.get(x.as_str()).copied() != Some(2) {
            continue;
        }
        // IGBT name candidates: the diode name without `#ce`, and that without `D_`.
        let mut candidates = vec![base.clone()];
        if let (Some(pre), Some(rest)) = (base.get(..2), base.get(2..)) {
            if pre.eq_ignore_ascii_case("d_") && !rest.is_empty() {
                candidates.push(rest.to_string());
            }
        }
        let found = candidates.iter().find_map(|n| {
            items.iter().enumerate().find_map(|(i, it)| {
                let ok = !remove[i]
                    && matches!(it.kind, ElementKind::Switch { .. })
                    && it.nodes.1 == x
                    && it.name.eq_ignore_ascii_case(&card_name('S', n));
                ok.then(|| (i, n.clone()))
            })
        });
        let Some((i, mut n)) = found else { continue };
        if items[i].name.eq_ignore_ascii_case(&n) {
            // The switch card carries the name itself: keep its spelling.
            n = items[i].name.clone();
        }
        let ElementKind::Switch { r_on, r_off, gate } = items[i].kind.clone() else {
            continue;
        };
        let emitter = items[j].nodes.1.clone();
        remove[j] = true;
        // The IGBT gets its own name back unless another element has it.
        let taken = |name: &str, not: usize| {
            items
                .iter()
                .enumerate()
                .any(|(k, it)| k != not && !remove[k] && it.name.eq_ignore_ascii_case(name))
        };
        let name = if taken(&n, i) {
            items[i].name.clone()
        } else {
            n
        };
        // Its antiparallel diode `D_<name>.diode` gets the name `<name>.diode` back.
        let anti = format!("{name}.diode");
        let anti_card = card_name('D', &anti);
        if anti_card != anti && !taken(&anti, usize::MAX) {
            if let Some(k) = items.iter().position(|it| {
                matches!(it.kind, ElementKind::Diode { .. })
                    && it.name.eq_ignore_ascii_case(&anti_card)
            }) {
                items[k].name = anti;
            }
        }
        let it = &mut items[i];
        it.name = name;
        it.nodes.1 = emitter;
        it.kind = ElementKind::Igbt {
            r_on: r_on + d_on,
            r_off,
            v_ce0: v_f0,
            gate,
        };
    }
    items
        .into_iter()
        .zip(remove)
        .filter(|(_, r)| !r)
        .map(|(it, _)| it)
        .collect()
}

/// `L_<base>.m<k>` → (base, k) for the magnetizing inductors written by
/// [`crate::schematic::write_spice`].
fn split_magnetizing(name: &str) -> Option<(&str, usize)> {
    let rest = name
        .strip_prefix("L_")
        .or_else(|| name.strip_prefix("l_"))?;
    let dot = rest.rfind(".m")?;
    let k = rest[dot + 2..].parse().ok()?;
    Some((&rest[..dot], k))
}

/// The winding resistor name `R_<base>.r<k>` of the magnetizing inductor `L_<base>.m<k>`.
fn winding_resistor_name(name: &str) -> Option<String> {
    split_magnetizing(name).map(|(b, k)| format!("R_{b}.r{k}"))
}

/// The common base of magnetizing inductors `L_<base>.m1`, `L_<base>.m2`, … (in winding
/// order), if all follow the writer's names.
fn canonical_base(found: &[FoundWinding]) -> Option<String> {
    let (base, _) = split_magnetizing(&found[0].name)?;
    found
        .iter()
        .enumerate()
        .all(|(w, f)| split_magnetizing(&f.name) == Some((base, w + 1)))
        .then(|| base.to_string())
}

/// The gate of switch `p` from the PULSE source across its control nodes (module docs).
fn switch_gate(
    p: &Pending,
    control: &(String, String),
    vt: f64,
    vh: f64,
    pending: &[Pending],
) -> Result<Pwm, SpiceError> {
    let source = pending.iter().find_map(|q| match &q.kind {
        PendingKind::Ready(ElementKind::VoltageSource(w)) if q.nodes == *control => Some((w, 1.0)),
        PendingKind::Ready(ElementKind::VoltageSource(w))
            if (q.nodes.1.as_str(), q.nodes.0.as_str())
                == (control.0.as_str(), control.1.as_str()) =>
        {
            Some((w, -1.0))
        }
        _ => None,
    });
    let need = || {
        p.at.err(format!(
            "{}: the control nodes ({}, {}) must be the terminals of a voltage source with a \
             PULSE waveform",
            p.name, control.0, control.1
        ))
    };
    let Some((
        Waveform::Pulse {
            v_low,
            v_high,
            delay,
            width,
            period,
        },
        sign,
    )) = source
    else {
        return Err(need());
    };
    let (v_out, v_in) = (sign * v_low, sign * v_high);
    if !(*width > 0.0 && width < period && delay + width <= *period) {
        return Err(p.at.err(format!(
            "{}: the control PULSE needs 0 < pw < per and td + pw <= per to map to a PWM gate",
            p.name
        )));
    }
    let (on, off) = (vt + vh, vt - vh);
    let complementary = if v_in > on && v_out <= off {
        false
    } else if v_out > on && v_in <= off {
        true
    } else {
        return Err(p.at.err(format!(
            "{}: the control voltage ({v_out} V / {v_in} V) does not cross the switch \
             thresholds VT ± VH = {vt} ± {vh} V",
            p.name
        )));
    };
    Ok(Pwm {
        phase: delay / period,
        complementary,
        ..Pwm::new(1.0 / period, width / period)
    })
}
