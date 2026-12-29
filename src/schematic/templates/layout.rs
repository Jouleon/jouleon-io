//! Shared helpers of the hand-placed template layouts: the values of a schematic symbol come
//! from the circuit that `jouleon-core` builds for the template (so a stored schematic and the
//! mode-3 template are the same circuit by construction), and the helpers only place the
//! symbols and route the wires. No physics here.

use jouleon_core::circuit::{Circuit, Element, ElementKind};
use jouleon_core::losses::{DiodeParams, EnergyScaling, IgbtParams, MosfetParams};
use jouleon_library::datasheet::LibraryRecord;
use jouleon_library::Library;

use crate::document::resolve_component;
use crate::schematic::{
    AntiparallelDiode, GridPoint, Rotation, Schematic, Symbol, SymbolData, Wire,
};
use crate::{IoError, Project, Simulation};

/// Junction temperature in °C at which the symbol values of a stored template schematic are
/// taken from the library parts (the datasheet reference temperature of the example parts).
pub const SCHEMATIC_T_J: f64 = 25.0;

/// Output capacitance in F of a buck or half-bridge schematic when the project's
/// `simulation.c_out` is not set. The analytic operating point does not define it (it is a
/// simulation input of modes 2 and 3), so the stored schematic shows this value.
pub const DEFAULT_C_OUT: f64 = 100e-6;

/// Output (fundamental) frequency in Hz of a B6 schematic when the project's
/// `simulation.f_out` is not set (the analytic operating point does not define it).
pub const DEFAULT_F_OUT: f64 = 50.0;

/// What a layout needs besides the study: the simulation inputs that the operating point does
/// not define, and (for a project) the library parts whose on-state values at
/// [`SCHEMATIC_T_J`] the symbols carry.
pub(super) struct Context<'a> {
    /// Output capacitance in F (buck, half bridge): `simulation.c_out`, else [`DEFAULT_C_OUT`].
    pub c_out: f64,
    /// `simulation.c_out` in F as set in the project, `None`: the template's own drawing value
    /// (boost, full bridge, flyback, push-pull).
    pub c_out_set: Option<f64>,
    /// Output frequency in Hz (B6).
    pub f_out: f64,
    /// Largest integration step in s of the circuit project made from the schematic
    /// (`simulation.h_max`), `None`: one hundredth of the switching period.
    pub h_max: Option<f64>,
    parts: Option<(&'a Project, &'a Library)>,
}

impl<'a> Context<'a> {
    /// No project: default simulation inputs, ideal placeholder devices (on-state values 0).
    pub(super) fn bare() -> Self {
        Self::with(&Simulation::default(), None)
    }

    /// The simulation inputs of `sim` and, with `parts`, the project's library parts.
    pub(super) fn with(sim: &Simulation, parts: Option<(&'a Project, &'a Library)>) -> Self {
        Self {
            c_out: sim.c_out.unwrap_or(DEFAULT_C_OUT),
            c_out_set: sim.c_out,
            f_out: sim.f_out.unwrap_or(DEFAULT_F_OUT),
            h_max: sim.h_max,
            parts,
        }
    }

    /// The project of the layout, `None` for [`Self::bare`].
    pub(super) fn project(&self) -> Option<&'a Project> {
        self.parts.map(|(p, _)| p)
    }

    fn record(&self, id: &str) -> Option<LibraryRecord> {
        let (project, components) = self.parts?;
        let part = project.part(id)?;
        resolve_component(components, &part.library_id).map(|c| c.record)
    }

    /// Loss model of the MOSFET placement `id`; an ideal placeholder (R_DS(on) = 0) for an
    /// unresolved or wrong-kind part.
    pub(super) fn mosfet(&self, id: &str) -> MosfetParams {
        match self.record(id) {
            Some(LibraryRecord::Mosfet(s)) => s.electrical,
            _ => MosfetParams {
                r_ds_on_25: 0.0,
                r_ds_on_tc: 0.0,
                e_on_ref: 0.0,
                e_off_ref: 0.0,
                i_ref: 1.0,
                v_ref: 1.0,
                e_on_tc: 0.0,
                e_off_tc: 0.0,
                freewheel: Default::default(),
            },
        }
    }

    /// Loss model of the IGBT placement `id`; an ideal placeholder (V_CE0 = r_CE = 0) for an
    /// unresolved part or a record without switching data.
    pub(super) fn igbt(&self, id: &str) -> IgbtParams {
        match self.record(id) {
            Some(LibraryRecord::Igbt(r)) => r.igbt_params().ok(),
            _ => None,
        }
        .unwrap_or_else(|| IgbtParams {
            t_j_ref: SCHEMATIC_T_J,
            v_ce0_ref: 0.0,
            v_ce0_tc: 0.0,
            r_ce_ref: 0.0,
            r_ce_tc: 0.0,
            e_on_ref: 0.0,
            e_off_ref: 0.0,
            e_scaling: EnergyScaling::linear(1.0, 1.0, SCHEMATIC_T_J),
        })
    }

    /// Loss model of the diode placement `id` (the freewheeling diode of a library IGBT
    /// record); an ideal placeholder (V_F0 = r_F = 0) for an unresolved part.
    pub(super) fn diode(&self, id: &str) -> DiodeParams {
        match self.record(id) {
            Some(LibraryRecord::Igbt(r)) => r.diode_params().ok(),
            _ => None,
        }
        .unwrap_or_else(|| DiodeParams {
            t_j_ref: SCHEMATIC_T_J,
            v_f0_ref: 0.0,
            v_f0_tc: 0.0,
            r_f_ref: 0.0,
            r_f_tc: 0.0,
            e_rec_ref: 0.0,
            recovery: None,
            e_scaling: EnergyScaling::linear(1.0, 1.0, SCHEMATIC_T_J),
        })
    }
}

