//! The thermal network of a schematic (since project format version 20, jouleon/jouleon#422): its nets,
//! checks and [`ThermalNetlist`].
//!
//! Thermal symbols are joined by the same wires and net labels as the circuit, but a net is either
//! electrical or thermal. The potential of a thermal net is its temperature, the flow heat in W. Ambient
//! and fixed temperatures have one pin: their other side is the surroundings. Heat capacities and heat
//! sources have a second pin `ref` that closes the circuit; open, it is the surroundings too. A heat source
//! takes its heat from `ref`, which may be any net. A heat capacity stores heat against a given
//! temperature, never between two nets: a body does not pass heat on without a temperature of its own. The
//! link to the circuit is [`super::SymbolData::DeviceHeat`] of a semiconductor or, since format version 24
//! (jouleon/jouleon#474), of a resistor. The network is solved in `jouleon-core` ([`jouleon_core::thermal::ThermalNetwork`]).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{Schematic, Severity, SymbolData, SymbolKind};

/// Where the heat of a semiconductor enters the drawn network ([`SymbolData::DeviceHeat`]). A resistor has no
/// junction: its net is its body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeatEntry {
    /// The net is the case: between junction and net lies Z_th,jc of the library part. A transistor and
    /// its diode in one package share the case.
    #[default]
    Case,
    /// The net is the junction itself: the drawn network holds its whole thermal path.
    Junction,
}

/// What a thermal net is in the calculation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalPlace {
    /// Node of the network: index in [`ThermalNetlist::nodes`].
    Node(usize),
    /// The ambient temperature of the thermal setup.
    Ambient,
    /// A fixed temperature in °C.
    Fixed(f64),
}

/// A thermal resistance between two nets.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ThermalLink {
    /// One side.
    pub a: ThermalPlace,
    /// Other side.
    pub b: ThermalPlace,
    /// Thermal resistance in K/W.
    pub r_th: f64,
}

/// A semiconductor or resistor at the drawn network.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceMount {
    /// Device name: that of the symbol, or `<name>.diode` for the diode of an IGBT symbol.
    pub device: String,
    /// Case or junction. A resistor is always at its body, here [`HeatEntry::Junction`]: no Z_th,jc lies between.
    pub at: HeatEntry,
    /// Its net.
    pub place: ThermalPlace,
}

/// The thermal network drawn in a schematic ([`super::SchematicNetlist::thermal`]).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ThermalNetlist {
    /// Names of the nodes: of the first net label on the net, else `th1`, `th2`, …
    pub nodes: Vec<String>,
    /// Thermal resistances.
    pub links: Vec<ThermalLink>,
    /// Heat capacities: node index and J/K.
    pub capacities: Vec<(usize, f64)>,
    /// Heat sources: node index and W; negative where a source takes its heat from.
    pub sources: Vec<(usize, f64)>,
    /// Semiconductors and resistors.
    pub devices: Vec<DeviceMount>,
    /// Probes on thermal nets: name and node index.
    pub probes: Vec<(String, usize)>,
}

impl ThermalNetlist {
    /// True if the schematic has no thermal network.
    pub fn is_empty(&self) -> bool {
        self.devices.is_empty() && self.nodes.is_empty()
    }

    /// Node index of the drawn name `name`: a node or a probe.
    pub fn node(&self, name: &str) -> Option<usize> {
        let probe = self.probes.iter().find(|(p, _)| p == name).map(|p| p.1);
        probe.or_else(|| self.nodes.iter().position(|n| n == name))
    }

    /// The mount of `device`: its own symbol, else that of the case it shares with `symbol`.
    pub fn mount(&self, device: &str, symbol: &str) -> Option<&DeviceMount> {
        let find = |name: &str| self.devices.iter().find(|d| d.device == name);
        find(device).or_else(|| find(symbol).filter(|d| d.at == HeatEntry::Case))
    }
}

/// What the thermal part needs of the net extraction.
pub(super) struct Nets<'a> {
    /// Net of every pin, per symbol.
    pub root: &'a [Vec<usize>],
    /// Nets with pins of the circuit.
    pub electrical: BTreeSet<usize>,
    /// The ground net.
    pub ground: Option<usize>,
    /// Names of the nets by labels.
    pub labels: &'a BTreeMap<usize, &'a str>,
}

