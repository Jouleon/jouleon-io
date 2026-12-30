//! Import of a thermal description of a semiconductor in the PLECS XML format, as many
//! manufacturers offer it for download: switching energies, conduction tables, thermal chain.
//!
//! [`PlecsModel::parse`] is a pure function on the file text (no file I/O). The model evaluates
//! the tables and formulas exactly as the file states them; no loss is modelled here.
//! [`PlecsModel::mosfet_record`] turns the model into a library record at an operating point.
//!
//! # What is read
//!
//! `SemiconductorLibrary/Package` with
//!
//! - the attributes `partnumber`, `vendor`; `Constants` and `Variables` (default, range);
//! - `CustomTables`: `Table1D`, `Table2D`, `Table3D` for the function `lookup`;
//! - `SemiconductorData`: `TurnOnLoss`, `TurnOffLoss` (J), `ConductionLoss` with
//!   `gate="on"`, `"off"` or without a gate (V), each `Table only`, `Table and formula` or
//!   `Formula only`;
//! - the thermal chain junction to case: `ThermalModel/Branch` of the package, or `ThermalChain`
//!   of the `SemiconductorData` (`Cauer`: R, C; `Foster`: R with Tau or C);
//! - `Comment`.
//!
//! Formulas have numbers, `+ - * / ^`, parentheses, the variables `i` (A), `v` (V), `T` (°C),
//! `E` (J, value of the energy table) or `V` (V, value of the voltage table), the names of the
//! file's constants and variables, and the functions `lookup`, `abs`, `sqrt`, `exp`, `log`, `log10`,
//! `pow`, `min`, `max`.
//!
//! Tables are linear between their points. A value outside an axis is an error that names the
//! axis (the file has no data there), except for an axis with a single point, on which the
//! table does not depend. Two equal neighbouring points, which rounding leaves in some files, are a
//! step.
//!
//! Library records exist for MOSFETs only so far; a description of another device can be read
//! and evaluated but not turned into a record.
//!
//! Reference: PLECS User Manual (Plexim), chapter "Thermal Modeling", semiconductor loss
//! specification.

use std::collections::BTreeMap;

use jouleon_core::losses::{FreewheelData, MosfetParams, SwitchingEnergyTable};
use jouleon_core::thermal::{Cauer, CauerElement, Foster, FosterElement};
use jouleon_core::{Error, Result};
use jouleon_library::datasheet::freewheel_entries;
use jouleon_library::{DatasheetRef, ExtractedBy, Source, Switch};
use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};

/// Largest accepted file in bytes (2 MiB; the files of the manufacturers have some 10 kB).
pub const MAX_PLECS_BYTES: usize = 2 << 20;

/// Deepest nesting of a formula (count).
const MAX_FORMULA_DEPTH: usize = 64;

/// Longest formula in bytes (the files of the manufacturers have some 100).
const MAX_FORMULA_BYTES: usize = 4_000;

/// Largest number of points of one table (count; the files of the manufacturers have some 1000).
const MAX_TABLE_POINTS: usize = 20_000;

/// Largest number of elements of the thermal chain (count; usual are 4 to 13). The conversion to
/// the Foster form is an eigenvalue problem of this size.
const MAX_CHAIN: usize = 50;

/// Largest number of constants, variables or custom tables (count each).
const MAX_NAMES: usize = 500;

/// Number of currents that [`PlecsModel::default_conditions`] tries (count).
const MAX_TRIALS: usize = 100;

/// Junction temperature of R_DS(on) in the record in °C.
const T_REF: f64 = 25.0;

fn bad(m: impl Into<String>) -> Error {
    Error::InvalidParameter(format!("PLECS file: {}", m.into()))
}

/// A variable of the file that the user sets, e.g. the gate resistance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PlecsVariable {
    /// Name in the formulas, e.g. `Rgon`.
    pub name: String,
    /// Description of the file, usually with the unit.
    pub description: String,
    /// Default value in the unit of the description; without one in the file the lower limit, else
    /// 0.
    pub default: f64,
    /// Smallest value, if the file has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// Largest value, if the file has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

/// Operating point at which the model is evaluated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PlecsConditions {
    /// Current in A (> 0).
    pub i: f64,
    /// Blocking voltage of the switching energies in V (> 0).
    pub v: f64,
    /// Junction temperature in °C.
    pub t_j: f64,
    /// Values of [`PlecsModel::variables`] in their units; missing ones have their default.
    #[serde(default)]
    pub variables: BTreeMap<String, f64>,
}

impl PlecsConditions {
    /// Current in A, blocking voltage in V, junction temperature in °C and the default of every
    /// variable.
    pub fn new(i: f64, v: f64, t_j: f64) -> Self {
        Self {
            i,
            v,
            t_j,
            variables: BTreeMap::new(),
        }
    }
}

impl PlecsRecordInput {
    /// Library id and the person who checks the values; everything else from the file.
    pub fn new(id: impl Into<String>, reviewer: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            reviewer: reviewer.into(),
            ..Self::default()
        }
    }
}

/// Values of the model at a [`PlecsConditions`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PlecsValues {
    /// Turn-on energy in J; `None` without a turn-on loss in the file.
    pub e_on: Option<f64>,
    /// Turn-off energy in J; `None` without a turn-off loss in the file.
    pub e_off: Option<f64>,
    /// On-state voltage at the current in V: MOSFET channel with the gate on, or the device itself.
    pub v_on: Option<f64>,
    /// `v_on` divided by the current in Ω: R_DS(on) of a MOSFET.
    pub r_on: Option<f64>,
    /// The same at 25 °C in Ω; `None` if the file has no data there.
    pub r_on_25: Option<f64>,
    /// Voltage of the body diode at the current in V, gate off; `None` if the file has no data
    /// there.
    pub v_diode: Option<f64>,
    /// Why `r_on_25` or `v_diode` have no value although the file describes them.
    pub notes: Vec<String>,
}

