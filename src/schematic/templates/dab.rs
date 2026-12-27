//! Hand-placed schematic of the dual active bridge template study.
//!
//! The element values come from the core's mode-3 template
//! (`jouleon_core::circuit::templates::DabTemplate::from_operating_point` of the study's
//! operating point), so the schematic is the template circuit: same elements in the same
//! order, same node order and names (net labels). Each MOSFET symbol names its study
//! placement in [`crate::schematic::Symbol::part`] (positions as in [`Study::Dab`]); its own
//! on-state values are ideal (R_on = 0 Ω, no body diode), the project run takes the
//! datasheet model of the part.
//!
//! Layout (grid units, x right, y down): V_1 at x = 0, the primary legs a (x = 6) and
//! b (x = 10) between the rails y = 0 and y = 14, the transformer at (16, 7) with the dotted
//! pins on top, the secondary legs c (x = 22) and d (x = 26), V_2 at x = 30. The leg
//! midpoints a and c connect at y = 5 to the dotted winding ends, b and d at y = 9; the wire
//! from a crosses leg b and the wire from d crosses leg c without a connection (no vertex at
//! the crossing).

use jouleon_core::circuit::templates::{
    DabTemplate, PeriodicTemplate, TemplateDevice, DAB_SWITCH_NAMES,
};
use jouleon_core::circuit::{Circuit, ElementKind};
use jouleon_core::topology::DAB_SWITCHES;

use super::Schematic;
use crate::schematic::{GridPoint, Rotation, Symbol, SymbolData, SymbolWinding, Wire};
use crate::{IoError, Study};

fn p(x: i32, y: i32) -> GridPoint {
    GridPoint::new(x, y)
}

fn wire(points: &[(i32, i32)]) -> Wire {
    Wire {
        points: points.iter().map(|&(x, y)| p(x, y)).collect(),
    }
}

fn symbol(name: &str, data: SymbolData, at: (i32, i32), part: Option<&String>) -> Symbol {
    Symbol {
        name: name.into(),
        data,
        position: p(at.0, at.1),
        rotation: Rotation::R0,
        mirror: false,
        part: part.cloned(),
        parasitics: Default::default(),
    }
}

fn missing(name: &str) -> IoError {
    IoError::Invalid(format!(
        "the DAB template circuit has no element \"{name}\" of the expected kind"
    ))
}

/// The kind of the element `name` of `c`.
fn kind<'a>(c: &'a Circuit, name: &str) -> Result<&'a ElementKind, IoError> {
    c.elements
        .iter()
        .find(|e| e.name == name)
        .map(|e| &e.kind)
        .ok_or_else(|| missing(name))
}

