//! Net extraction and design-rule checks of a [`Schematic`].

use std::collections::{BTreeMap, BTreeSet};

use jouleon_core::circuit::{Circuit, NodeId};

use super::thermal::{self, ThermalNetlist};
use super::{Diagnostic, GridPoint, Schematic, Severity, SymbolData};

/// Nets and diagnostics of a schematic.
pub(super) struct Analysis {
    /// Errors and warnings, wires first, then symbols in order.
    pub diags: Vec<Diagnostic>,
    /// Per symbol, per pin: node, `None` for a net without element pins.
    pub pin_node: Vec<Vec<Option<NodeId>>>,
    /// Node names; `nodes[k]` names `NodeId(k + 1)`.
    pub nodes: Vec<String>,
    /// Connectivity of every wire, pin and junction ([`super::SchematicNets`]).
    pub nets: super::SchematicNets,
    /// The thermal network.
    pub thermal: ThermalNetlist,
}

struct UnionFind(Vec<usize>);

impl UnionFind {
    fn new(n: usize) -> Self {
        Self((0..n).collect())
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            // Keep the smaller root: deterministic.
            let (lo, hi) = (ra.min(rb), ra.max(rb));
            self.0[hi] = lo;
        }
    }
}

/// True if `p` lies on the segment `a`–`b` (any direction, ends included).
fn on_segment(p: GridPoint, a: GridPoint, b: GridPoint) -> bool {
    let (px, py) = (i128::from(p.x), i128::from(p.y));
    let (ax, ay) = (i128::from(a.x), i128::from(a.y));
    let (bx, by) = (i128::from(b.x), i128::from(b.y));
    let cross = (bx - ax) * (py - ay) - (by - ay) * (px - ax);
    cross == 0 && px >= ax.min(bx) && px <= ax.max(bx) && py >= ay.min(by) && py <= ay.max(by)
}

fn wire_contains(points: &[GridPoint], p: GridPoint) -> bool {
    match points {
        [] => false,
        [only] => *only == p,
        _ => points.windows(2).any(|s| on_segment(p, s[0], s[1])),
    }
}

pub(super) fn is_ground_name(n: &str) -> bool {
    n == "0" || n.eq_ignore_ascii_case("gnd")
}

/// Kind name for messages.
fn kind_name(d: &SymbolData) -> &'static str {
    match d {
        SymbolData::VoltageSource { .. } => "voltage source",
        SymbolData::CurrentSource { .. } => "current source",
        SymbolData::Vcvs { .. } | SymbolData::Vccs { .. } => "controlled source",
        SymbolData::OpAmp { .. } => "amplifier output",
        _ => "part",
    }
}

/// Ranges of a choke that its elements do not check.
fn check_choke(d: &super::ChokeData) -> jouleon_core::Result<()> {
    d.choke(0.0).validate()?;
    match d.core {
        // Checks turns and cross-section; the flux density without a current is 0.
        Some(k)
            if d.choke(0.0).flux_density([0.0; 2], k.turns, k.a_e).is_err()
                || !(k.b_sat.is_finite() && k.b_sat > 0.0) =>
        {
            Err(jouleon_core::Error::InvalidParameter(format!(
                "core: needs turns >= 1, a_e > 0 m² and b_sat > 0 T, got {k:?}"
            )))
        }
        _ => Ok(()),
    }
}

