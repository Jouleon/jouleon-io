//! The thermal network of an own circuit: the thermal setup of the project together with the network
//! drawn in the schematic (jouleon/jouleon#421, #422).
//!
//! A semiconductor with a [`crate::schematic::SymbolData::DeviceHeat`] symbol sits on the drawn network,
//! every other one on the thermal setup of the project. Between junction and case lies Z_th,jc: the
//! `junction_case` of the thermal entry, else that of the library part. For the steady state only its
//! resistance counts; for temperatures over time it becomes a Cauer ladder with heat capacities
//! ([`jouleon_core::thermal::Foster::to_cauer`]).
//!
//! A network without semiconductor needs no losses: [`heating_trace`] gives its temperatures over the times
//! of a run.
//!
//! This module only maps data; the network is solved in `jouleon-core`.

use jouleon_core::circuit::electro_thermal::CircuitThermal;
use jouleon_core::circuit::thermal_run::{heating_curve, ThermalStart, ThermalTrace};
use jouleon_core::coupling::FixedPointOptions;
use jouleon_core::thermal::ThermalNetwork;

use crate::circuit::{CircuitAnalysis, CircuitAnalysisMode, CircuitRunError, JunctionStart};
use crate::circuit_project::Device;
use crate::evaluate::junction_case;
use crate::schematic::{HeatEntry, Schematic, ThermalNetlist, ThermalPlace};
use crate::{JunctionCase, ThermalSetup};

fn setup(m: String) -> CircuitRunError {
    CircuitRunError::Setup(m)
}

/// Name of the shared heat sink of the thermal setup in the signals of a run (`T(sink)`).
pub(crate) const SINK_NAME: &str = "sink";

/// The network of a run.
pub(crate) struct DeviceNetwork {
    pub thermal: CircuitThermal,
    /// Node of the shared heat sink of the thermal setup.
    pub sink: Option<usize>,
    /// Named nodes: those of the drawn network and its probes.
    pub named: Vec<(String, usize)>,
}

impl DeviceNetwork {
    /// The nodes whose temperatures belong to the result: the sink, then the named nodes.
    pub fn recorded(&self) -> Vec<usize> {
        let named = self.named.iter().map(|n| n.1);
        self.sink.into_iter().chain(named).collect()
    }

    /// Steady-state temperatures in °C of all nodes of a network without semiconductor. Error for a
    /// temperature below absolute zero: the heat sources take out more heat than can flow in.
    pub fn idle(&self) -> Result<Vec<f64>, CircuitRunError> {
        let t = (self.thermal.network)
            .idle_temperatures(self.thermal.t_ambient)
            .map_err(CircuitRunError::Solver)?;
        match t.iter().find(|t| **t < -273.15) {
            Some(t) => Err(CircuitRunError::Setup(format!(
                "the heat sources would cool the thermal network to {t:.0} °C in the steady state, below \
                 absolute zero"
            ))),
            None => Ok(t),
        }
    }
}

/// What a branch ends at.
#[derive(Clone, Copy)]
enum End {
    /// Node of the thermal setup.
    Node(usize),
    /// Node of the drawn network.
    Drawn(usize),
    Sink,
    Ambient,
    Fixed(f64),
}

