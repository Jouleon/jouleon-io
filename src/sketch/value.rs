//! Values as people write them next to a symbol: `4k7`, `10 µF`, `2,2mH`, `10:1`.

use crate::schematic::SymbolKind;

/// SI unit a hand-written value of `kind` has, `None` for a kind that takes none (a type name
/// such as `C3M0075120K` may stand there).
pub fn hand_value_unit(kind: SymbolKind) -> Option<&'static str> {
    Some(match kind {
        SymbolKind::Resistor => "Ω",
        SymbolKind::Capacitor => "F",
        SymbolKind::Inductor => "H",
        SymbolKind::VoltageSource => "V",
        SymbolKind::CurrentSource => "A",
        _ => return None,
    })
}

/// Reads a hand-written value of a part of `kind` in SI units ([`hand_value_unit`]).
///
/// Decimal point or comma, SI prefix p n u µ m k K M G, the unit or nothing. The prefix may
/// stand in place of the decimal point (`4k7`, `4R7`, `2µ2`). A name before `=` is skipped
/// (`R1 = 10k`). Unlike a SPICE netlist ([`crate::spice::parse_value`]), `1M` is 1 mega.
///
/// `None` if anything is left over or does not fit: another unit, two values, an AC value
/// (`230 V~`, `50 Hz`), a type name, or a number that can be read in two ways (`1,000`, `1 000`:
/// one or a thousand?). A wrong value would be worse than none.
///
/// ```
/// use jouleon_io::{schematic::SymbolKind, sketch::parse_hand_value};
/// assert_eq!(parse_hand_value(SymbolKind::Resistor, "4k7"), Some(4700.0));
/// assert_eq!(parse_hand_value(SymbolKind::Capacitor, "10 µF"), Some(10e-6));
/// assert_eq!(parse_hand_value(SymbolKind::Inductor, "10 µF"), None);
/// ```
pub fn parse_hand_value(kind: SymbolKind, text: &str) -> Option<f64> {
    hand_value_unit(kind)?;
    let text = text.rsplit('=').next()?;
    if ambiguous(text) {
        return None;
    }
    let mut s: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    // The unit, spelled in the usual ways.
    let units: &[&str] = match kind {
        SymbolKind::Resistor => &["Ohms", "ohms", "Ohm", "ohm", "OHM", "Ω", "Ω", "R"],
        SymbolKind::Capacitor => &["Farad", "F"],
        SymbolKind::Inductor => &["Henry", "Hy", "H", "h"],
        SymbolKind::VoltageSource => &["VDC", "Vdc", "Volt", "V", "v"],
        _ => &["Ampere", "Adc", "ADC", "A"],
    };
    let ends = |s: &[char], u: &str| {
        let u: Vec<char> = u.chars().collect();
        s.len() > u.len() && s.ends_with(&u)
    };
    // A small f is a unit only behind a prefix (`100nf`); alone it may be femto.
    if kind == SymbolKind::Capacitor && s.ends_with(&['f']) {
        let prefix = s.len() > 2 && !s[s.len() - 2].is_ascii_digit();
        if !prefix {
            return None;
        }
        s.pop();
    }
    if let Some(u) = units.iter().find(|u| ends(&s, u)) {
        s.truncate(s.len() - u.chars().count());
    }
    let mut digits = String::new();
    let mut point = false;
    let mut exponent: Option<i32> = None;
    for (i, c) in s.iter().enumerate() {
        match c {
            '0'..='9' => digits.push(*c),
            // Minus only in front of a source.
            '+' | '-' if i == 0 && matches!(hand_value_unit(kind), Some("V" | "A")) => {
                digits.push(*c);
            }
            '.' | ',' if !point && exponent.is_none() => {
                point = true;
                digits.push('.');
            }
            _ if exponent.is_none() && digits.contains(|c: char| c.is_ascii_digit()) => {
                exponent = Some(match c {
                    'p' => -12,
                    'n' => -9,
                    'u' | 'µ' | 'μ' => -6,
                    'm' => -3,
                    'k' | 'K' => 3,
                    'M' => 6,
                    'G' => 9,
                    // `4R7`, `12V5`, `4Ω7`
                    'R' | 'Ω' | 'Ω' if kind == SymbolKind::Resistor => 0,
                    'V' if kind == SymbolKind::VoltageSource => 0,
                    'A' if kind == SymbolKind::CurrentSource => 0,
                    _ => return None,
                });
                if i + 1 < s.len() {
                    // Digits follow: the prefix stands for the point.
                    if point {
                        return None;
                    }
                    point = true;
                    digits.push('.');
                }
            }
            _ => return None,
        }
    }
    let v: f64 = format!("{digits}e{}", exponent.unwrap_or(0)).parse().ok()?;
    let ok = v.is_finite()
        && (v > 0.0 || matches!(kind, SymbolKind::VoltageSource | SymbolKind::CurrentSource));
    ok.then_some(v)
}