/// The schematic of the dual active bridge `study` (a [`Study::Dab`]).
///
/// # Errors
///
/// [`IoError::Invalid`] for another study, [`IoError::Calculation`] for an operating point
/// the core rejects.
pub(super) fn schematic(study: &Study) -> Result<Schematic, IoError> {
    let Study::Dab {
        operating_point,
        primary,
        secondary,
        ..
    } = study
    else {
        return Err(IoError::Invalid("not a DAB study".into()));
    };
    let ideal = vec![TemplateDevice::Resistive { r_on: 0.0 }; DAB_SWITCHES];
    let t =
        DabTemplate::from_operating_point(operating_point, ideal).map_err(IoError::Calculation)?;
    let c = PeriodicTemplate::Dab(t)
        .build(&[25.0; DAB_SWITCHES])
        .map_err(IoError::Calculation)?
        .circuit;

    let source = |name: &str| match kind(&c, name)? {
        ElementKind::VoltageSource(w) => Ok(SymbolData::VoltageSource {
            waveform: w.clone(),
        }),
        _ => Err(missing(name)),
    };
    let fet = |k: usize| match kind(&c, DAB_SWITCH_NAMES[k])? {
        ElementKind::Switch { r_on, r_off, gate } => Ok(SymbolData::Mosfet {
            r_on: *r_on,
            r_off: *r_off,
            gate: gate.clone(),
            body_diode: None,
            synchronous_rectifier: false,
        }),
        _ => Err(missing(DAB_SWITCH_NAMES[k])),
    };
    let transformer = match (kind(&c, "T")?, kind(&c, "T.2")?) {
        (
            ElementKind::Transformer {
                turns,
                l_m,
                r,
                l_leak,
                i0,
                core,
            },
            ElementKind::Winding {
                turns: turns_2,
                r: r_2,
                l_leak: l_leak_2,
                i0: i0_2,
                ..
            },
        ) => SymbolData::Transformer {
            l_m: *l_m,
            windings: vec![
                SymbolWinding {
                    turns: *turns,
                    r: *r,
                    l_leak: *l_leak,
                    i0: *i0,
                },
                SymbolWinding {
                    turns: *turns_2,
                    r: *r_2,
                    l_leak: *l_leak_2,
                    i0: *i0_2,
                },
            ],
            core: core.clone(),
        },
        _ => return Err(missing("T")),
    };

    let parts: Vec<&String> = primary.iter().chain(secondary).collect();
    // Switch positions: (x of the leg, upper?) per core position.
    let place = [
        (6, 2),
        (6, 12),
        (10, 2),
        (10, 12),
        (22, 2),
        (22, 12),
        (26, 2),
        (26, 12),
    ];
    let mut symbols = vec![symbol("V_1", source("V_1")?, (0, 7), None)];
    for k in 0..4 {
        symbols.push(symbol(
            DAB_SWITCH_NAMES[k],
            fet(k)?,
            place[k],
            Some(parts[k]),
        ));
    }
    symbols.push(symbol("T", transformer, (16, 7), None));
    for k in 4..DAB_SWITCHES {
        symbols.push(symbol(
            DAB_SWITCH_NAMES[k],
            fet(k)?,
            place[k],
            Some(parts[k]),
        ));
    }
    symbols.push(symbol("V_2", source("V_2")?, (30, 7), None));
    symbols.push(symbol("", SymbolData::Ground, (2, 14), None));
    for (net, at) in [
        ("in", (3, 0)),
        ("a", (12, 5)),
        ("b", (12, 9)),
        ("c", (20, 5)),
        ("d", (20, 9)),
        ("out", (28, 0)),
        ("out_n", (28, 14)),
    ] {
        let data = SymbolData::NetLabel { net: net.into() };
        symbols.push(symbol("", data, at, None));
    }
    let wires = vec![
        // Primary rails and V_1.
        wire(&[(0, 5), (0, 0), (10, 0)]),
        wire(&[(0, 9), (0, 14), (10, 14)]),
        // Primary leg midpoints and their connections to winding 1.
        wire(&[(6, 4), (6, 10)]),
        wire(&[(10, 4), (10, 10)]),
        wire(&[(6, 5), (14, 5)]),
        wire(&[(10, 9), (14, 9)]),
        // Winding 2 to the secondary leg midpoints.
        wire(&[(18, 5), (22, 5)]),
        wire(&[(18, 9), (26, 9)]),
        wire(&[(22, 4), (22, 10)]),
        wire(&[(26, 4), (26, 10)]),
        // Secondary rails and V_2.
        wire(&[(22, 0), (30, 0), (30, 5)]),
        wire(&[(22, 14), (30, 14), (30, 9)]),
    ];
    let junctions = [
        (6, 0),
        (6, 14),
        (6, 5),
        (10, 9),
        (22, 5),
        (26, 9),
        (26, 0),
        (26, 14),
    ]
    .iter()
    .map(|&(x, y)| p(x, y))
    .collect();
    Ok(Schematic {
        title: "Dual active bridge (single phase shift)".into(),
        symbols,
        wires,
        junctions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::Severity;
    use crate::{template_default_study, TemplateTopology};

    #[test]
    fn default_layout_is_the_template_circuit() {
        let study = template_default_study(TemplateTopology::Dab);
        let s = schematic(&study).unwrap();
        let diags = s.validate();
        assert!(
            diags.iter().all(|d| d.severity != Severity::Error),
            "{diags:?}"
        );
        let Study::Dab {
            operating_point, ..
        } = &study
        else {
            unreachable!()
        };
        let ideal = vec![TemplateDevice::Resistive { r_on: 0.0 }; DAB_SWITCHES];
        let t = DabTemplate::from_operating_point(operating_point, ideal).unwrap();
        let want = PeriodicTemplate::Dab(t).build(&[25.0; 8]).unwrap().circuit;
        assert_eq!(s.to_circuit().unwrap().circuit, want);
    }
}