/// A problem: severity, symbol, pin and message.
pub(super) type Problem = (Severity, usize, Option<usize>, String);

fn range_problem(d: &SymbolData) -> Option<String> {
    let positive = |name: &str, x: f64, unit: &str| {
        (!(x.is_finite() && x > 0.0)).then(|| format!("{name} = {x} {unit} must be finite and > 0"))
    };
    match d {
        SymbolData::ThermalResistor { r_th } => positive("r_th", *r_th, "K/W"),
        SymbolData::ThermalCapacitor { c_th } => positive("c_th", *c_th, "J/K"),
        SymbolData::HeatSource { p } => {
            (!p.is_finite()).then(|| format!("p = {p} W must be finite"))
        }
        SymbolData::FixedTemperature { t } => (!(t.is_finite() && *t > -273.15))
            .then(|| format!("t = {t} °C must be finite and above −273.15 °C")),
        _ => None,
    }
}

/// Checks the thermal symbols of `s` and builds their network.
pub(super) fn extract(s: &Schematic, nets: &Nets) -> (ThermalNetlist, Vec<Problem>) {
    let mut out = ThermalNetlist::default();
    let mut problems: Vec<Problem> = Vec::new();
    let symbols = || s.symbols.iter().enumerate();
    let thermal = || symbols().filter(|(_, y)| y.kind().is_thermal());
    let mut pins: BTreeMap<usize, usize> = BTreeMap::new();
    for (k, _) in thermal() {
        for r in &nets.root[k] {
            *pins.entry(*r).or_default() += 1;
        }
    }
    // The second pin of a heat capacity or heat source with nothing at it: the surroundings.
    let open_ref = |k: usize, j: usize| {
        let r = nets.root[k][j];
        let kind = s.symbols[k].kind();
        j == 1
            && matches!(kind, SymbolKind::ThermalCapacitor | SymbolKind::HeatSource)
            && pins[&r] == 1
            && !nets.electrical.contains(&r)
            && nets.ground != Some(r)
    };
    let given_temperature = |k: usize| -> Problem {
        let m = format!(
            "{}: this thermal net has a given temperature, so the part has no effect",
            s.symbols[k].label()
        );
        (Severity::Warning, k, None, m)
    };
    let mut error = |k: usize, pin: Option<usize>, m: String| {
        problems.push((
            Severity::Error,
            k,
            pin,
            format!("{}: {m}", s.symbols[k].label()),
        ));
    };

    // --- What every net is. Two fixed temperatures or ambient and a fixed one contradict each other.
    let mut fixed: BTreeMap<usize, ThermalPlace> = BTreeMap::new();
    for (k, y) in thermal() {
        let place = match y.data {
            SymbolData::ThermalAmbient => ThermalPlace::Ambient,
            SymbolData::FixedTemperature { t } => ThermalPlace::Fixed(t),
            _ => continue,
        };
        let r = nets.root[k][0];
        match fixed.get(&r) {
            Some(p) if *p != place => error(
                k,
                None,
                "this thermal net already has another given temperature".into(),
            ),
            _ => {
                fixed.insert(r, place);
            }
        }
    }
    for (k, _) in thermal() {
        if nets.root[k].len() > 1 && open_ref(k, 1) {
            fixed.insert(nets.root[k][1], ThermalPlace::Ambient);
        }
    }
    let mut auto = 0;
    let mut place_of: BTreeMap<usize, ThermalPlace> = fixed;
    // An automatic name is neither a net label nor the name of a symbol (a probe on the network).
    let names: BTreeSet<&str> = (nets.labels.values().copied())
        .chain(s.symbols.iter().map(|y| y.name.as_str()))
        .collect();
    for (k, _) in thermal() {
        for r in &nets.root[k] {
            if place_of.contains_key(r) {
                continue;
            }
            place_of.insert(*r, ThermalPlace::Node(out.nodes.len()));
            out.nodes.push(match nets.labels.get(r) {
                Some(n) => n.to_string(),
                None => loop {
                    auto += 1;
                    let n = format!("th{auto}");
                    if !names.contains(n.as_str()) {
                        break n;
                    }
                },
            });
        }
    }

    // --- Every symbol.
    let mut mixed: BTreeSet<usize> = BTreeSet::new();
    let mut mounted: BTreeMap<&str, usize> = BTreeMap::new();
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (k, y) in thermal() {
        let root = &nets.root[k];
        if let Some(m) = range_problem(&y.data) {
            error(k, None, m);
        }
        for (j, r) in root.iter().enumerate() {
            if Some(*r) == nets.ground {
                error(
                    k,
                    Some(j),
                    "a thermal net has no ground: use the ambient symbol".into(),
                );
            } else if nets.electrical.contains(r) {
                if mixed.insert(*r) {
                    error(
                        k,
                        Some(j),
                        "this net connects a thermal part with the circuit; heat enters the \
                         thermal network only through the symbol for the heat of a part"
                            .into(),
                    );
                }
            } else if open_ref(k, j) {
                open.push((k, j));
            } else if pins[r] == 1 {
                error(
                    k,
                    Some(j),
                    format!(
                        "pin {} is not connected to any other thermal part",
                        y.data.pin_offsets()[j].name
                    ),
                );
            }
        }
        let place = place_of[&root[0]];
        match &y.data {
            SymbolData::ThermalResistor { r_th } => {
                if root[0] == root[1] {
                    error(k, None, "both pins are on the same thermal net".into());
                }
                out.links.push(ThermalLink {
                    a: place,
                    b: place_of[&root[1]],
                    r_th: *r_th,
                });
            }
            SymbolData::ThermalCapacitor { c_th } => match (place, place_of[&root[1]]) {
                _ if root[0] == root[1] => {
                    error(k, None, "both pins are on the same thermal net".into())
                }
                (ThermalPlace::Node(_), ThermalPlace::Node(_)) => error(
                    k,
                    None,
                    "a heat capacity stores heat against the surroundings: connect one of its pins to \
                     ambient or to a fixed temperature"
                        .into(),
                ),
                (ThermalPlace::Node(n), _) | (_, ThermalPlace::Node(n)) => {
                    out.capacities.push((n, *c_th));
                }
                _ => {}
            },
            SymbolData::HeatSource { p } => {
                if root[0] == root[1] {
                    error(k, None, "both pins are on the same thermal net".into());
                }
                for (place, p) in [(place, *p), (place_of[&root[1]], -*p)] {
                    if let ThermalPlace::Node(n) = place {
                        out.sources.push((n, p));
                    }
                }
            }
            SymbolData::DeviceHeat { device, at } => {
                let (name, diode) = match device.strip_suffix(".diode") {
                    Some(n) => (n, true),
                    None => (device.as_str(), false),
                };
                let target = s.symbols.iter().find(|t| t.name == name);
                let kind = target.map(|t| &t.data);
                let known = match kind {
                    Some(SymbolData::Igbt { diode: d, .. }) => !diode || d.is_some(),
                    Some(SymbolData::Resistor { .. }) => !diode,
                    Some(
                        SymbolData::Mosfet { .. }
                        | SymbolData::Diode { .. }
                        | SymbolData::Thyristor { .. },
                    ) => !diode,
                    _ => false,
                };
                let resistor = matches!(kind, Some(SymbolData::Resistor { .. }));
                // The net of a resistor is its body.
                let at = if resistor { &HeatEntry::Junction } else { at };
                if !known {
                    error(
                        k,
                        None,
                        format!("the circuit has no semiconductor or resistor \"{device}\""),
                    );
                } else if !resistor && target.is_some_and(|t| t.part.is_none()) {
                    error(
                        k,
                        None,
                        format!("{name} needs a library part: its losses come from the data sheet"),
                    );
                }
                if let Some(first) = mounted.insert(device, k) {
                    error(
                        k,
                        None,
                        format!("{device} is already used by {}", s.symbols[first].label()),
                    );
                }
                let whole_igbt = matches!(kind, Some(SymbolData::Igbt { diode: Some(_), .. }));
                if *at == HeatEntry::Junction {
                    if !matches!(place, ThermalPlace::Node(_)) {
                        let what = if resistor { "a resistor" } else { "a junction" };
                        let m = "cannot sit at a given temperature: draw its thermal resistance";
                        error(k, None, format!("{what} {m}"));
                    }
                    let other = format!("{name}.diode");
                    let has_own = symbols().any(|(_, o)| {
                        matches!(&o.data, SymbolData::DeviceHeat { device, .. } if *device == other)
                    });
                    if whole_igbt && !diode && !has_own {
                        error(
                            k,
                            None,
                            format!(
                                "the diode has a junction of its own: add a symbol for {other}"
                            ),
                        );
                    }
                }
                out.devices.push(DeviceMount {
                    device: device.clone(),
                    at: *at,
                    place,
                });
            }
            _ => {}
        }
    }

    // --- The temperature coefficient of a resistor needs its temperature.
    for (k, y) in symbols() {
        let SymbolData::Resistor { tc, t_ref, .. } = y.data else {
            continue;
        };
        let out_of_range = if !tc.is_finite() {
            Some(format!("tc = {tc} 1/K must be finite"))
        } else if !(t_ref.is_finite() && t_ref > -273.15) {
            Some(format!(
                "t_ref = {t_ref} °C must be finite and above −273.15 °C"
            ))
        } else {
            None
        };
        if let Some(m) = out_of_range {
            problems.push((Severity::Error, k, None, format!("{}: {m}", y.label())));
        } else if tc != 0.0 && !mounted.contains_key(y.name.as_str()) {
            problems.push((
                Severity::Warning,
                k,
                None,
                format!(
                    "{}: the temperature coefficient has no effect without a symbol for the heat of this part",
                    y.label()
                ),
            ));
        }
    }

    // --- Paths to a given temperature.
    let mut reached = vec![false; out.nodes.len()];
    loop {
        let mut changed = false;
        for l in &out.links {
            let known = |p: ThermalPlace, reached: &[bool]| match p {
                ThermalPlace::Node(n) => reached[n],
                _ => true,
            };
            let either = known(l.a, &reached) || known(l.b, &reached);
            for p in [l.a, l.b] {
                if let ThermalPlace::Node(n) = p {
                    changed |= either && !reached[n];
                    reached[n] |= either;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut reported: BTreeSet<usize> = BTreeSet::new();
    for (k, y) in thermal() {
        for r in &nets.root[k] {
            let ThermalPlace::Node(n) = place_of[r] else {
                continue;
            };
            // An open pin has its own message; one per connected part is enough.
            if reached[n] || pins[r] == 1 || reported.contains(&n) {
                continue;
            }
            reported.extend(connected(&out.links, n, out.nodes.len()));
            problems.push((
                Severity::Error,
                k,
                None,
                format!(
                    "{}: this part of the thermal network has no path to ambient or a fixed \
                     temperature",
                    y.label()
                ),
            ));
        }
    }

    // --- Probes.
    for (k, y) in symbols() {
        if y.kind() == SymbolKind::Probe {
            match place_of.get(&nets.root[k][0]) {
                Some(ThermalPlace::Node(n)) => {
                    // Both would be the signal T(<name>).
                    if (out.nodes.iter().enumerate()).any(|(m, name)| m != *n && *name == y.name) {
                        problems.push((
                            Severity::Error,
                            k,
                            None,
                            format!(
                                "{}: another net of the thermal network has the name \"{}\"",
                                y.label(),
                                y.name
                            ),
                        ));
                    }
                    out.probes.push((y.name.clone(), *n));
                }
                Some(_) => problems.push(given_temperature(k)),
                None => {}
            }
        }
    }
    // --- Parts without effect.
    for (k, y) in thermal() {
        let given = |r: &usize| !matches!(place_of[r], ThermalPlace::Node(_));
        if matches!(y.data, SymbolData::ThermalCapacitor { .. }) && nets.root[k].iter().all(given) {
            problems.push(given_temperature(k));
        }
    }
    for (k, j) in open {
        problems.push((
            Severity::Warning,
            k,
            Some(j),
            format!(
                "{}: pin {} is open and counts as connected to ambient",
                s.symbols[k].label(),
                s.symbols[k].data.pin_offsets()[j].name
            ),
        ));
    }
    (out, problems)
}

/// Nodes that hang together with node `from` through `links`.
fn connected(links: &[ThermalLink], from: usize, nodes: usize) -> Vec<usize> {
    let mut group = vec![from];
    let mut seen = vec![false; nodes];
    seen[from] = true;
    let mut at = 0;
    while at < group.len() {
        for l in links {
            for (p, q) in [(l.a, l.b), (l.b, l.a)] {
                if let (ThermalPlace::Node(p), ThermalPlace::Node(q)) = (p, q) {
                    if p == group[at] && !seen[q] {
                        seen[q] = true;
                        group.push(q);
                    }
                }
            }
        }
        at += 1;
    }
    group
}