/// A laid-out template schematic with the timing of the circuit it describes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Laid {
    /// The schematic.
    pub schematic: Schematic,
    /// Steady-state period T in s of the template circuit (1/f_sw, B6: 1/f_out).
    pub period: f64,
    /// Largest integration step in s for the periodic analysis (`simulation.h_max`, else
    /// 1/(100·f_sw), the default of the mode-2/3 runs).
    pub h_max: f64,
}

/// Builder of one schematic: places the symbols of the template's circuit elements by name.
pub(super) struct Layout<'c> {
    circuit: &'c Circuit,
    schematic: Schematic,
}

impl<'c> Layout<'c> {
    /// An empty schematic titled `title` for the elements of `circuit` (the template's
    /// circuit at [`SCHEMATIC_T_J`]).
    pub(super) fn new(title: &str, circuit: &'c Circuit) -> Self {
        Self {
            circuit,
            schematic: Schematic {
                title: title.into(),
                ..Schematic::default()
            },
        }
    }

    fn find(&self, name: &str) -> Result<&'c Element, IoError> {
        self.circuit
            .elements
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| {
                IoError::Invalid(format!("the template circuit has no element \"{name}\""))
            })
    }

    /// Places the symbol of the template element `name` (values from the core circuit) with
    /// its centre at `at`, optionally referencing the library part `part`.
    pub(super) fn element(
        &mut self,
        name: &str,
        at: (i32, i32),
        rotation: Rotation,
        part: Option<&str>,
    ) -> Result<(), IoError> {
        let e = self.find(name)?;
        let data = match &e.kind {
            ElementKind::Resistor { r } => SymbolData::Resistor { r: *r },
            ElementKind::Capacitor { c, v0 } => SymbolData::capacitor(*c, *v0),
            ElementKind::Inductor { l, i0 } => SymbolData::inductor(*l, *i0),
            ElementKind::VoltageSource(w) => SymbolData::VoltageSource {
                waveform: w.clone(),
            },
            ElementKind::CurrentSource(w) => SymbolData::CurrentSource {
                waveform: w.clone(),
            },
            ElementKind::Switch { r_on, r_off, gate } => SymbolData::Mosfet {
                r_on: *r_on,
                r_off: *r_off,
                gate: gate.clone(),
                body_diode: None,
                synchronous_rectifier: false,
            },
            ElementKind::Igbt {
                r_on,
                r_off,
                v_ce0,
                gate,
            } => SymbolData::Igbt {
                r_on: *r_on,
                r_off: *r_off,
                v_ce0: *v_ce0,
                gate: gate.clone(),
                diode: self.antiparallel(name)?,
            },
            other => {
                return Err(IoError::Unsupported(format!(
                    "template element \"{name}\" of kind {other:?} has no schematic symbol here"
                )))
            }
        };
        self.schematic.symbols.push(Symbol {
            name: name.into(),
            data,
            position: GridPoint::new(at.0, at.1),
            rotation,
            mirror: false,
            part: part.map(str::to_string),
            parasitics: Default::default(),
        });
        Ok(())
    }

    /// The antiparallel diode `"{name}.diode"` of an IGBT of the template circuit.
    fn antiparallel(&self, name: &str) -> Result<Option<AntiparallelDiode>, IoError> {
        let d = self.find(&format!("{name}.diode"))?;
        match d.kind {
            ElementKind::Diode { r_on, v_f0, .. } => Ok(Some(AntiparallelDiode { r_on, v_f0 })),
            _ => Err(IoError::Invalid(format!(
                "\"{}\" is not a diode element",
                d.name
            ))),
        }
    }

    fn symbol(&mut self, data: SymbolData, name: &str, at: (i32, i32)) {
        self.schematic.symbols.push(Symbol {
            name: name.into(),
            data,
            position: GridPoint::new(at.0, at.1),
            rotation: Rotation::R0,
            mirror: false,
            part: None,
            parasitics: Default::default(),
        });
    }

    /// A ground symbol (node 0) at `at`.
    pub(super) fn ground(&mut self, at: (i32, i32)) {
        self.symbol(SymbolData::Ground, "", at);
    }

    /// A net label `net` at `at`; it names the net under it (the node name of the template
    /// circuit, e.g. `sw`).
    pub(super) fn label(&mut self, net: &str, at: (i32, i32)) {
        self.symbol(SymbolData::NetLabel { net: net.into() }, "", at);
    }

    /// A wire through the grid points `points` (each segment horizontal or vertical).
    pub(super) fn wire(&mut self, points: &[(i32, i32)]) {
        self.schematic.wires.push(Wire {
            points: points.iter().map(|&(x, y)| GridPoint::new(x, y)).collect(),
        });
    }

    /// A junction dot at `at` (a T-joint of two wires).
    pub(super) fn junction(&mut self, at: (i32, i32)) {
        self.schematic.junctions.push(GridPoint::new(at.0, at.1));
    }

    /// The finished schematic.
    pub(super) fn finish(self) -> Schematic {
        self.schematic
    }
}

/// `h_max` in s of the periodic analysis: `ctx.h_max`, else 1/(100·f_sw).
pub(super) fn default_h_max(ctx: &Context<'_>, f_sw: f64) -> f64 {
    ctx.h_max.unwrap_or(1.0 / (100.0 * f_sw))
}