/// Texts of a library record that the file does not have.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PlecsRecordInput {
    /// Library id (unique; must not start with `example-` unless the file is an example).
    pub id: String,
    /// Description; empty: made from part number and manufacturer.
    #[serde(default)]
    pub description: String,
    /// Technology, e.g. `"SiC MOSFET"`; empty: `"MOSFET"`.
    #[serde(default)]
    pub technology: String,
    /// Who checked the values. Required.
    pub reviewer: String,
    /// Revision or date of the file, if known.
    #[serde(default)]
    pub revision: Option<String>,
    /// Where the file was obtained, if known.
    #[serde(default)]
    pub url: Option<String>,
    /// Drain-source voltage rating in V (> 0); needed if [`PlecsModel::v_max`] is `None`, else it
    /// replaces it.
    #[serde(default)]
    pub v_ds_max: Option<f64>,
    /// Freewheeling device of the E_on measurement and recovery of the part, which the file does not state.
    /// Default: nothing stated.
    #[serde(default)]
    pub freewheel: FreewheelData,
}

/// Table on a rectilinear grid; the first axis varies fastest.
#[derive(Debug, Clone, PartialEq)]
struct Table {
    axes: Vec<Vec<f64>>,
    values: Vec<f64>,
}

impl Table {
    fn new(what: &str, axes: Vec<Vec<f64>>, values: Vec<f64>) -> Result<Self> {
        for a in &axes {
            if a.is_empty() || a.windows(2).any(|w| w[1] < w[0]) {
                return Err(bad(format!("{what}: every axis needs increasing values")));
            }
        }
        let n = axes
            .iter()
            .try_fold(1usize, |n, a| n.checked_mul(a.len()))
            .filter(|&n| n <= MAX_TABLE_POINTS)
            .ok_or_else(|| bad(format!("{what}: more than {MAX_TABLE_POINTS} points")))?;
        if values.len() != n {
            return Err(bad(format!(
                "{what}: {} values for a grid of {n} points",
                values.len()
            )));
        }
        Ok(Self { axes, values })
    }

    /// Linear interpolation at `x` (one value per axis, `names` for the errors).
    fn at(&self, what: &str, names: &[&str], x: &[f64]) -> Parsed<f64> {
        if x.len() != self.axes.len() {
            return Err(format!(
                "{what} has {} axes, got {} values",
                self.axes.len(),
                x.len()
            ));
        }
        // Lower grid index and weight of the upper neighbour per axis.
        let mut cell = Vec::with_capacity(x.len());
        for (d, (a, &x)) in self.axes.iter().zip(x).enumerate() {
            if a.len() == 1 {
                cell.push((0, 0.0));
                continue;
            }
            let (lo, hi) = (a[0], a[a.len() - 1]);
            let slack = 1e-9 * (hi - lo);
            if !(x >= lo - slack && x <= hi + slack) {
                let name = names.get(d).copied().unwrap_or("axis");
                return Err(format!(
                    "{what}: {name} = {x} is outside the data of the file, {lo} to {hi}"
                ));
            }
            let k = a.partition_point(|&p| p <= x).clamp(1, a.len() - 1) - 1;
            let width = a[k + 1] - a[k];
            let w = if width > 0.0 { (x - a[k]) / width } else { 1.0 };
            cell.push((k, w.clamp(0.0, 1.0)));
        }
        let mut sum = 0.0;
        for corner in 0..1usize << cell.len() {
            let (mut weight, mut index, mut stride) = (1.0, 0, 1);
            for (d, &(k, w)) in cell.iter().enumerate() {
                let up = corner >> d & 1;
                weight *= if up == 1 { w } else { 1.0 - w };
                index += stride * (k + up);
                stride *= self.axes[d].len();
            }
            if weight != 0.0 {
                sum += weight * self.values[index];
            }
        }
        Ok(sum)
    }
}

/// A loss or voltage drop: table, formula, or a formula of the table value.
#[derive(Debug, Clone)]
struct Law {
    what: &'static str,
    /// Axes: current, (voltage,) junction temperature.
    table: Option<Table>,
    /// The formula, or why it cannot be read: that is an error only where the law is used.
    formula: Option<std::result::Result<Formula, String>>,
}

/// Thermal description of one device in the PLECS format.
#[derive(Debug, Clone)]
pub struct PlecsModel {
    /// Part number as in the file.
    pub part_number: String,
    /// Manufacturer as in the file.
    pub manufacturer: String,
    /// Device type as in the file, e.g. `"MOSFET with Diode"`.
    pub device_type: String,
    /// The variables that the user sets, without `v` and `T`.
    pub variables: Vec<PlecsVariable>,
    /// Upper limit of the variable `v` in V: the blocking voltage.
    pub v_max: Option<f64>,
    /// Upper limit of the variable `T` in °C: the junction temperature.
    pub t_j_max: Option<f64>,
    /// Lines of the comment, without empty ones.
    pub comment: Vec<String>,
    /// Thermal model junction to case (R in K/W, τ in s); `None` without elements in the file.
    pub z_th_jc: Option<Foster>,
    constants: BTreeMap<String, f64>,
    tables: BTreeMap<String, Table>,
    turn_on: Option<Law>,
    turn_off: Option<Law>,
    gate_on: Option<Law>,
    gate_off: Option<Law>,
}