/// Network of the devices `devs` with their junction nodes. With `c_sink`, the heat capacity of the
/// shared heat sink in J/K (0: none), the network has its heat capacities.
pub(crate) fn device_network(
    thermal: &ThermalSetup,
    schematic: &Schematic,
    drawn: &ThermalNetlist,
    devs: &[Device],
    c_sink: Option<f64>,
) -> Result<DeviceNetwork, CircuitRunError> {
    let calc = |e: jouleon_core::Error| setup(format!("thermal setup: {e}"));
    let (t_ambient, sink) = match thermal {
        ThermalSetup::PerDevice { t_ambient, .. } => (*t_ambient, None),
        ThermalSetup::SharedHeatsink {
            t_ambient,
            r_sink_ambient,
            ..
        } => (*t_ambient, Some(*r_sink_ambient)),
    };
    // Resistance to the surroundings and junction-to-case model of a part in the thermal setup.
    let entry = |part: &str| -> Option<(f64, &Option<JunctionCase>)> {
        match thermal {
            ThermalSetup::PerDevice { devices, .. } => {
                let d = devices.iter().find(|d| d.part == part)?;
                Some((d.r_case_ambient, &d.junction_case))
            }
            ThermalSetup::SharedHeatsink { devices, .. } => {
                let d = devices.iter().find(|d| d.part == part)?;
                Some((d.r_case_sink, &d.junction_case))
            }
        }
    };
    // Nodes: per symbol on the thermal setup its case, per device its junction (and the inner nodes of
    // its ladder), then the sink, then the drawn nodes. The branches are collected first, because the number
    // of nodes is needed at the start.
    let end_of = |p: ThermalPlace| match p {
        ThermalPlace::Node(n) => End::Drawn(n),
        ThermalPlace::Ambient => End::Ambient,
        ThermalPlace::Fixed(t) => End::Fixed(t),
    };
    let mut branches: Vec<(usize, End, f64)> = Vec::new();
    let mut capacities: Vec<(usize, f64)> = Vec::new();
    let mut nodes = Vec::with_capacity(devs.len());
    let mut count = 0usize;
    // Symbol whose case node exists, and that node.
    let mut case: Option<(usize, usize)> = None;
    let mut on_setup = false;
    for d in devs {
        let label = schematic.symbols[d.symbol].label();
        let given = entry(&d.part);
        let mount = drawn.mount(&d.spec.name, &schematic.symbols[d.symbol].name);
        if let Some(m) = mount.filter(|m| m.at == HeatEntry::Junction) {
            // The schematic check allows only a node here.
            let ThermalPlace::Node(n) = m.place else {
                return Err(setup(format!(
                    "{label}: its junction has a given temperature"
                )));
            };
            nodes.push(End::Drawn(n));
            continue;
        }
        let over = given.map_or(&None, |(_, jc)| jc);
        let z = if d.use_override {
            junction_case(over, &d.z_th_jc).map_err(|e| setup(format!("{label}: {e}")))?
        } else {
            d.z_th_jc.clone()
        };
        let to = match (mount, case) {
            (Some(m), _) => end_of(m.place),
            (None, Some((symbol, node))) if symbol == d.symbol => End::Node(node),
            (None, _) => {
                let (r_case, _) = given.ok_or_else(|| {
                    setup(format!("{label}: part \"{}\" has no thermal entry", d.part))
                })?;
                on_setup = true;
                let end = sink.map_or(End::Ambient, |_| End::Sink);
                branches.push((count, end, r_case));
                case = Some((d.symbol, count));
                count += 1;
                End::Node(count - 1)
            }
        };
        nodes.push(End::Node(count));
        if c_sink.is_none() {
            branches.push((count, to, z.r_th()));
            count += 1;
            continue;
        }
        let ladder = z.to_cauer().map_err(|e| setup(format!("{label}: {e}")))?;
        let stages = ladder.elements.len();
        if stages == 0 {
            return Err(setup(format!(
                "{label}: the junction-to-case model has no thermal resistance"
            )));
        }
        for (s, e) in ladder.elements.iter().enumerate() {
            capacities.push((count, e.c));
            let next = if s + 1 < stages {
                End::Node(count + 1)
            } else {
                to
            };
            branches.push((count, next, e.r));
            count += 1;
        }
    }
    let sink = sink.filter(|_| on_setup).map(|r| {
        count += 1;
        (count - 1, r)
    });
    // Node of the network, `None` for a given temperature.
    let index = |e: End| match e {
        End::Node(n) => Some(n),
        End::Drawn(n) => Some(count + n),
        End::Sink => sink.map(|s| s.0),
        End::Ambient | End::Fixed(_) => None,
    };
    let mut net = ThermalNetwork::new(count + drawn.nodes.len());
    let connect = |net: &mut ThermalNetwork, a: End, b: End, r: f64| {
        match (index(a), index(b), a, b) {
            (Some(n), _, _, End::Fixed(t)) | (_, Some(n), End::Fixed(t), _) => {
                net.add_resistance_to_temperature(n, r, t)
            }
            // Between two given temperatures: no influence on any node.
            (None, None, ..) => return Ok(()),
            (a, b, ..) => net.add_resistance(a, b, r),
        }
        .map(|_| ())
        .map_err(calc)
    };
    for (a, b, r) in branches {
        connect(&mut net, End::Node(a), b, r)?;
    }
    if let Some((n, r)) = sink {
        connect(&mut net, End::Node(n), End::Ambient, r)?;
    }
    for l in &drawn.links {
        connect(&mut net, end_of(l.a), end_of(l.b), l.r_th)?;
    }
    for &(n, p) in &drawn.sources {
        net.add_heat_source(count + n, p).map_err(calc)?;
    }
    if let Some(c_sink) = c_sink {
        for (n, c) in capacities {
            net.add_capacitance(n, c).map_err(calc)?;
        }
        for &(n, c) in &drawn.capacities {
            net.add_capacitance(count + n, c).map_err(calc)?;
        }
        if let Some((n, _)) = sink.filter(|_| c_sink != 0.0) {
            net.add_capacitance(n, c_sink).map_err(calc)?;
        }
    }
    let taken = |n: &String| n == SINK_NAME;
    if sink.is_some() && (drawn.nodes.iter().chain(drawn.probes.iter().map(|p| &p.0))).any(taken) {
        return Err(setup(format!(
            "the name \"{SINK_NAME}\" belongs to the shared heat sink of the thermal setup: give the \
             net or probe in the thermal network another name"
        )));
    }
    let names = drawn.nodes.iter().cloned().zip(0..);
    let named = names.chain(drawn.probes.iter().cloned());
    Ok(DeviceNetwork {
        thermal: CircuitThermal {
            network: net,
            device_nodes: nodes.into_iter().filter_map(index).collect(),
            t_ambient,
            options: FixedPointOptions {
                // Every iterate re-simulates the circuit: stop at 1 mK.
                tol: 1e-3,
                max_iter: 200,
                ..FixedPointOptions::default()
            },
        },
        sink: sink.map(|s| s.0),
        named: named.map(|(name, n)| (name, count + n)).collect(),
    })
}

/// Temperatures of the recorded nodes of `net`, a network with heat capacities and without semiconductor,
/// at the `times` (s) of a run with the settings `analysis`. A transient starts from
/// [`crate::JunctionOverTime::start`], without that at the ambient temperature; in a periodic steady state
/// the temperatures are constant.
pub(crate) fn heating_trace(
    net: &DeviceNetwork,
    analysis: &CircuitAnalysis,
    times: &[f64],
) -> Result<ThermalTrace, CircuitRunError> {
    let start = match analysis.mode {
        CircuitAnalysisMode::Transient => analysis.junction_over_time.unwrap_or_default().start,
        _ => JunctionStart::SteadyState,
    };
    let start = match start {
        JunctionStart::Ambient => ThermalStart::Ambient,
        JunctionStart::Temperature { t } => ThermalStart::Uniform(t),
        JunctionStart::SteadyState => ThermalStart::Nodes(net.idle()?),
    };
    let t = &net.thermal;
    heating_curve(&t.network, t.t_ambient, &start, times, &net.recorded())
        .map_err(CircuitRunError::Solver)
}