pub(super) fn analyse(s: &Schematic) -> Analysis {
    let mut diags = Vec::new();
    let n_w = s.wires.len();
    let sym_diag = |diags: &mut Vec<Diagnostic>, sev, k: usize, at: Option<GridPoint>, m| {
        diags.push(Diagnostic {
            severity: sev,
            symbol: Some(k),
            wire: None,
            at: at.or(Some(s.symbols[k].position)),
            message: m,
        });
    };

    // --- Wires.
    for (k, w) in s.wires.iter().enumerate() {
        let wd = |m: String, at: Option<GridPoint>| Diagnostic {
            severity: Severity::Error,
            symbol: None,
            wire: Some(k),
            at,
            message: m,
        };
        if w.points.len() < 2 {
            diags.push(wd(
                format!("wire {k}: needs at least 2 points"),
                w.points.first().copied(),
            ));
            continue;
        }
        for seg in w.points.windows(2) {
            if seg[0].x != seg[1].x && seg[0].y != seg[1].y {
                diags.push(wd(
                    format!(
                        "wire {k}: segment {} – {} is neither horizontal nor vertical",
                        seg[0], seg[1]
                    ),
                    Some(seg[0]),
                ));
            }
        }
    }

    // --- Items: wires [0, n_w), then every pin.
    let pins: Vec<Vec<GridPoint>> = s.symbols.iter().map(|y| y.pins()).collect();
    let mut pin_item = Vec::with_capacity(pins.len());
    let mut n_items = n_w;
    for p in &pins {
        pin_item.push(n_items);
        n_items += p.len();
    }
    let mut uf = UnionFind::new(n_items);
    let mut pin_at: BTreeMap<GridPoint, Vec<usize>> = BTreeMap::new();
    for (k, p) in pins.iter().enumerate() {
        for (j, &pt) in p.iter().enumerate() {
            pin_at.entry(pt).or_default().push(pin_item[k] + j);
        }
    }
    let mut points: BTreeSet<GridPoint> = pin_at.keys().copied().collect();
    for w in &s.wires {
        points.extend(w.points.iter().copied());
    }
    let junctions: BTreeSet<GridPoint> = s.junctions.iter().copied().collect();
    points.extend(junctions.iter().copied());
    let wires_at = |p: GridPoint| -> Vec<usize> {
        (0..n_w)
            .filter(|&w| wire_contains(&s.wires[w].points, p))
            .collect()
    };
    for &p in &points {
        let mut its: Vec<usize> = pin_at.get(&p).cloned().unwrap_or_default();
        its.extend(wires_at(p));
        for w in its.windows(2) {
            uf.union(w[0], w[1]);
        }
    }
    // Every wire with itself is one net already (one item). Open wire ends and idle junctions.
    for (k, w) in s.wires.iter().enumerate() {
        if w.points.len() < 2 {
            continue;
        }
        for end in [w.points[0], w.points[w.points.len() - 1]] {
            let others = wires_at(end).into_iter().any(|o| o != k);
            if !others && !pin_at.contains_key(&end) && !junctions.contains(&end) {
                diags.push(Diagnostic {
                    severity: Severity::Warning,
                    symbol: None,
                    wire: Some(k),
                    at: Some(end),
                    message: format!("wire {k}: open end at {end}"),
                });
            }
        }
    }
    for &j in &junctions {
        if wires_at(j).is_empty() && !pin_at.contains_key(&j) {
            diags.push(Diagnostic {
                severity: Severity::Warning,
                symbol: None,
                wire: None,
                at: Some(j),
                message: format!("junction at {j} is on no wire or pin"),
            });
        }
    }

    // --- Net labels and ground.
    let mut first_label: BTreeMap<&str, usize> = BTreeMap::new();
    let mut ground_item: Option<usize> = None;
    let mut label_names: BTreeSet<&str> = BTreeSet::new();
    for (k, y) in s.symbols.iter().enumerate() {
        let item = pin_item[k];
        match &y.data {
            SymbolData::Ground => match ground_item {
                Some(g) => uf.union(g, item),
                None => ground_item = Some(item),
            },
            SymbolData::NetLabel { net } => {
                if net.trim().is_empty() {
                    sym_diag(
                        &mut diags,
                        Severity::Error,
                        k,
                        None,
                        format!("{}: net label without a name", y.label()),
                    );
                } else if is_ground_name(net) {
                    match ground_item {
                        Some(g) => uf.union(g, item),
                        None => ground_item = Some(item),
                    }
                } else {
                    label_names.insert(net);
                    match first_label.get(net.as_str()) {
                        Some(&f) => uf.union(f, item),
                        None => {
                            first_label.insert(net, item);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let ground_root = ground_item.map(|g| uf.find(g));

    // --- Net index of every wire, pin and junction (dense, by first item).
    let nets = {
        let mut dense: BTreeMap<usize, usize> = BTreeMap::new();
        let mut net_of = |uf: &mut UnionFind, item: usize| {
            let root = uf.find(item);
            let next = dense.len();
            *dense.entry(root).or_insert(next)
        };
        let wires: Vec<usize> = (0..n_w).map(|w| net_of(&mut uf, w)).collect();
        let pins: Vec<Vec<usize>> = pins
            .iter()
            .enumerate()
            .map(|(k, p)| {
                (0..p.len())
                    .map(|j| net_of(&mut uf, pin_item[k] + j))
                    .collect()
            })
            .collect();
        let junctions: Vec<Option<usize>> = s
            .junctions
            .iter()
            .map(|&j| {
                let item = pin_at
                    .get(&j)
                    .and_then(|v| v.first().copied())
                    .or_else(|| wires_at(j).first().copied())?;
                Some(net_of(&mut uf, item))
            })
            .collect();
        super::SchematicNets {
            count: dense.len(),
            wires,
            pins,
            junctions,
        }
    };

    // --- Element pins per net.
    let is_el: Vec<bool> = s.symbols.iter().map(|y| y.kind().is_element()).collect();
    let mut thermal_nets: BTreeSet<usize> = BTreeSet::new();
    for (k, y) in s.symbols.iter().enumerate() {
        if y.kind().is_thermal() {
            thermal_nets.extend((0..pins[k].len()).map(|j| uf.find(pin_item[k] + j)));
        }
    }
    let mut el_pins: BTreeMap<usize, usize> = BTreeMap::new();
    for (k, p) in pins.iter().enumerate() {
        if is_el[k] {
            for j in 0..p.len() {
                *el_pins.entry(uf.find(pin_item[k] + j)).or_default() += 1;
            }
        }
    }

    // --- Net names from labels (first label symbol by order); conflicts are warnings.
    let mut net_label: BTreeMap<usize, &str> = BTreeMap::new();
    for (k, y) in s.symbols.iter().enumerate() {
        let SymbolData::NetLabel { net } = &y.data else {
            continue;
        };
        if net.trim().is_empty() || is_ground_name(net) {
            continue;
        }
        let root = uf.find(pin_item[k]);
        if Some(root) == ground_root {
            sym_diag(
                &mut diags,
                Severity::Warning,
                k,
                None,
                format!("{}: net label \"{net}\" is on the ground net", y.label()),
            );
        } else if let Some(other) = net_label.get(&root) {
            if *other != net {
                sym_diag(
                    &mut diags,
                    Severity::Warning,
                    k,
                    None,
                    format!(
                        "{}: net labels \"{other}\" and \"{net}\" are on one net; it is called \
                         \"{other}\"",
                        y.label()
                    ),
                );
            }
        } else {
            net_label.insert(root, net);
        }
        let used = el_pins.contains_key(&root) || thermal_nets.contains(&root);
        if !used && Some(root) != ground_root {
            sym_diag(
                &mut diags,
                Severity::Warning,
                k,
                None,
                format!("{}: net \"{net}\" connects no part", y.label()),
            );
        }
    }

    // --- Nodes in order of first appearance over the element pins.
    let mut node_of_root: BTreeMap<usize, NodeId> = BTreeMap::new();
    let mut nodes: Vec<String> = Vec::new();
    let mut auto = 0usize;
    for (k, p) in pins.iter().enumerate() {
        if !is_el[k] {
            continue;
        }
        for j in 0..p.len() {
            let root = uf.find(pin_item[k] + j);
            if Some(root) == ground_root || node_of_root.contains_key(&root) {
                continue;
            }
            let name = match net_label.get(&root) {
                Some(n) => n.to_string(),
                None => loop {
                    auto += 1;
                    let n = format!("n{auto}");
                    if !label_names.contains(n.as_str()) {
                        break n;
                    }
                },
            };
            nodes.push(name);
            node_of_root.insert(root, NodeId(nodes.len()));
        }
    }
    let pin_node: Vec<Vec<Option<NodeId>>> = pins
        .iter()
        .enumerate()
        .map(|(k, p)| {
            (0..p.len())
                .map(|j| {
                    let root = uf.find(pin_item[k] + j);
                    if Some(root) == ground_root {
                        Some(NodeId::GROUND)
                    } else {
                        node_of_root.get(&root).copied()
                    }
                })
                .collect()
        })
        .collect();

    // --- Symbols.
    let mut names: BTreeMap<String, usize> = BTreeMap::new();
    let mut probe_names: BTreeMap<&str, usize> = BTreeMap::new();
    let mut any_element = false;
    // Per element symbol (per winding of a transformer): (a, b) if both pins have nodes and
    // differ.
    let mut edges: Vec<(usize, usize, usize)> = Vec::new();
    // Magnetic links between the windings of a transformer (node of winding 1, node of
    // winding k): an isolated winding circuit is referenced through them.
    let mut links: Vec<(usize, usize)> = Vec::new();
    // Control pins of the controlled kinds (symbol, pin, node): they carry no current, so
    // their nets need a path to ground through other parts.
    let mut controls: Vec<(usize, usize, usize)> = Vec::new();
    for (k, y) in s.symbols.iter().enumerate() {
        let label = y.label();
        match &y.data {
            SymbolData::Ground => {
                let root = uf.find(pin_item[k]);
                if !el_pins.contains_key(&root) && !thermal_nets.contains(&root) {
                    sym_diag(
                        &mut diags,
                        Severity::Warning,
                        k,
                        None,
                        format!("{label}: the ground symbol connects no part"),
                    );
                }
                continue;
            }
            SymbolData::NetLabel { .. } => continue,
            SymbolData::Probe => {
                if y.name.is_empty() {
                    sym_diag(
                        &mut diags,
                        Severity::Error,
                        k,
                        None,
                        format!("{label}: probe without a name"),
                    );
                } else if let Some(&f) = probe_names.get(y.name.as_str()) {
                    sym_diag(
                        &mut diags,
                        Severity::Error,
                        k,
                        None,
                        format!("{label}: probe name is also used by symbol {f}"),
                    );
                } else {
                    probe_names.insert(&y.name, k);
                }
                if pin_node[k][0].is_none() && !thermal_nets.contains(&uf.find(pin_item[k])) {
                    sym_diag(
                        &mut diags,
                        Severity::Warning,
                        k,
                        None,
                        format!("{label}: the probe is on no net of the circuit"),
                    );
                }
                continue;
            }
            // The rest of the thermal symbols is checked with their network.
            _ if y.kind().is_thermal() => {
                if y.name.is_empty() {
                    if !matches!(y.data, SymbolData::ThermalAmbient) {
                        sym_diag(
                            &mut diags,
                            Severity::Error,
                            k,
                            None,
                            format!("{label}: needs a name"),
                        );
                    }
                } else if let Some(&f) = names.get(&y.name) {
                    sym_diag(
                        &mut diags,
                        Severity::Error,
                        k,
                        None,
                        format!(
                            "{label}: the name is also used by {} at {}",
                            s.symbols[f].label(),
                            s.symbols[f].position
                        ),
                    );
                } else {
                    names.insert(y.name.clone(), k);
                }
                continue;
            }
            _ => {}
        }
        any_element = true;
        let firing = super::resolved_firing(s, k).and_then(|f| f.map_or(Ok(()), |f| f.validate()));
        if let Err(m) = firing {
            sym_diag(
                &mut diags,
                Severity::Error,
                k,
                None,
                format!("{label}: {m}"),
            );
            continue;
        }
        // Names: the symbol name and the generated diode and winding names, unique over the
        // schematic.
        let n_pins = pins[k].len();
        let local: Vec<NodeId> = (1..=n_pins).map(NodeId).collect();
        // The elements of this symbol alone, on local nodes p1 … pn (plus the internal nodes
        // of a single-pole amplifier); a parameter error of the model is reported below.
        let mut one = Circuit {
            nodes: (1..=n_pins).map(|j| format!("p{j}")).collect(),
            elements: Vec::new(),
        };
        let built = y.data.add_to(&mut one, &y.name, &local);
        let generated = one.elements.clone();
        // Internal nodes of an amplifier or artificial network must not be net label names.
        for internal in one.nodes.iter().skip(n_pins) {
            if label_names.contains(internal.as_str()) {
                sym_diag(
                    &mut diags,
                    Severity::Error,
                    k,
                    None,
                    format!(
                        "{label}: the net label \"{internal}\" is the name of an internal node \
                         of this part; rename the label"
                    ),
                );
            }
        }
        if let SymbolData::Transformer { windings, .. } = &y.data {
            if !(2..=4).contains(&windings.len()) {
                sym_diag(
                    &mut diags,
                    Severity::Error,
                    k,
                    None,
                    format!(
                        "{label}: a transformer symbol has 2, 3 or 4 windings, not {}",
                        windings.len()
                    ),
                );
            }
        }
        if y.name.is_empty() {
            sym_diag(
                &mut diags,
                Severity::Error,
                k,
                None,
                format!("{label}: needs a name"),
            );
        } else {
            for e in &generated {
                if let Some(&f) = names.get(&e.name) {
                    sym_diag(
                        &mut diags,
                        Severity::Error,
                        k,
                        None,
                        format!(
                            "{label}: element name \"{}\" is also used by {}",
                            e.name,
                            s.symbols[f].label()
                        ),
                    );
                } else {
                    names.insert(e.name.clone(), k);
                }
            }
            // Parameters: the core check of these elements alone.
            let checked = built
                .and_then(|()| one.validate())
                .and_then(|()| match &y.data {
                    SymbolData::CmChoke(d) => check_choke(d),
                    _ => Ok(()),
                });
            if let Err(e) = checked {
                let m = match e {
                    jouleon_core::Error::InvalidParameter(p) => p,
                    e => e.to_string(),
                };
                sym_diag(
                    &mut diags,
                    Severity::Error,
                    k,
                    None,
                    format!("{label}: {m}"),
                );
            } else if let Some(m) = (y.data.characteristic().ok().flatten())
                .and_then(|curve| y.data.nominal_differs(&curve))
            {
                sym_diag(
                    &mut diags,
                    Severity::Warning,
                    k,
                    None,
                    format!("{label}: {m}"),
                );
            }
        }
        // Parasitics: known for this kind and in range.
        for (key, value) in [
            ("esr", y.parasitics.esr),
            ("esl", y.parasitics.esl),
            ("c_par", y.parasitics.c_par),
            ("r_par", y.parasitics.r_par),
            ("c_case", y.parasitics.c_case),
            ("c_winding", y.parasitics.c_winding),
        ] {
            let Some(v) = value else { continue };
            let problem = if !super::parasitic_parameters(y.kind()).contains(&key) {
                "is not a parasitic of this part".to_string()
            } else if !(v.is_finite() && v > 0.0) {
                format!(
                    "= {v} must be finite and > 0 {}",
                    super::parasitic_parameter_unit(key)
                )
            } else {
                continue;
            };
            sym_diag(
                &mut diags,
                Severity::Error,
                k,
                None,
                format!("{label}: {key} {problem}"),
            );
        }
        // Topology, per pin pair (one pair per winding of a transformer).
        let pin_names = y.data.pin_offsets();
        let roots: Vec<usize> = (0..n_pins).map(|j| uf.find(pin_item[k] + j)).collect();
        let controlled = y.kind().is_controlled();
        // A controlled kind has one current-carrying pair (the output); its control pins are
        // checked on their own.
        let pairs: Vec<(usize, usize)> = if controlled {
            vec![(0, 1)]
        } else if matches!(y.data, SymbolData::Lisn(_)) {
            // Line 1, line 2, then the supply and the converter side against the reference.
            vec![(0, 2), (1, 3), (0, 4), (1, 4), (2, 4), (3, 4)]
        } else {
            (0..n_pins / 2).map(|w| (2 * w, 2 * w + 1)).collect()
        };

        let mut shorted = false;
        if controlled && n_pins == 4 && roots[2] == roots[3] {
            shorted = true;
            sym_diag(
                &mut diags,
                Severity::Error,
                k,
                None,
                format!(
                    "{label}: pins {} and {} are on the same net (the control voltage is \
                     always zero)",
                    pin_names[2].name, pin_names[3].name
                ),
            );
        }
        for (w, &(p, q)) in pairs.iter().enumerate() {
            // A supply line may be tied to the reference of the network, as on a test bench with a
            // grounded supply: the filter behind it still acts.
            let grounded_supply =
                matches!(y.data, SymbolData::Lisn(_)) && (p, q) != (0, 2) && p < 2 && q == 4;
            if roots[p] == roots[q] && !grounded_supply {
                shorted = true;
                sym_diag(
                    &mut diags,
                    Severity::Error,
                    k,
                    None,
                    match &y.data {
                        SymbolData::Transformer { .. } | SymbolData::CmChoke(_) => format!(
                            "{label}: pins {} and {} are on the same net (winding {} is \
                             shorted)",
                            pin_names[p].name,
                            pin_names[q].name,
                            w + 1
                        ),
                        SymbolData::Lisn(_) => format!(
                            "{label}: pins {} and {} are on the same net (the network is \
                             shorted there)",
                            pin_names[p].name, pin_names[q].name,
                        ),
                        d => format!(
                            "{label}: both pins are on the same net (the {} is shorted)",
                            kind_name(d)
                        ),
                    },
                );
            }
        }
        if shorted {
            continue;
        }
        let mut floating = false;
        // The reference of a network joins its two lines, so nothing else has to be connected to it.
        let last = n_pins - usize::from(matches!(y.data, SymbolData::Lisn(_)));
        for j in 0..last {
            if Some(roots[j]) != ground_root && el_pins.get(&roots[j]).copied() == Some(1) {
                let source = matches!(y.data, SymbolData::VoltageSource { .. });
                floating |= !source;
                sym_diag(
                    &mut diags,
                    if source {
                        Severity::Warning
                    } else {
                        Severity::Error
                    },
                    k,
                    Some(pins[k][j]),
                    format!(
                        "{label}: pin {} is not connected to any other part{}",
                        pin_names[j].name,
                        if source {
                            " (allowed for a voltage source, e.g. a switch control source)"
                        } else {
                            ""
                        }
                    ),
                );
            }
        }
        if !floating {
            for (w, &(p, q)) in pairs.iter().enumerate() {
                if let (Some(a), Some(b)) = (pin_node[k][p], pin_node[k][q]) {
                    edges.push((k, a.0, b.0));
                    if w > 0
                        && matches!(
                            y.data,
                            SymbolData::Transformer { .. } | SymbolData::CmChoke(_)
                        )
                    {
                        if let Some(a1) = pin_node[k][0] {
                            links.push((a1.0, a.0));
                        }
                    }
                }
            }
            if controlled {
                for (j, n) in pin_node[k].iter().enumerate().skip(2) {
                    if let Some(n) = n {
                        controls.push((k, j, n.0));
                    }
                }
            }
        }
    }

    // --- Ground, loops of voltage sources, parts without a path to ground.
    if any_element && ground_root.is_none() {
        diags.push(Diagnostic {
            severity: Severity::Error,
            symbol: None,
            wire: None,
            at: None,
            message: "the schematic has no ground symbol (or net label \"0\" / \"gnd\")".into(),
        });
    }
    let mut vloop = UnionFind::new(nodes.len() + 1);
    let mut first_source: BTreeMap<usize, usize> = BTreeMap::new();
    for &(k, a, b) in &edges {
        // Voltage sources, VCVS and amplifier outputs fix the voltage of their branch.
        if !matches!(
            s.symbols[k].data,
            SymbolData::VoltageSource { .. } | SymbolData::Vcvs { .. } | SymbolData::OpAmp { .. }
        ) {
            continue;
        }
        let (ra, rb) = (vloop.find(a), vloop.find(b));
        if ra == rb {
            let other = first_source
                .get(&ra)
                .map(|&f| s.symbols[f].label())
                .unwrap_or_default();
            sym_diag(
                &mut diags,
                Severity::Error,
                k,
                None,
                format!(
                    "{}: closes a loop of voltage sources (with {other}): parallel or \
                     shorted sources",
                    s.symbols[k].label()
                ),
            );
        } else {
            vloop.union(a, b);
            let r = vloop.find(a);
            first_source.entry(r).or_insert(k);
        }
    }
    if ground_root.is_some() {
        let mut conn = UnionFind::new(nodes.len() + 1);
        for &(_, a, b) in &edges {
            conn.union(a, b);
        }
        for &(a, b) in &links {
            conn.union(a, b);
        }
        let mut reported = BTreeSet::new();
        for &(k, a, _) in &edges {
            let r = conn.find(a);
            if r != conn.find(0) && reported.insert(r) {
                sym_diag(
                    &mut diags,
                    Severity::Error,
                    k,
                    None,
                    format!(
                        "{}: this part of the circuit has no path to ground",
                        s.symbols[k].label()
                    ),
                );
            }
        }
        for &(k, j, n) in &controls {
            let r = conn.find(n);
            if r != conn.find(0) && reported.insert(r) {
                let y = &s.symbols[k];
                sym_diag(
                    &mut diags,
                    Severity::Error,
                    k,
                    Some(pins[k][j]),
                    format!(
                        "{}: the net at pin {} has no path to ground (the control pins carry \
                         no current)",
                        y.label(),
                        y.data.pin_offsets()[j].name
                    ),
                );
            }
        }
    }
    let root: Vec<Vec<usize>> = pins
        .iter()
        .enumerate()
        .map(|(k, p)| (0..p.len()).map(|j| uf.find(pin_item[k] + j)).collect())
        .collect();
    let (network, problems) = thermal::extract(
        s,
        &thermal::Nets {
            root: &root,
            electrical: el_pins.keys().copied().collect(),
            ground: ground_root,
            labels: &net_label,
        },
    );
    for (severity, k, pin, m) in problems {
        sym_diag(&mut diags, severity, k, pin.map(|j| pins[k][j]), m);
    }
    // Stable order: wire diagnostics (no symbol) first, then by symbol index.
    diags.sort_by_key(|d| (d.symbol.is_some(), d.symbol.unwrap_or(0)));
    Analysis {
        diags,
        pin_node,
        nodes,
        nets,
        thermal: network,
    }
}