fn child<'a>(n: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    n.children().find(|c| c.tag_name().name() == name)
}

fn children<'a>(n: Node<'a, 'a>, name: &'static str) -> impl Iterator<Item = Node<'a, 'a>> {
    n.children().filter(move |c| c.tag_name().name() == name)
}

/// The whole text of `n`, also behind a comment inside it.
fn own_text(n: Node) -> String {
    let parts = n.children().filter(Node::is_text).filter_map(|t| t.text());
    parts.collect::<String>().trim().to_owned()
}

fn text(n: Node, name: &str) -> String {
    child(n, name).map(own_text).unwrap_or_default()
}

fn number(what: &str, s: &str) -> Result<f64> {
    match s.trim().parse::<f64>() {
        Ok(x) if x.is_finite() => Ok(x),
        _ => Err(bad(format!("{what}: \"{}\" is not a number", clip(s)))),
    }
}

/// The start of `s` for an error text.
fn clip(s: &str) -> String {
    s.trim().chars().take(40).collect()
}

fn numbers(what: &str, s: &str) -> Result<Vec<f64>> {
    s.split_whitespace().map(|x| number(what, x)).collect()
}

fn optional(what: &str, n: Node, name: &str) -> Result<Option<f64>> {
    let s = text(n, name);
    if s.is_empty() {
        Ok(None)
    } else {
        number(what, &s).map(Some)
    }
}

