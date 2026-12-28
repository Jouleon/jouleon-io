//! Measured disturbance voltage or cable current and limit tables from CSV files.

use jouleon_core::emc::radiated::AntennaSetup;
use jouleon_core::emc::{LimitLine, LimitPoint};
use jouleon_library::{EmissionLimit, RadiatedLimit};
use serde::{Deserialize, Serialize};

/// Level in dBµV of 1 mW into 50 Ω: 10·lg(1 mW · 50 Ω / (1 µV)²).
const DBM_50_OHM: f64 = 106.989_700_043_360_19;

/// One measured trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeasuredCurve {
    /// Column title without its unit, or `column 2`, … for a file without titles.
    pub name: String,
    /// Frequencies in Hz, ascending.
    pub f: Vec<f64>,
    /// Levels in dBµV ([`read_measurement`]) or dBµA ([`read_current`]).
    pub level: Vec<f64>,
}

/// What the levels of a file are.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Quantity {
    /// Voltage at 50 Ω, in dBµV.
    Voltage,
    /// Current in dBµA; with the transfer impedance of the probe in dBΩ also from a voltage.
    Current(Option<f64>),
    /// Field strength in dBµV/m.
    Field,
}

impl Quantity {
    /// Error text for the unit in `text`.
    fn wrong(self, text: &str) -> String {
        let wanted = match self {
            Self::Voltage => "a disturbance voltage in dBµV, dBmV or dBm (at 50 Ω)",
            Self::Current(_) => "a current in dBµA or dBmA",
            Self::Field => "a field strength in dBµV/m",
        };
        format!("\"{}\" is not {wanted}", text.trim())
    }

    /// Offset of a level without a unit.
    fn plain(self) -> f64 {
        match self {
            Self::Current(Some(z)) => -z,
            _ => 0.0,
        }
    }
}

/// Content of a measurement file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    /// One curve per level column.
    pub curves: Vec<MeasuredCurve>,
    /// Number of lines that hold no measured values (titles, settings of the receiver).
    pub skipped: usize,
}

/// Number with a decimal point, or with a decimal comma if `comma`.
fn number(s: &str, comma: bool) -> Option<f64> {
    let s = s.trim().trim_matches('"').trim();
    let s = if comma {
        s.replace(',', ".")
    } else {
        s.to_string()
    };
    s.parse::<f64>().ok().filter(|x| x.is_finite())
}

/// Cells of a line for the separator `sep`; blanks count as one separator.
fn cells(line: &str, sep: char) -> Vec<&str> {
    if sep == ' ' {
        line.split_whitespace().collect()
    } else {
        line.split(sep).map(str::trim).collect()
    }
}

/// Factor to Hz of the frequency unit named in `text`, if any.
fn frequency_unit(text: &str) -> Option<f64> {
    let t = text.to_lowercase();
    [("ghz", 1e9), ("mhz", 1e6), ("khz", 1e3), ("hz", 1.0)]
        .into_iter()
        .find(|(u, _)| t.contains(u))
        .map(|(_, k)| k)
}