/// Digits on both sides of a space, or a separator in front of exactly three digits that may
/// separate thousands.
fn ambiguous(text: &str) -> bool {
    let s: Vec<char> = text.trim().chars().collect();
    let digit = |i: Option<usize>| i.and_then(|i| s.get(i)).is_some_and(char::is_ascii_digit);
    (0..s.len()).any(|i| match s[i] {
        c if c.is_whitespace() => {
            let after = (i..s.len()).find(|k| !s[*k].is_whitespace());
            digit(i.checked_sub(1)) && digit(after)
        }
        ',' | '.' => {
            let whole: String = s[..i]
                .iter()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            let after = (i + 1..s.len())
                .take_while(|k| s[*k].is_ascii_digit())
                .count();
            after == 3 && whole.contains(|c| c != '0')
        }
        _ => false,
    })
}

/// Reads the turns of a transformer from its label: `10:1`, `N = 20 : 5 : 5`, `n1:n2 = 4:1`.
/// `None` unless there are at least two positive numbers.
pub fn parse_turns(text: &str) -> Option<Vec<f64>> {
    let text = text.rsplit('=').next()?;
    let turns: Vec<f64> = text
        .split([':', '/'])
        .map(|t| t.trim().replace(',', ".").parse::<f64>().ok())
        .collect::<Option<_>>()?;
    (turns.len() >= 2 && turns.iter().all(|t| t.is_finite() && *t > 0.0)).then_some(turns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use SymbolKind::*;

    #[test]
    fn values_people_write() {
        for (kind, text, want) in [
            (Resistor, "4k7", 4700.0),
            (Resistor, "4K7", 4700.0),
            (Resistor, "4R7", 4.7),
            (Resistor, "R1 = 10k", 10e3),
            (Resistor, "1M", 1e6),
            (Resistor, "100 Ω", 100.0),
            (Resistor, "10mΩ", 0.01),
            (Resistor, "0,5 Ohm", 0.5),
            (Resistor, "47", 47.0),
            (Resistor, "1M5", 1.5e6),
            (Capacitor, "10µF", 10e-6),
            (Capacitor, "10 uF", 10e-6),
            (Capacitor, "100n", 100e-9),
            (Capacitor, "2n2", 2.2e-9),
            (Capacitor, "100nf", 100e-9),
            (Capacitor, "0.047 µF", 47e-9),
            (Resistor, "0,005 Ohm", 0.005),
            (Capacitor, "4700 pF", 4.7e-9),
            (Inductor, "22 µH", 22e-6),
            (Inductor, "2,2mH", 2.2e-3),
            (VoltageSource, "48V", 48.0),
            (VoltageSource, "Vin=400V", 400.0),
            (VoltageSource, "-15 V", -15.0),
            (VoltageSource, "1.2kV", 1200.0),
            (VoltageSource, "24 VDC", 24.0),
            (CurrentSource, "20A", 20.0),
            (CurrentSource, "500mA", 0.5),
        ] {
            let v = parse_hand_value(kind, text);
            assert!(
                v.is_some_and(|v| (v / want - 1.0).abs() < 1e-12),
                "{text}: {v:?}"
            );
        }
    }

    #[test]
    fn anything_unclear_is_no_value() {
        for (kind, text) in [
            (Resistor, ""),
            (Resistor, "k"),
            (Resistor, "R1"),
            (Resistor, "10 µF"),
            (Resistor, "4k7k"),
            (Resistor, "4.7k5"),
            (Resistor, "0"),
            (Resistor, "-5"),
            (Resistor, "10k 1%"),
            (Capacitor, "10 µH"),
            (Capacitor, "10µ/50V"),
            (VoltageSource, "230V~"),
            (VoltageSource, "230V 50Hz"),
            (VoltageSource, "Vin"),
            (Mosfet, "10mΩ"),
            (Diode, "1N4001"),
            (Inductor, "1e9"),
            // One or a thousand?
            (Resistor, "1,000"),
            (Resistor, "10.000 Ω"),
            (Resistor, "1 000"),
            (Resistor, "10 47"),
            (Capacitor, "10f"),
        ] {
            assert_eq!(parse_hand_value(kind, text), None, "{kind:?} {text}");
        }
    }

    #[test]
    fn turns() {
        assert_eq!(parse_turns("10:1"), Some(vec![10.0, 1.0]));
        assert_eq!(parse_turns("N = 20 : 5 : 5"), Some(vec![20.0, 5.0, 5.0]));
        assert_eq!(parse_turns("n1:n2 = 4:1"), Some(vec![4.0, 1.0]));
        assert_eq!(parse_turns("1:1:ü"), None);
        assert_eq!(parse_turns("T1"), None);
        assert_eq!(parse_turns("10:0"), None);
    }
}