/// Numbers of the innermost rows of `n` in document order: `levels` names the nested elements
/// from the outside to the rows.
fn rows(what: &str, n: Node, levels: &[&'static str], out: &mut Vec<f64>) -> Result<()> {
    match levels.split_first() {
        None => out.extend(numbers(what, &own_text(n))?),
        Some((first, rest)) => {
            for c in n.children().filter(|c| c.tag_name().name() == *first) {
                rows(what, c, rest, out)?;
            }
        }
    }
    Ok(())
}

/// The values below the element `values` of `n`, times its `scale`.
fn scaled(what: &str, n: Node, values: &str, levels: &[&'static str]) -> Result<Vec<f64>> {
    let e = child(n, values).ok_or_else(|| bad(format!("{what}: {values} is missing")))?;
    let scale = e.attribute("scale").map_or(Ok(1.0), |s| number(what, s))?;
    let mut out = Vec::new();
    rows(what, e, levels, &mut out)?;
    out.iter_mut().for_each(|x| *x *= scale);
    Ok(out)
}

fn axes(what: &str, n: Node, names: &[&str]) -> Result<Vec<Vec<f64>>> {
    names
        .iter()
        .map(|a| numbers(what, &text(n, a)))
        .collect::<Result<_>>()
}

impl Law {
    /// `values`/`levels`: element with the table; `axis_names`: its axes, fastest first.
    fn read(
        what: &'static str,
        n: Node,
        axis_names: &[&str],
        values: &str,
        levels: &[&'static str],
    ) -> Result<Self> {
        let method = text(n, "ComputationMethod");
        let (with_table, with_formula) = match method.as_str() {
            "" | "Table only" => (true, false),
            "Table and formula" => (true, true),
            "Formula only" => (false, true),
            m => {
                return Err(bad(format!(
                    "{what}: unknown computation method \"{}\"",
                    clip(m)
                )))
            }
        };
        let table = if with_table {
            let v = scaled(what, n, values, levels)?;
            Some(Table::new(what, axes(what, n, axis_names)?, v)?)
        } else {
            None
        };
        let formula = with_formula.then(|| Formula::parse(&text(n, "Formula")));
        Ok(Self {
            what,
            table,
            formula,
        })
    }
}

impl PlecsModel {
    /// Reads the text of a PLECS thermal description.
    ///
    /// Errors ([`Error::InvalidParameter`]): larger than [`MAX_PLECS_BYTES`], not XML, not a thermal
    /// description of one device, or a table that does not match its axes. The message names the
    /// element.
    pub fn parse(xml: &str) -> Result<Self> {
        if xml.len() > MAX_PLECS_BYTES {
            return Err(bad(format!("larger than {MAX_PLECS_BYTES} bytes")));
        }
        let doc = Document::parse(xml.trim_start_matches('\u{feff}'))
            .map_err(|e| bad(format!("not readable as XML: {e}")))?;
        let root = doc.root_element();
        if root.tag_name().name() != "SemiconductorLibrary" {
            return Err(bad(
                "not a thermal description (no SemiconductorLibrary element)",
            ));
        }
        let package = child(root, "Package").ok_or_else(|| bad("the Package is missing"))?;
        let data = child(package, "SemiconductorData")
            .ok_or_else(|| bad("the SemiconductorData are missing"))?;
        let mut m = Self {
            part_number: package.attribute("partnumber").unwrap_or("").to_owned(),
            manufacturer: package.attribute("vendor").unwrap_or("").to_owned(),
            device_type: data.attribute("type").unwrap_or("").to_owned(),
            variables: Vec::new(),
            v_max: None,
            t_j_max: None,
            comment: Vec::new(),
            z_th_jc: None,
            constants: BTreeMap::new(),
            tables: BTreeMap::new(),
            turn_on: None,
            turn_off: None,
            gate_on: None,
            gate_off: None,
        };
        if let Some(c) = child(package, "Constants") {
            check_count("constants", children(c, "Constant").count())?;
            for c in children(c, "Constant") {
                let name = text(c, "Name");
                let value = number(&name, &text(c, "Value"))?;
                m.constants.insert(name, value);
            }
        }
        if let Some(v) = child(package, "Variables") {
            check_count("variables", children(v, "Variable").count())?;
            for v in children(v, "Variable") {
                let name = text(v, "Name");
                let (min, max) = (
                    optional(&name, v, "MinValue")?,
                    optional(&name, v, "MaxValue")?,
                );
                match name.as_str() {
                    "" => return Err(bad("a variable without a name")),
                    "v" => m.v_max = max,
                    "T" => m.t_j_max = max,
                    "i" => {}
                    _ => {
                        let default = optional(&name, v, "DefaultValue")?;
                        m.variables.push(PlecsVariable {
                            description: text(v, "Description"),
                            default: default.or(min).unwrap_or(0.0),
                            name,
                            min,
                            max,
                        });
                    }
                }
            }
        }
        if let Some(t) = child(package, "CustomTables") {
            check_count("tables", t.children().filter(Node::is_element).count())?;
            for t in t.children().filter(Node::is_element) {
                let name = text(t, "Name");
                let (axis_names, levels): (&[&str], &[&'static str]) = match t.tag_name().name() {
                    "Table1D" => (&["XAxis"], &[]),
                    "Table2D" => (&["XAxis", "YAxis"], &["YDimension"]),
                    "Table3D" => (&["XAxis", "YAxis", "ZAxis"], &["ZDimension", "YDimension"]),
                    other => return Err(bad(format!("unknown table type {}", clip(other)))),
                };
                let values = scaled(&name, t, "FunctionValues", levels)?;
                let table = Table::new(&name, axes(&name, t, axis_names)?, values)?;
                m.tables.insert(name, table);
            }
        }
        let energy = |what, name| {
            child(data, name)
                .map(|n| {
                    let axes = ["CurrentAxis", "VoltageAxis", "TemperatureAxis"];
                    Law::read(what, n, &axes, "Energy", &["Temperature", "Voltage"])
                })
                .transpose()
        };
        m.turn_on = energy("turn-on loss", "TurnOnLoss")?;
        m.turn_off = energy("turn-off loss", "TurnOffLoss")?;
        for n in children(data, "ConductionLoss") {
            let axes = ["CurrentAxis", "TemperatureAxis"];
            let law = |what| Law::read(what, n, &axes, "VoltageDrop", &["Temperature"]);
            match n.attribute("gate") {
                Some("off") => m.gate_off = Some(law("conduction loss with the gate off")?),
                _ => m.gate_on = Some(law("conduction loss")?),
            }
        }
        let branches = |n| children(n, "ThermalModel").flat_map(|m| children(m, "Branch"));
        m.z_th_jc = branches(package)
            .chain(branches(data))
            .chain(children(data, "ThermalChain"))
            .find(|n| child(*n, "RCElement").is_some())
            .map(thermal_chain)
            .transpose()?;
        m.comment = child(package, "Comment")
            .map(|c| {
                children(c, "Line")
                    .map(own_text)
                    .filter(|l| !l.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Ok(m)
    }

    /// Largest blocking voltage (V) and a middle current (A) of the turn-on table, 25 °C and the
    /// default of every variable. Files of diodes have an empty turn-on table: then the current is
    /// from the conduction table and the voltage is [`Self::v_max`], or 1 V.
    ///
    /// The current is the point of the table next to half of its end at which the file has all
    /// values; some files have conduction data for a part of the currents only.
    pub fn default_conditions(&self) -> PlecsConditions {
        fn table(law: &Option<Law>) -> Option<&Table> {
            law.as_ref()?.table.as_ref()
        }
        let positive = |t: Option<&Table>, axis: usize| {
            t.map_or(Vec::new(), |t| positive_points(&t.axes[axis]))
        };
        let on = table(&self.turn_on);
        let mut currents = positive(on, 0);
        if currents.is_empty() {
            currents = positive(table(&self.gate_on), 0);
        }
        let v = positive(on, 1).last().copied().or(self.v_max);
        let mut c = PlecsConditions {
            i: 1.0,
            v: v.filter(|v| *v > 0.0).unwrap_or(1.0),
            t_j: T_REF,
            variables: self.with_defaults(&BTreeMap::new()),
        };
        let half = 0.5 * currents.last().copied().unwrap_or(0.0);
        currents.sort_by(|a, b| (a - half).abs().total_cmp(&(b - half).abs()));
        let works = |i: &f64| {
            let c = PlecsConditions { i: *i, ..c.clone() };
            self.values(&c).is_ok()
        };
        let i = currents.iter().take(MAX_TRIALS).copied().find(works);
        c.i = i.or(currents.first().copied()).unwrap_or(1.0);
        c
    }

    /// `variables` and the default of every other variable of the file.
    fn with_defaults(&self, variables: &BTreeMap<String, f64>) -> BTreeMap<String, f64> {
        let mut all: BTreeMap<String, f64> = self
            .variables
            .iter()
            .map(|v| (v.name.clone(), v.default))
            .collect();
        all.extend(variables.clone());
        all
    }

    fn check(&self, c: &PlecsConditions) -> Result<()> {
        for (name, x) in [("current", c.i), ("voltage", c.v)] {
            if !(x.is_finite() && x > 0.0) {
                return Err(bad(format!("the {name} must be finite and > 0")));
            }
        }
        if !c.t_j.is_finite() {
            return Err(bad("the junction temperature must be finite"));
        }
        for (name, &x) in &c.variables {
            let v = self
                .variables
                .iter()
                .find(|v| v.name == *name)
                .ok_or_else(|| bad(format!("has no variable \"{}\"", clip(name))))?;
            let inside = v.min.is_none_or(|m| x >= m) && v.max.is_none_or(|m| x <= m);
            if !(x.is_finite() && inside) {
                let limit = |l: Option<f64>| l.map_or("-".to_owned(), |l| l.to_string());
                return Err(bad(format!(
                    "{name} = {x} is outside the range of the file, {} to {}",
                    limit(v.min),
                    limit(v.max)
                )));
            }
        }
        Ok(())
    }

    /// `law` at current `i` (A, signed), voltage `v` (V) and junction temperature `t` (°C);
    /// `v` is `None` for a conduction loss, `variables` are from [`Self::with_defaults`].
    fn value(
        &self,
        law: &Law,
        variables: &BTreeMap<String, f64>,
        i: f64,
        v: Option<f64>,
        t: f64,
    ) -> Result<f64> {
        let table = match (&law.table, v) {
            (Some(table), Some(v)) => Some((
                "E",
                table
                    .at(law.what, &["i", "v", "T"], &[i, v, t])
                    .map_err(bad)?,
            )),
            (Some(table), None) => {
                Some(("V", table.at(law.what, &["i", "T"], &[i, t]).map_err(bad)?))
            }
            (None, _) => None,
        };
        let value = match (&law.formula, table) {
            (None, Some((_, x))) => x,
            (Some(f), table) => {
                let name = |n: &str| match (n, table) {
                    ("i", _) => Some(i),
                    ("v", _) => v,
                    ("T", _) => Some(t),
                    (n, Some((m, x))) if n == m => Some(x),
                    _ => variables.get(n).or_else(|| self.constants.get(n)).copied(),
                };
                f.as_ref()
                    .map_err(Clone::clone)
                    .and_then(|f| f.evaluate(&name, &self.tables))
                    .map_err(|e| bad(format!("{}: {e}", law.what)))?
            }
            (None, None) => return Err(bad(format!("{}: no data", law.what))),
        };
        if !value.is_finite() {
            return Err(bad(format!(
                "{}: no finite value at {i} A, {}{t} °C",
                law.what,
                v.map_or(String::new(), |v| format!("{v} V, "))
            )));
        }
        Ok(value)
    }

    /// On-state voltage in V at current `i` (A) and junction temperature `t` (°C).
    fn v_on(&self, variables: &BTreeMap<String, f64>, i: f64, t: f64) -> Result<Option<f64>> {
        let law = self.gate_on.as_ref();
        law.map(|law| self.value(law, variables, i, None, t))
            .transpose()
    }

    /// Energies, on-state voltage and diode voltage at `c`.
    ///
    /// Errors ([`Error::InvalidParameter`]): `c` out of range, outside the tables of the file, an
    /// unknown variable, a formula that cannot be evaluated, or a negative energy. The resistance
    /// at 25 °C and the body diode, for which files often have no data at `c`, are then `None` and
    /// have a note.
    pub fn values(&self, c: &PlecsConditions) -> Result<PlecsValues> {
        self.check(c)?;
        let variables = &self.with_defaults(&c.variables);
        let energy = |law: &Option<Law>| -> Result<Option<f64>> {
            let Some(law) = law else { return Ok(None) };
            let e = self.value(law, variables, c.i, Some(c.v), c.t_j)?;
            if e < 0.0 {
                return Err(bad(format!("{}: negative energy {e} J", law.what)));
            }
            Ok(Some(e))
        };
        let mut notes = Vec::new();
        let mut or_note = |x: Result<Option<f64>>| {
            x.unwrap_or_else(|e| {
                notes.push(e.to_string());
                None
            })
        };
        let (e_on, e_off) = (energy(&self.turn_on)?, energy(&self.turn_off)?);
        let v_on = self.v_on(variables, c.i, c.t_j)?;
        let v_on_25 = or_note(self.v_on(variables, c.i, T_REF));
        let diode = self.gate_off.as_ref();
        let v_diode = or_note(
            diode
                .map(|law| self.value(law, variables, -c.i, None, c.t_j))
                .transpose(),
        );
        Ok(PlecsValues {
            e_on,
            e_off,
            v_on,
            r_on: v_on.map(|v| v / c.i),
            r_on_25: v_on_25.map(|v| v / c.i),
            v_diode: v_diode.map(f64::abs),
            notes,
        })
    }

    /// Turn-on and turn-off energy over the current and voltage grid of the file at the
    /// `temperatures` (°C, strictly increasing) and the `variables` (missing ones have their
    /// default). Points with a current or voltage that is not > 0 are left out.
    ///
    /// Errors: as [`PlecsModel::values`], and a file without an energy table.
    pub fn energy_tables(
        &self,
        variables: &BTreeMap<String, f64>,
        temperatures: &[f64],
    ) -> Result<(SwitchingEnergyTable, SwitchingEnergyTable)> {
        let c = PlecsConditions {
            i: 1.0,
            v: 1.0,
            t_j: T_REF,
            variables: self.with_defaults(variables),
        };
        self.check(&c)?;
        if temperatures.len() > MAX_TRIALS {
            return Err(bad(format!("more than {MAX_TRIALS} temperatures")));
        }
        let table = |law: &Option<Law>| -> Result<SwitchingEnergyTable> {
            let law = law
                .as_ref()
                .ok_or_else(|| bad("has no switching energies"))?;
            let t = law
                .table
                .as_ref()
                .ok_or_else(|| bad(format!("{}: has no table", law.what)))?;
            let (currents, voltages) = (positive_points(&t.axes[0]), positive_points(&t.axes[1]));
            if currents.is_empty() || voltages.is_empty() {
                return Err(bad(format!("{}: the table is empty", law.what)));
            }
            let mut e = Vec::new();
            for &t_j in temperatures {
                for &v in &voltages {
                    for &i in &currents {
                        e.push(self.value(law, &c.variables, i, Some(v), t_j)?);
                    }
                }
            }
            SwitchingEnergyTable::new(currents, voltages, temperatures.to_vec(), e)
        };
        Ok((table(&self.turn_on)?, table(&self.turn_off)?))
    }

    /// Library record of a MOSFET with the values at `c`.
    ///
    /// The record scales the switching energies linearly with current and voltage from `c`
    /// ([`MosfetParams::switching_loss`]) and R_DS(on) linearly with the temperature from its
    /// value at 25 °C through the one at `c.t_j`; if that is 25 °C, through the one at the
    /// highest temperature of the file or, without data there, the next of 150, 125 and 100 °C. The
    /// energies are straight lines through the same two temperatures; without data at one of them they
    /// are constant. The record is therefore exact at `c`: choose the operating point of the converter.
    /// The source of the record names the file and the conditions.
    ///
    /// Errors ([`Error::InvalidParameter`]): as [`PlecsModel::values`], a device that is not a
    /// MOSFET, a value that the file does not have (energies, on-state voltage, thermal chain,
    /// voltage rating), or a record that the library rejects.
    pub fn mosfet_record(&self, c: &PlecsConditions, input: &PlecsRecordInput) -> Result<Switch> {
        if !self.is_mosfet() {
            return Err(bad(format!(
                "\"{}\" is not a MOSFET; only MOSFETs can be added to the library",
                clip(&self.device_type)
            )));
        }
        let missing = |what: &str| bad(format!("has no {what}"));
        if input.reviewer.trim().is_empty() {
            return Err(bad(
                "the record needs the name of the person who checked it",
            ));
        }
        let v = self.values(c)?;
        let variables = self.with_defaults(&c.variables);
        let r_at = |t: f64| -> Result<f64> {
            let v = self.v_on(&variables, c.i, t)?;
            let v = v.ok_or_else(|| missing("conduction loss"))?;
            if v <= 0.0 {
                return Err(bad(format!(
                    "the on-state voltage at {t} °C is {v} V, it must be > 0"
                )));
            }
            Ok(v / c.i)
        };
        let r_25 = r_at(T_REF)?;
        // Second point of the straight line R_DS(on)(T).
        let (t_hot, r_hot) = if (c.t_j - T_REF).abs() > 1.0 {
            (c.t_j, r_at(c.t_j)?)
        } else {
            let top = self.t_j_max.filter(|t| *t > T_REF + 1.0);
            let lower = [150.0, 125.0, 100.0];
            top.into_iter()
                .chain(lower.into_iter().filter(|t| top.is_none_or(|m| *t < m)))
                .find_map(|t| Some((t, r_at(t).ok()?)))
                .ok_or_else(|| missing("on-state voltage above 25 °C at these conditions"))?
        };
        let slope = if (r_hot / r_25 - 1.0).abs() < 1e-9 {
            "R_DS(on) without temperature dependence in the file".to_owned()
        } else {
            format!("R_DS(on) slope from 25 °C and {t_hot} °C")
        };
        // Energy at 25 °C and temperature coefficient of the straight line through 25 °C and `t_hot`.
        let line = |law: &Option<Law>, e: f64| -> (f64, f64) {
            let at = |t: f64| {
                let law = law.as_ref()?;
                self.value(law, &variables, c.i, Some(c.v), t).ok()
            };
            match (at(T_REF), at(t_hot)) {
                (Some(cold), Some(hot)) if cold > 0.0 && hot >= 0.0 => {
                    (cold, (hot / cold - 1.0) / (t_hot - T_REF))
                }
                _ => (e, 0.0),
            }
        };
        let e_on = line(
            &self.turn_on,
            v.e_on.ok_or_else(|| missing("turn-on loss"))?,
        );
        let e_off = line(
            &self.turn_off,
            v.e_off.ok_or_else(|| missing("turn-off loss"))?,
        );
        let slope = if e_on.1 == 0.0 && e_off.1 == 0.0 {
            slope
        } else {
            format!("{slope}, E_on and E_off slope from 25 °C and {t_hot} °C")
        };
        let conditions: Vec<String> = variables
            .iter()
            .map(|(name, x)| format!("{name} = {x}"))
            .collect();
        let or = |s: &str, default: String| {
            if s.trim().is_empty() {
                default
            } else {
                s.trim().to_owned()
            }
        };
        let user = match freewheel_entries(&input.freewheel).join(", ") {
            s if s.is_empty() => s,
            s => format!("; user input: {s}"),
        };
        let record = Switch {
            id: input.id.trim().to_owned(),
            description: or(
                &input.description,
                format!("{} {} (PLECS model)", self.manufacturer, self.part_number)
                    .trim()
                    .to_owned(),
            ),
            technology: or(&input.technology, "MOSFET".to_owned()),
            v_ds_max: input
                .v_ds_max
                .or(self.v_max)
                .filter(|v| v.is_finite() && *v > 0.0)
                .ok_or_else(|| missing("voltage rating: enter it"))?,
            electrical: MosfetParams {
                r_ds_on_25: r_25,
                r_ds_on_tc: (r_hot / r_25 - 1.0) / (t_hot - T_REF),
                e_on_ref: e_on.0,
                e_off_ref: e_off.0,
                i_ref: c.i,
                v_ref: c.v,
                e_on_tc: e_on.1,
                e_off_tc: e_off.1,
                freewheel: input.freewheel,
            },
            z_th_jc: self
                .z_th_jc
                .clone()
                .ok_or_else(|| missing("thermal chain"))?,
            t_j_max: self.t_j_max,
            source: Source::Datasheet(DatasheetRef {
                title: format!("PLECS thermal model {}", self.part_number)
                    .trim()
                    .to_owned(),
                manufacturer: or(&self.manufacturer, "not stated".to_owned()),
                document_number: None,
                revision: or(
                    input.revision.as_deref().unwrap_or(""),
                    "not stated in the file".to_owned(),
                ),
                page: format!(
                    "E_on, E_off, R_DS(on) at {} A, {} V, {} °C{}{}; {slope}; thermal chain{user}",
                    c.i,
                    c.v,
                    c.t_j,
                    if conditions.is_empty() { "" } else { ", " },
                    conditions.join(", ")
                ),
                url: input.url.clone().filter(|u| !u.trim().is_empty()),
                // Read by this parser, not by an AI model.
                extracted_by: ExtractedBy::Manual {
                    by: input.reviewer.trim().to_owned(),
                },
            }),
        };
        record
            .validate()
            .map_err(|e| Error::InvalidParameter(e.to_string()))?;
        Ok(record)
    }

    /// The file describes a MOSFET, with or without its body diode.
    pub fn is_mosfet(&self) -> bool {
        self.device_type.to_ascii_uppercase().contains("MOSFET")
    }
}

/// The points > 0 of an axis, each once.
fn positive_points(axis: &[f64]) -> Vec<f64> {
    let mut a: Vec<f64> = axis.iter().copied().filter(|&x| x > 0.0).collect();
    a.dedup();
    a
}

fn check_count(what: &str, n: usize) -> Result<()> {
    if n > MAX_NAMES {
        return Err(bad(format!("more than {MAX_NAMES} {what}")));
    }
    Ok(())
}

fn thermal_chain(n: Node) -> Result<Foster> {
    let what = "thermal chain";
    if children(n, "RCElement").nth(MAX_CHAIN).is_some() {
        return Err(bad(format!("{what}: more than {MAX_CHAIN} elements")));
    }
    let mut pairs = Vec::new();
    for e in children(n, "RCElement") {
        let get = |names: [&str; 2]| {
            names
                .iter()
                .find_map(|a| e.attribute(*a))
                .map(|s| number(what, s))
                .transpose()
        };
        let r = get(["R", "r"])?.ok_or_else(|| bad(format!("{what}: an element without R")))?;
        pairs.push((r, get(["C", "c"])?, get(["Tau", "tau"])?));
    }
    let no_c = || bad(format!("{what}: an element without C"));
    // Without a type the elements tell: only a Foster chain has time constants.
    let foster = match n.attribute("type").map(str::to_ascii_lowercase).as_deref() {
        Some("foster") => true,
        Some("cauer") => false,
        None => pairs.iter().all(|(_, _, tau)| tau.is_some()),
        Some(t) => return Err(bad(format!("{what}: unknown type \"{}\"", clip(t)))),
    };
    if foster {
        let elements = pairs
            .into_iter()
            .map(|(r, c, tau)| {
                let tau = tau.or(c.map(|c| r * c)).ok_or_else(no_c)?;
                Ok(FosterElement { r, tau })
            })
            .collect::<Result<_>>()?;
        return Foster::new(elements);
    }
    let elements = pairs
        .into_iter()
        .map(|(r, c, _)| {
            let c = c.ok_or_else(no_c)?;
            Ok(CauerElement { r, c })
        })
        .collect::<Result<_>>()?;
    Cauer::new(elements)?.to_foster()
}

/// One step of a formula in postfix order: it takes its values from the stack and leaves one.
#[derive(Debug, Clone)]
enum Step {
    Number(f64),
    Name(String),
    Negate,
    Binary(fn(f64, f64) -> f64),
    Unary(fn(f64) -> f64),
    /// Table and number of arguments (count).
    Lookup(String, usize),
}

/// A formula, read once and evaluated at many points.
#[derive(Debug, Clone)]
struct Formula(Vec<Step>);

impl Formula {
    fn parse(text: &str) -> std::result::Result<Self, String> {
        if text.is_empty() {
            return Err("the formula is missing".into());
        }
        if text.len() > MAX_FORMULA_BYTES {
            return Err(format!("formula longer than {MAX_FORMULA_BYTES} bytes"));
        }
        let mut p = Parser {
            rest: text,
            depth: 0,
            steps: Vec::new(),
        };
        p.sum()?;
        match p.peek() {
            None => Ok(Self(p.steps)),
            Some(_) => Err(p.error("unexpected text")),
        }
    }

    fn evaluate(
        &self,
        names: &dyn Fn(&str) -> Option<f64>,
        tables: &BTreeMap<String, Table>,
    ) -> std::result::Result<f64, String> {
        // The parser leaves the right number of values for every step.
        let empty = || "formula: a value is missing".to_owned();
        let mut stack: Vec<f64> = Vec::new();
        for step in &self.0 {
            let x = match step {
                Step::Number(x) => *x,
                Step::Name(n) => {
                    names(n).ok_or_else(|| format!("formula: unknown name \"{}\"", clip(n)))?
                }
                Step::Negate => -stack.pop().ok_or_else(empty)?,
                Step::Unary(f) => f(stack.pop().ok_or_else(empty)?),
                Step::Binary(f) => {
                    let b = stack.pop().ok_or_else(empty)?;
                    f(stack.pop().ok_or_else(empty)?, b)
                }
                Step::Lookup(t, n) => {
                    let table = tables
                        .get(t)
                        .ok_or_else(|| format!("formula: no table \"{}\"", clip(t)))?;
                    let args = stack.split_off(stack.len().checked_sub(*n).ok_or_else(empty)?);
                    table.at(
                        &format!("table \"{}\"", clip(t)),
                        &["first value", "second value", "third value"],
                        &args,
                    )?
                }
            };
            stack.push(x);
        }
        stack.pop().ok_or_else(empty)
    }
}

type Parsed<T = ()> = std::result::Result<T, String>;

/// Recursive descent; every method appends the steps of what it reads.
struct Parser<'a> {
    rest: &'a str,
    depth: usize,
    steps: Vec<Step>,
}

impl<'a> Parser<'a> {
    fn error(&self, m: &str) -> String {
        format!("formula: {m} at \"{}\"", clip(self.rest))
    }

    fn peek(&mut self) -> Option<char> {
        self.rest = self.rest.trim_start();
        self.rest.chars().next()
    }

    fn take(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.rest = &self.rest[c.len_utf8()..];
        }
        found
    }

    fn expect(&mut self, c: char) -> Parsed {
        if self.take(c) {
            Ok(())
        } else {
            Err(self.error(&format!("'{c}' expected")))
        }
    }

    /// The longest prefix whose characters satisfy `f`.
    fn prefix(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let end = self.rest.find(|c| !f(c)).unwrap_or(self.rest.len());
        let (a, b) = self.rest.split_at(end);
        self.rest = b;
        a
    }

    fn sum(&mut self) -> Parsed {
        self.depth += 1;
        if self.depth > MAX_FORMULA_DEPTH {
            return Err(self.error("nested too deeply"));
        }
        self.product()?;
        loop {
            let f: fn(f64, f64) -> f64 = if self.take('+') {
                |a, b| a + b
            } else if self.take('-') {
                |a, b| a - b
            } else {
                self.depth -= 1;
                return Ok(());
            };
            self.product()?;
            self.steps.push(Step::Binary(f));
        }
    }

    fn product(&mut self) -> Parsed {
        self.sign()?;
        loop {
            let f: fn(f64, f64) -> f64 = if self.take('*') {
                |a, b| a * b
            } else if self.take('/') {
                |a, b| a / b
            } else {
                return Ok(());
            };
            self.sign()?;
            self.steps.push(Step::Binary(f));
        }
    }

    /// Reads signs; true if they negate.
    fn signs(&mut self) -> bool {
        let mut negative = false;
        loop {
            if self.take('-') {
                negative = !negative;
            } else if !self.take('+') {
                return negative;
            }
        }
    }

    /// Signs bind weaker than `^`: −2^2 = −4.
    fn sign(&mut self) -> Parsed {
        let negative = self.signs();
        self.power()?;
        if negative {
            self.steps.push(Step::Negate);
        }
        Ok(())
    }

    fn power(&mut self) -> Parsed {
        self.atom()?;
        // Left to right, as in MATLAB: 2^3^2 = 64.
        while self.take('^') {
            let negative = self.signs();
            self.atom()?;
            if negative {
                self.steps.push(Step::Negate);
            }
            self.steps.push(Step::Binary(f64::powf));
        }
        Ok(())
    }

    fn atom(&mut self) -> Parsed {
        let Some(c) = self.peek() else {
            return Err(self.error("a value is missing"));
        };
        if self.take('(') {
            self.sum()?;
            return self.expect(')');
        }
        if c.is_ascii_digit() || c == '.' {
            return self.literal();
        }
        if !(c.is_alphabetic() || c == '_') {
            return Err(self.error("a value is missing"));
        }
        let name = self.prefix(|c| c.is_alphanumeric() || c == '_');
        if !self.take('(') {
            self.steps.push(Step::Name(name.to_owned()));
            return Ok(());
        }
        let table = if name == "lookup" {
            let Some(quote) = self.peek().filter(|c| matches!(c, '\'' | '"')) else {
                return Err(self.error("the name of a table expected"));
            };
            self.take(quote);
            let t = self.prefix(|c| c != quote);
            self.expect(quote)?;
            self.expect(',')?;
            Some(t)
        } else {
            None
        };
        self.sum()?;
        let mut n = 1;
        while self.take(',') {
            self.sum()?;
            n += 1;
        }
        self.expect(')')?;
        self.steps.push(match (table, name, n) {
            (Some(t), _, n) => Step::Lookup(t.to_owned(), n),
            (_, "abs", 1) => Step::Unary(f64::abs),
            (_, "sqrt", 1) => Step::Unary(f64::sqrt),
            (_, "exp", 1) => Step::Unary(f64::exp),
            (_, "log", 1) => Step::Unary(f64::ln),
            (_, "log10", 1) => Step::Unary(f64::log10),
            (_, "pow", 2) => Step::Binary(f64::powf),
            (_, "min", 2) => Step::Binary(f64::min),
            (_, "max", 2) => Step::Binary(f64::max),
            _ => {
                return Err(self.error(&format!(
                    "unknown function \"{}\" with {n} values",
                    clip(name)
                )))
            }
        });
        Ok(())
    }

    fn literal(&mut self) -> Parsed {
        let b = self.rest.as_bytes();
        let digits = |mut k: usize| {
            while k < b.len() && (b[k].is_ascii_digit() || b[k] == b'.') {
                k += 1;
            }
            k
        };
        let mut end = digits(0);
        if end < b.len() && matches!(b[end], b'e' | b'E') {
            let sign = usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
            let after = digits(end + 1 + sign);
            if after > end + 1 + sign {
                end = after;
            }
        }
        let (a, rest) = self.rest.split_at(end);
        let x: f64 = a
            .parse()
            .ok()
            .filter(|x: &f64| x.is_finite())
            .ok_or_else(|| format!("formula: \"{}\" is not a number", clip(a)))?;
        self.steps.push(Step::Number(x));
        self.rest = rest;
        Ok(())
    }
}