/// Offset to the unit of `quantity` of the level unit named in `text`: `Ok(None)` for none, an error for
/// another unit in dB. "dB(µV)", "dB [µV]" and "dBµV" are the same.
fn level_unit(text: &str, quantity: Quantity) -> Result<Option<f64>, String> {
    let t = text.to_lowercase().replace(['µ', 'μ'], "u");
    let Some(rest) = t.match_indices("db").find_map(|(k, _)| {
        let word = t[..k].ends_with(char::is_alphabetic);
        (!word).then(|| &t[k + 2..])
    }) else {
        return Ok(None);
    };
    // The unit is attached to "dB" or stands in brackets behind it.
    let open: &[char] = &['(', '[', '{'];
    let unit = match rest.trim_start().strip_prefix(open) {
        Some(inside) => inside.trim_start(),
        None => rest,
    };
    let end = unit
        .find(|c: char| !c.is_alphabetic())
        .unwrap_or(unit.len());
    let (unit, behind) = unit.split_at(end);
    // Per metre and the like: "dBuV/m", "dB(uV)/m".
    let per = behind
        .trim_start_matches([')', ']', '}'])
        .starts_with(['/', '·']);
    let voltage = match unit {
        "" => return Ok(None),
        "uv" => Some(0.0),
        "mv" => Some(60.0),
        "m" | "mw" => Some(DBM_50_OHM),
        _ => None,
    };
    let offset = match quantity {
        Quantity::Field if per && unit == "uv" => Some(0.0),
        Quantity::Field => None,
        _ if per => None,
        Quantity::Voltage => voltage,
        Quantity::Current(probe) => match unit {
            "ua" => Some(0.0),
            "ma" => Some(60.0),
            _ => match (voltage, probe) {
                (Some(v), Some(z)) => Some(v - z),
                (Some(_), None) => {
                    return Err(format!(
                    "\"{}\" is a voltage: enter the transfer impedance of the current probe in dBΩ",
                    text.trim()
                ))
                }
                _ => None,
            },
        },
    };
    offset.map(Some).ok_or_else(|| quantity.wrong(text))
}

/// Whether the column title `cell` names a value that is not a level, e.g. "V (mV)".
fn not_in_db(cell: &str) -> bool {
    let t = cell.to_lowercase().replace(['µ', 'μ'], "u");
    t.split(['(', '[', '/', ')', ']'])
        .skip(1)
        .any(|u| ["v", "mv", "uv", "a", "ma", "ua"].contains(&u.trim()))
}

