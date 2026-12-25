//! Hand-written v3 projects with the inputs of the verified reference cases in
//! `tests/reference/topology/**` (stored as `tests/data/v3_*.jouleon`).

#![allow(dead_code)]

use jouleon_core::thermal::{Foster, FosterElement};
use jouleon_core::topology::{B6OperatingPoint, BuckOperatingPoint, HalfBridgeOperatingPoint};
use jouleon_io::{
    DeviceToAmbient, HeatsinkMount, JunctionCase, PartKind, PartRef, Project, Study, ThermalSetup,
    UnitSystem,
};

pub const V3_BUCK: &str = include_str!("../data/v3_buck.jouleon");
pub const V3_HALF_BRIDGE: &str = include_str!("../data/v3_half_bridge.jouleon");
pub const V3_B6: &str = include_str!("../data/v3_b6_shared_heatsink.jouleon");

fn part(id: &str, library_id: &str, kind: PartKind) -> PartRef {
    PartRef {
        id: id.into(),
        library_id: library_id.into(),
        kind,
    }
}

fn per_device(t_ambient: f64, r_case_ambient: f64) -> ThermalSetup {
    let d = |p: &str| DeviceToAmbient {
        part: p.into(),
        r_case_ambient,
        junction_case: None,
    };
    ThermalSetup::PerDevice {
        t_ambient,
        devices: vec![d("high_side"), d("low_side")],
    }
}

/// `topology/buck-48v-12v-20a-si`.
pub fn buck() -> Project {
    Project {
        name: "Buck 48→12 V, 20 A (reference case buck-48v-12v-20a-si)".into(),
        units: UnitSystem::Si,
        parts: vec![
            part("high_side", "example-si-100v", PartKind::Mosfet),
            part("low_side", "example-si-100v", PartKind::Mosfet),
        ],
        thermal: per_device(40.0, 2.0),
        study: Study::Buck {
            operating_point: BuckOperatingPoint {
                v_in: 48.0,
                v_out: 12.0,
                i_out: 20.0,
                i_ripple: 4.0,
                f_sw: 200e3,
            }
            .into(),
            high_side: "high_side".into(),
            low_side: "low_side".into(),
            inductor: None,
            schematic: None,
        },
        simulation: jouleon_io::Simulation::default(),
        load_profile: None,
        optimizer: None,
        transformer: None,
        sweep: None,
    }
}

/// `topology/half-bridge-dcdc-d05`.
pub fn half_bridge() -> Project {
    Project {
        name: "Half bridge 800 V, D = 0.5 (reference case half-bridge-dcdc-d05)".into(),
        units: UnitSystem::Si,
        parts: vec![
            part("high_side", "example-sic-1200v", PartKind::Mosfet),
            part("low_side", "example-sic-1200v", PartKind::Mosfet),
        ],
        thermal: per_device(40.0, 1.0),
        study: Study::HalfBridge {
            operating_point: HalfBridgeOperatingPoint {
                v_dc: 800.0,
                v_out: 400.0,
                i_l_avg: 20.0,
                i_ripple: 8.0,
                f_sw: 50e3,
            },
            high_side: "high_side".into(),
            low_side: "low_side".into(),
            inductor: None,
            schematic: None,
        },
        simulation: jouleon_io::Simulation::default(),
        load_profile: None,
        optimizer: None,
        transformer: None,
        sweep: None,
    }
}

pub const B6_POSITIONS: [&str; 6] = [
    "a_upper", "a_lower", "b_upper", "b_lower", "c_upper", "c_lower",
];

/// `topology/b6-shared-heatsink`: the case's thermal values as single-element Foster
/// overrides (only R_th,jc matters in steady state; tau = 1 s as in the `b6_thermal` tool).
pub fn b6() -> Project {
    let ids = |pre: &str| B6_POSITIONS.map(|p| format!("{pre}_{p}"));
    let (igbts, diodes) = (ids("igbt"), ids("diode"));
    let mut parts: Vec<PartRef> = igbts
        .iter()
        .map(|id| part(id, "example-igbt-1200v", PartKind::Igbt))
        .collect();
    parts.extend(
        diodes
            .iter()
            .map(|id| part(id, "example-igbt-1200v", PartKind::Diode)),
    );
    let mount = |id: &String, r_jc: f64| HeatsinkMount {
        part: id.clone(),
        r_case_sink: 0.05,
        junction_case: Some(JunctionCase::Foster(Foster {
            elements: vec![FosterElement { r: r_jc, tau: 1.0 }],
        })),
    };
    let mut devices: Vec<HeatsinkMount> = igbts.iter().map(|id| mount(id, 0.2)).collect();
    devices.extend(diodes.iter().map(|id| mount(id, 0.35)));
    Project {
        name: "B6 600 V, 100 A peak, shared heat sink (reference case b6-shared-heatsink)".into(),
        units: UnitSystem::Si,
        parts,
        thermal: ThermalSetup::SharedHeatsink {
            t_ambient: 40.0,
            r_sink_ambient: 0.05,
            devices,
        },
        study: Study::B6 {
            operating_point: B6OperatingPoint {
                v_dc: 600.0,
                i_peak: 100.0,
                m: 0.9,
                cos_phi: 0.85,
                f_sw: 10e3,
            },
            igbts,
            diodes,
            schematic: None,
        },
        simulation: jouleon_io::Simulation::default(),
        load_profile: None,
        optimizer: None,
        transformer: None,
        sweep: None,
    }
}

/// The text the current writer produces for a stored file of `version` 2 or 3 with the default
/// simulation section: the version number replaced by [`jouleon_io::FORMAT_VERSION`] and
/// `"simulation": {"mode": "analytic"}` appended as the last key (SCHEMA.md, migrations
/// v3 → v4 → v5).
pub fn as_current_text(text: &str, version: u32) -> String {
    // Checkouts with core.autocrlf (Windows CI) give CRLF line ends; serde_json writes LF.
    let body = text
        .replace("\r\n", "\n")
        .replacen(
            &format!("\"format_version\": {version},"),
            &format!("\"format_version\": {},", jouleon_io::FORMAT_VERSION),
            1,
        )
        .trim_end()
        .strip_suffix("\n}")
        .unwrap()
        .to_string();
    body + ",\n  \"simulation\": {\n    \"mode\": \"analytic\"\n  }\n}"
}