/// Column title without a unit in brackets.
fn title(cell: &str) -> String {
    let t = cell.trim().trim_matches('"');
    t.split(['(', '[', '/'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Reads a measured curve: the first column is the frequency, every further column a level.
///
/// Separators are tab, semicolon, comma or blanks; with tab or semicolon the decimal sign may be a
/// comma. Lines in front of the values are skipped; the last of them gives the titles. The units
/// are taken from the titles, else from a line in front: Hz, kHz, MHz or GHz (only from a line that
/// names the frequency), and dBµV (`dBuV`), dBmV or dBm
/// (into 50 Ω). A line in front with a number is a setting of the receiver ("RBW 9 kHz", "Ref Level
/// 0 dBm") and gives no unit. `f_unit` is the factor to Hz to use instead. Without a unit of the level it is dBµV.
///
/// Errors (text for the user): no values, a frequency without a unit, frequencies that do not
/// ascend or are not > 0 Hz, a unit that is not a voltage.
pub fn read_measurement(text: &str, f_unit: Option<f64>) -> Result<Measurement, String> {
    read_levels(text, f_unit, Quantity::Voltage)
}

/// Reads the current of a cable from a file in the format of [`read_measurement`], in dBµA (also from dBmA).
///
/// With `probe`, the transfer impedance of the current probe in dBΩ (dB over 1 Ω), the file may hold the voltage of
/// the probe at 50 Ω instead: I in dBµA = V in dBµV − Z_T in dBΩ. A column without a unit then is a voltage in
/// dBµV, else a current in dBµA.
///
/// Errors: those of [`read_measurement`], a voltage without `probe`.
pub fn read_current(
    text: &str,
    f_unit: Option<f64>,
    probe: Option<f64>,
) -> Result<Measurement, String> {
    if probe.is_some_and(|z| !z.is_finite()) {
        return Err("the transfer impedance of the probe must be finite".into());
    }
    read_levels(text, f_unit, Quantity::Current(probe))
}

fn read_levels(text: &str, f_unit: Option<f64>, quantity: Quantity) -> Result<Measurement, String> {
    crate::check_file_size(text.len() as u64).map_err(|e| e.to_string())?;
    if f_unit.is_some_and(|k| !(k.is_finite() && k > 0.0)) {
        return Err("the frequency unit must be > 0 Hz".into());
    }
    let lines: Vec<&str> = text
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    // (separator, decimal comma): the one that reads most lines as two or more numbers; the first
    // of equal ones.
    let row = |line: &str, sep: char, comma: bool| -> Option<Vec<f64>> {
        let mut c = cells(line, sep);
        while c.last().is_some_and(|x| x.is_empty()) {
            c.pop();
        }
        let v: Option<Vec<f64>> = c.iter().map(|x| number(x, comma)).collect();
        v.filter(|v| v.len() >= 2)
    };
    let (mut best, mut count) = ((';', false), 0);
    for (sep, comma) in [
        (';', false),
        (';', true),
        ('\t', false),
        ('\t', true),
        (',', false),
        (' ', false),
        (' ', true),
    ] {
        let n = lines
            .iter()
            .filter(|l| row(l, sep, comma).is_some())
            .count();
        if n > count {
            (best, count) = ((sep, comma), n);
        }
    }
    let (sep, comma) = best;
    let Some(first) = lines.iter().position(|l| row(l, sep, comma).is_some()) else {
        return Err("no line with a frequency and a level was found".into());
    };
    let rows: Vec<Vec<f64>> = lines[first..]
        .iter()
        .filter_map(|l| row(l, sep, comma))
        .collect();
    let columns = rows[0].len();
    if let Some(r) = rows.iter().find(|r| r.len() != columns) {
        return Err(format!(
            "the lines have different numbers of values ({columns} and {})",
            r.len()
        ));
    }
    let head = first.checked_sub(1).map(|k| cells(lines[k], sep));
    // "Values;2" in front of the values holds no titles.
    let head = head.filter(|h| h.len() >= columns && h.iter().all(|c| number(c, comma).is_none()));
    // Units: the title of the column, else a line in front that is no setting of the receiver.
    let no_setting = |l: &str| !l.contains(|c: char| c.is_ascii_digit());
    let in_front = |k: usize| head.as_ref().map(|h| h[k]);
    let k_f = f_unit
        .or_else(|| in_front(0).and_then(frequency_unit))
        .or_else(|| {
            let names = |l: &&&str| l.to_lowercase().contains("freq") && no_setting(l);
            let mut front = lines[..first].iter().rev().filter(names);
            front.find_map(|l| frequency_unit(l))
        })
        .ok_or("the file does not name the unit of the frequency (Hz, kHz, MHz): choose it")?;
    // Unit of the last line in front that has one, for columns without their own. A line with a
    // number is a setting of the receiver, e.g. "Ref Level;0;dBm".
    let any = lines[..first]
        .iter()
        .rev()
        .filter(|l| no_setting(l))
        .map(|l| level_unit(l, quantity))
        .find(|u| !matches!(u, Ok(None)))
        .unwrap_or(Ok(None));
    let f: Vec<f64> = rows.iter().map(|r| r[0] * k_f).collect();
    if f[0] <= 0.0 || f.windows(2).any(|w| w[1] < w[0]) {
        return Err("the frequencies must be > 0 Hz and ascend".into());
    }
    let mut curves = Vec::new();
    for k in 1..columns {
        let cell = in_front(k).unwrap_or_default();
        let offset = match level_unit(cell, quantity)? {
            Some(x) => x,
            None if not_in_db(cell) => return Err(quantity.wrong(cell)),
            None => any.clone()?.unwrap_or(quantity.plain()),
        };
        let name = title(cell);
        curves.push(MeasuredCurve {
            name: if name.is_empty() {
                format!("column {}", k + 1)
            } else {
                name
            },
            f: f.clone(),
            level: rows.iter().map(|r| r[k] + offset).collect(),
        });
    }
    Ok(Measurement {
        curves,
        skipped: lines.len() - rows.len(),
    })
}

/// Own limit `name` from a table in the format of [`read_measurement`]: frequency, quasi-peak
/// limit and, in a third column, average limit. If the title of a column says `average` or `AV`,
/// it is the average limit wherever it stands. The id is `own-` and the name in lower case.
///
/// Errors: those of [`read_measurement`], more than two limits, a limit that is not valid
/// ([`EmissionLimit::validate`]).
pub fn limit_from_csv(
    text: &str,
    name: &str,
    f_unit: Option<f64>,
) -> Result<EmissionLimit, String> {
    let [quasi_peak, average] = limit_lines(&read_measurement(text, f_unit)?)?;
    let limit = EmissionLimit {
        id: own_id(name),
        name: name.trim().to_string(),
        quasi_peak,
        average,
        network_l: None,
        note: String::new(),
        source: None,
    };
    limit.validate().map_err(|e| e.to_string())?;
    Ok(limit)
}

/// Own limit `name` of the field strength in dBµV/m at `setup`, from a table as for [`limit_from_csv`].
///
/// Errors: those of [`limit_from_csv`]; a unit other than dBµV/m.
pub fn radiated_limit_from_csv(
    text: &str,
    name: &str,
    setup: AntennaSetup,
    f_unit: Option<f64>,
) -> Result<RadiatedLimit, String> {
    let [quasi_peak, average] = limit_lines(&read_levels(text, f_unit, Quantity::Field)?)?;
    let limit = RadiatedLimit {
        id: own_id(name),
        name: name.trim().to_string(),
        setup,
        quasi_peak,
        average,
        note: String::new(),
        source: None,
    };
    limit.validate().map_err(|e| e.to_string())?;
    Ok(limit)
}

/// Quasi-peak and average line of a limit table.
fn limit_lines(m: &Measurement) -> Result<[Option<LimitLine>; 2], String> {
    if m.curves.len() > 2 {
        return Err("a limit table has a frequency and one or two limits".into());
    }
    let is_average = |c: &MeasuredCurve| {
        let t = c.name.to_lowercase();
        t.contains("average") || t.contains("mittelwert") || t.split_whitespace().any(|w| w == "av")
    };
    let (mut quasi_peak, mut average) = (None, None);
    for (k, c) in m.curves.iter().enumerate() {
        let line = Some(LimitLine {
            points: c
                .f
                .iter()
                .zip(&c.level)
                .map(|(&f, &level)| LimitPoint { f, level })
                .collect(),
        });
        let titled = m.curves.iter().any(is_average);
        if (titled && is_average(c)) || (!titled && k == 1) {
            average = line;
        } else {
            quasi_peak = line;
        }
    }
    Ok([quasi_peak, average])
}

/// Id of the own limit `name`.
fn own_id(name: &str) -> String {
    let slug: String = name
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    format!("own-{slug}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(t: &str) -> Measurement {
        read_measurement(t, None).unwrap()
    }

    #[test]
    fn common_file_layouts() {
        let want_f = [150e3, 200e3];
        for text in [
            "Frequency (MHz),Level (dBµV)\n0.15,60.5\n0.2,55\n",
            "Frequency [kHz];Level [dBuV]\r\n150;60,5\r\n200;55\r\n",
            "# receiver 1\nRBW;9 kHz\nf / Hz\tPeak / dBuV\n150000\t60.5\n200000\t55.0\n",
            "\u{feff}Hz dBuV\n1.5e5 60.5\n2e5 55\n",
        ] {
            let m = read(text);
            assert_eq!(m.curves.len(), 1, "{text}");
            for (a, b) in m.curves[0].f.iter().zip(want_f) {
                assert!((a / b - 1.0).abs() < 1e-12, "{text}: {a}");
            }
            assert_eq!(m.curves[0].level, [60.5, 55.0], "{text}");
        }
        assert_eq!(read("f (Hz);Peak (dBuV)\n1;2\n2;3").curves[0].name, "Peak");
        assert_eq!(read("RBW 9 kHz\nf (Hz);x\n1;2\n2;3").skipped, 2);
    }

    /// 0 dBm into 50 Ω is 223.6 mV, i.e. 106.99 dBµV; 1 mV is 60 dBµV.
    #[test]
    fn level_units() {
        let level = |unit: &str| read(&format!("f (Hz),x ({unit})\n1,0\n2,1\n")).curves[0].level[0];
        assert!((level("dBm") - 20.0 * (0.05f64.sqrt() / 1e-6).log10()).abs() < 1e-9);
        assert_eq!(level("dBmV"), 60.0);
        assert_eq!(level("dBµV"), 0.0);
        assert!(read_measurement("f (Hz),E (dBµV/m)\n1,0\n2,1\n", None).is_err());
        for (unit, offset) in [("dB(µV)", 0.0), ("dB [uV]", 0.0), ("dB(mV)", 60.0)] {
            assert_eq!(level(unit), offset, "{unit}");
        }
        assert_eq!(level("dB(mW)"), level("dBm"));
        for column in [
            "I (dBµA)",
            "I (dB(µA))",
            "E (dB(µV/m))",
            "E dB(µV)/m",
            "x (dBV)",
            "V (mV)",
            "U / µV",
        ] {
            let t = format!("f (Hz);{column}\n1;0\n2;1\n");
            assert!(read_measurement(&t, None).is_err(), "{column}");
        }
        // Settings of the receiver are no unit of the column.
        let t = "Attenuation 10 dB\nFeedback on\nRef 107 dBuV\nf (Hz);Peak\n1;0\n2;1\n";
        assert_eq!(read(t).curves[0].level[0], 0.0);
        let t = "Ref Level;0;dBm\nFrequency [Hz];Level\n150000;40\n200000;30\n";
        assert_eq!(read(t).curves[0].level[0], 40.0);
        let t =
            "x-Unit;Hz\nFrequency unit;Hz\ny-Unit;dBmV\nRef Level;-10;dBm\nValues;2\n1;0\n2;1\n";
        let c = &read(t).curves[0];
        assert_eq!((c.name.as_str(), c.level[0]), ("column 2", 60.0));
        let t = "Ref 0 dBm\nf (Hz);Peak / dBuV\tx\n1;0\n2;1\n";
        assert_eq!(read(t).curves[0].level[0], 0.0);
    }

    /// The bandwidth of the receiver is not the unit of the frequency column.
    #[test]
    fn frequency_unit_of_the_column_only() {
        let t =
            "RBW;9 kHz\nStart frequency 150 kHz\nFrequency;Level (dBuV)\n150000;60\n200000;55\n";
        let e = read_measurement(t, None).unwrap_err();
        assert!(e.contains("choose it"), "{e}");
        assert_eq!(
            read_measurement(t, Some(1.0)).unwrap().curves[0].f[0],
            150e3
        );
        let t = "Unit of the frequency: MHz\nFrequency;Level (dBuV)\n0.15;60\n0.2;55\n";
        assert_eq!(read(t).curves[0].f[0], 150e3);
    }

    #[test]
    fn several_traces_and_a_file_without_titles() {
        let m = read("f (MHz),QP (dBµV),AV (dBµV)\n0.15,60,50\n30,40,30\n");
        assert_eq!(m.curves.len(), 2);
        assert_eq!(
            (m.curves[1].name.as_str(), &m.curves[1].level),
            ("AV", &vec![50.0, 30.0])
        );
        let e = read_measurement("0.15,60\n30,40\n", None).unwrap_err();
        assert!(e.contains("unit"), "{e}");
        let m = read_measurement("0.15,60\n30,40\n", Some(1e6)).unwrap();
        assert_eq!(
            (m.curves[0].name.as_str(), m.curves[0].f[1]),
            ("column 2", 30e6)
        );
    }

    /// A probe of 0 dBΩ (1 Ω) gives 1 µV per µA; one of 20 dBΩ (10 Ω) gives ten times as much.
    #[test]
    fn currents_of_a_probe() {
        let file = |unit: &str| format!("f (MHz),x ({unit})\n30,40\n100,50\n");
        let level =
            |unit: &str, probe| read_current(&file(unit), None, probe).unwrap().curves[0].level[0];
        for probe in [None, Some(20.0)] {
            assert_eq!(level("dBµA", probe), 40.0);
            assert_eq!(level("dB(uA)", probe), 40.0);
            assert_eq!(level("dBmA", probe), 100.0);
        }
        assert_eq!(level("dBµV", Some(0.0)), 40.0);
        assert_eq!(level("dBµV", Some(20.0)), 20.0);
        assert_eq!(level("dBmV", Some(20.0)), 80.0);
        assert!((level("dBm", Some(0.0)) - 146.99).abs() < 0.01);
        let e = read_current(&file("dBµV"), None, None).unwrap_err();
        assert!(e.contains("transfer impedance"), "{e}");
        for unit in ["dBµV/m", "dBµA/m", "mA", "A", "dBV"] {
            assert!(
                read_current(&file(unit), None, Some(0.0)).is_err(),
                "{unit}"
            );
        }
        assert!(read_current(&file("dBµA"), None, Some(f64::NAN)).is_err());
        let bare = "f (Hz),Peak\n30e6,40\n40e6,40\n";
        let one = |probe| read_current(bare, None, probe).unwrap().curves[0].level[0];
        assert_eq!((one(None), one(Some(10.0))), (40.0, 30.0));
    }

    #[test]
    fn own_limits_of_the_field_strength() {
        let t = "f (MHz),QP (dBµV/m),AV (dB(µV/m))\n30,50,40\n300,60,50\n";
        let l =
            radiated_limit_from_csv(t, "CISPR 25 class 3", AntennaSetup::BENCH_1_M, None).unwrap();
        assert_eq!(
            (l.id.as_str(), l.setup.distance),
            ("own-cispr-25-class-3", 1.0)
        );
        assert_eq!(l.average.unwrap().level_at(30e6), Some(40.0));
        for unit in ["dBµV", "dBµA/m", "dBmV/m"] {
            let t = format!("f (MHz),QP ({unit})\n30,50\n300,60\n");
            assert!(
                radiated_limit_from_csv(&t, "x", AntennaSetup::BENCH_1_M, None).is_err(),
                "{unit}"
            );
        }
    }

    #[test]
    fn bad_files_are_errors() {
        for t in [
            "",
            "hello",
            "f (Hz),x\n",
            "f (Hz),x\n2,1\n1,1\n",
            "f (Hz),x\n0,1\n1,1\n",
            "f (Hz),x\n1,1\n2,1,1\n",
        ] {
            assert!(read_measurement(t, None).is_err(), "{t}");
        }
        assert!(read_measurement("1,1\n2,2\n", Some(0.0)).is_err());
    }

    #[test]
    fn own_limits() {
        let t = "f (MHz),QP (dBµV),AV (dBµV)\n0.15,66,56\n0.5,56,46\n0.5,60,50\n30,60,50\n";
        let l = limit_from_csv(t, "My car, class 3", None).unwrap();
        assert_eq!(l.id, "own-my-car-class-3");
        assert_eq!(l.quasi_peak.as_ref().unwrap().level_at(1e6), Some(60.0));
        assert_eq!(l.average.as_ref().unwrap().level_at(1e6), Some(50.0));
        let l = limit_from_csv("f (Hz),Average\n1e5,30\n1e8,30\n", "x", None).unwrap();
        assert!(l.quasi_peak.is_none() && l.average.is_some());
        assert!(limit_from_csv(t, " ", None).is_err());
        assert!(limit_from_csv("f (Hz),a,b,c\n1,1,1,1\n2,1,1,1\n", "x", None).is_err());
    }
}
