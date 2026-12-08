//! Format version 5: stored example files with a buck inductor, lossless round trip, the
//! v4 → v5 migration, and the inductor losses of `evaluate` / `evaluate_with_waveforms`.
//!
//! Expected values: the project structs are written out by hand from the stored files; the
//! inductor losses are the core's `BuckOperatingPoint::inductor_losses_coupled` called directly
//! with `InductorParams` built by hand from the file's numbers (pass-through, the physics is
//! verified in `jouleon-core`), and the total loss must equal devices + p_core + p_winding
//! (rel 1e-12) with the device losses of the same project without inductor (one-way thermal
//! coupling: the inductor does not change the switches).

mod common;

use jouleon_core::losses::{
    AcFactorTable, AcResistanceFactor, DowellWinding, InductorParams, SteinmetzParams,
    WindingResistance, COPPER_RHO_20, COPPER_TC,
};
use jouleon_core::topology::BuckOperatingPoint;
use jouleon_io::{
    evaluate, evaluate_file, evaluate_file_with_waveforms, evaluate_with_waveforms,
    inductor_params, AcFactor, CoreMaterial, Fem2dAcFactor, Fem2dWindingModel, Inductor,
    InductorThermal, IoError, Project, ProjectFile, ProjectResult, Simulation, SimulationMode,
    Study, ThermalReference, ThermalSetup, Winding, FORMAT_VERSION,
};
use serde_json::Value;

const V5_TABLE: &str = include_str!("data/v5_buck_inductor_table.jouleon");
const V5_HEATSINK: &str = include_str!("data/v5_buck_inductor_heatsink.jouleon");
const V5_SHOOTING: &str = include_str!("data/v5_buck_inductor_shooting.jouleon");
const V4_ANALYTIC: &str = include_str!("data/v4_buck_analytic.jouleon");

fn assert_rel(name: &str, got: f64, want: f64, rel: f64) {
    assert!(
        (got - want).abs() <= rel * want.abs(),
        "{name}: got {got}, want {want} (rel {rel})"
    );
}

fn op() -> BuckOperatingPoint {
    BuckOperatingPoint {
        v_in: 48.0,
        v_out: 12.0,
        i_out: 20.0,
        i_ripple: 4.0,
        f_sw: 200e3,
    }
}

fn table_inductor() -> Inductor {
    Inductor {
        l: Some(11.25e-6),
        v_e: 3e-6,
        a_e: 5e-5,
        turns: 10,
        core: CoreMaterial::Library {
            material: "example-ferrite".into(),
        },
        winding: Winding {
            r_dc_20: 3e-3,
            alpha_t: None,
            ac_factor: AcFactor::Table(AcFactorTable {
                frequencies: vec![1e5, 1e6, 1e7],
                factors: vec![1.2, 2.5, 6.0],
            }),
        },
        thermal: InductorThermal {
            r_th: 15.0,
            reference: ThermalReference::Ambient,
            c_th: None,
        },
        design: None,
    }
}

fn dowell() -> DowellWinding {
    DowellWinding {
        layers: 3,
        thickness: 1e-4,
        porosity: 0.8,
        rho_20: COPPER_RHO_20,
    }
}

fn dowell_inductor(reference: ThermalReference) -> Inductor {
    Inductor {
        l: None,
        core: CoreMaterial::Steinmetz {
            steinmetz: SteinmetzParams {
                k: 1.5,
                alpha: 1.4,
                beta: 2.5,
            },
            fit_range: None,
            steinmetz_t: None,
        },
        winding: Winding {
            r_dc_20: 3e-3,
            alpha_t: Some(0.00393),
            ac_factor: AcFactor::Dowell(dowell()),
        },
        thermal: InductorThermal {
            r_th: 15.0,
            reference,
            c_th: None,
        },
        ..table_inductor()
    }
}

fn with_inductor(p: Project, inductor: Option<Inductor>) -> Project {
    let Study::Buck {
        operating_point,
        high_side,
        low_side,
        ..
    } = p.study
    else {
        unreachable!()
    };
    Project {
        study: Study::Buck {
            operating_point,
            high_side,
            low_side,
            inductor,
            schematic: None,
        },
        ..p
    }
}

/// The expected projects of the stored v5 files, written out by hand.
fn expected_table() -> Project {
    with_inductor(
        Project {
            name: "Buck 48→12 V, 20 A, inductor with F_R table".into(),
            ..common::buck()
        },
        Some(table_inductor()),
    )
}

fn expected_heatsink() -> Project {
    let thermal = ThermalSetup::SharedHeatsink {
        t_ambient: 40.0,
        r_sink_ambient: 0.5,
        devices: ["high_side", "low_side"]
            .map(|p| jouleon_io::HeatsinkMount {
                part: p.into(),
                r_case_sink: 0.2,
                junction_case: None,
            })
            .into(),
    };
    with_inductor(
        Project {
            name: "Buck 48→12 V, shared heat sink, Dowell inductor on the sink".into(),
            thermal,
            ..common::buck()
        },
        Some(dowell_inductor(ThermalReference::Heatsink)),
    )
}

fn expected_shooting() -> Project {
    with_inductor(
        Project {
            name: "Buck 48→12 V, 20 A, Dowell inductor, shooting (mode 3)".into(),
            simulation: Simulation {
                mode: SimulationMode::Shooting,
                ss_tol: Some(1e-9),
                h_max: Some(2e-7),
                c_out: Some(1e-4),
                ..Simulation::default()
            },
            ..common::buck()
        },
        Some(dowell_inductor(ThermalReference::Ambient)),
    )
}

#[test]
fn stored_v5_files_open_and_round_trip_losslessly() {
    assert_eq!(FORMAT_VERSION, 12);
    for (text, expected) in [
        (V5_TABLE, expected_table()),
        (V5_HEATSINK, expected_heatsink()),
        (V5_SHOOTING, expected_shooting()),
    ] {
        let p = Project::from_json(text).unwrap();
        assert_eq!(p, expected);
        let s = p.to_json().unwrap();
        // Same JSON values as the stored file (number formatting may differ), and writing
        // again gives the identical text.
        // (apart from the version: v5 → v6 → v7 → v8 adds only optional keys).
        let mut a: Value = serde_json::from_str(text).unwrap();
        assert_eq!(a["format_version"], 5);
        a["format_version"] = 12.into();
        let b: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(a, b);
        let q = Project::from_json(&s).unwrap();
        assert_eq!(q, p);
        assert_eq!(q.to_json().unwrap(), s);
        // The format-4 split view round-trips the same file.
        let f = ProjectFile::from_json(text).unwrap();
        assert_eq!(f.simulation, p.simulation);
        assert_eq!(f.to_json().unwrap(), s);
        assert_eq!(Project::from(f), p);
    }
}

#[test]
fn every_inductor_element_round_trips() {
    let fem = Inductor {
        l: Some(1.0 / 3.0),
        winding: Winding {
            r_dc_20: 0.1 + 0.2,
            alpha_t: Some(-1e-3),
            ac_factor: AcFactor::Fem2d(Fem2dAcFactor {
                model: Fem2dWindingModel::FoilWinding {
                    layers: 4,
                    thickness: 1e-4,
                    gap: 2e-5,
                    width: 1e-2,
                    sigma: 5.8e7,
                    mu_r: 1.0,
                    fineness: 0.5,
                },
                frequencies: vec![1e4, 1e5, 1e6],
                refinement: 1,
            }),
        },
        ..table_inductor()
    };
    let none = Inductor {
        winding: Winding {
            ac_factor: AcFactor::None,
            ..table_inductor().winding
        },
        thermal: InductorThermal {
            r_th: 0.0,
            reference: ThermalReference::Heatsink,
            c_th: None,
        },
        ..dowell_inductor(ThermalReference::Ambient)
    };
    for l in [
        fem,
        none,
        table_inductor(),
        dowell_inductor(ThermalReference::Heatsink),
    ] {
        let p = with_inductor(common::buck(), Some(l));
        let s = p.to_json().unwrap();
        assert_eq!(Project::from_json(&s).unwrap(), p, "{s}");
    }
}

#[test]
fn optional_inductor_keys_have_defaults() {
    let mut v: Value = serde_json::from_str(V5_TABLE).unwrap();
    let l = &mut v["study"]["inductor"];
    l["winding"].as_object_mut().unwrap().remove("ac_factor");
    l["thermal"].as_object_mut().unwrap().remove("reference");
    l.as_object_mut().unwrap().remove("l");
    let p = Project::from_json(&v.to_string()).unwrap();
    let Study::Buck {
        inductor: Some(l), ..
    } = &p.study
    else {
        unreachable!()
    };
    assert_eq!(l.l, None);
    assert_eq!(l.winding.alpha_t, None);
    assert_eq!(l.winding.ac_factor, AcFactor::None);
    assert_eq!(l.thermal.reference, ThermalReference::Ambient);
    // Fem2d refinement defaults to 0.
    let spec: Fem2dAcFactor = serde_json::from_value(serde_json::json!({
        "model": { "type": "foil_winding", "layers": 1, "thickness": 1e-4, "gap": 0.0,
                   "width": 1e-2, "sigma": 5.8e7, "mu_r": 1.0, "fineness": 1.0 },
        "frequencies": [1e5]
    }))
    .unwrap();
    assert_eq!(spec.refinement, 0);
}

#[test]
fn v4_files_migrate_without_inductor_and_keep_their_simulation() {
    let p = Project::from_json(V4_ANALYTIC).unwrap();
    assert!(matches!(&p.study, Study::Buck { inductor: None, .. }));
    // An `inductor` key in a v4 study is an unknown key of the frozen v4 schema: ignored.
    let mut v: Value = serde_json::from_str(V4_ANALYTIC).unwrap();
    v["study"]["inductor"] = serde_json::json!({ "turns": "many" });
    assert_eq!(Project::from_json(&v.to_string()).unwrap(), p);
    // The simulation section of a v4 file moves into the project.
    let mut v: Value = serde_json::from_str(V4_ANALYTIC).unwrap();
    v["simulation"] = serde_json::json!({ "mode": "shooting", "c_out": 1e-4 });
    let p = Project::from_json(&v.to_string()).unwrap();
    assert_eq!(p.simulation.mode, SimulationMode::Shooting);
    assert_eq!(p.simulation.c_out, Some(1e-4));
}

#[test]
fn bad_inductor_sections_fail() {
    let edit = |f: &dyn Fn(&mut Value)| {
        let mut v: Value = serde_json::from_str(V5_TABLE).unwrap();
        f(&mut v);
        Project::from_json(&v.to_string())
    };
    let edits: [fn(&mut Value); 6] = [
        |v| v["study"]["inductor"]["core"]["type"] = "air".into(),
        |v| v["study"]["inductor"]["winding"]["ac_factor"]["type"] = "litz".into(),
        |v| v["study"]["inductor"]["thermal"]["reference"] = "case".into(),
        |v| v["study"]["inductor"]["turns"] = (-3).into(),
        |v| v["study"]["inductor"]["v_e"] = "3 cm³".into(),
        |v| {
            v["study"]["inductor"]
                .as_object_mut()
                .unwrap()
                .remove("a_e");
        },
    ];
    for f in edits {
        assert!(matches!(edit(&f), Err(IoError::Json(_))));
    }
    assert!(matches!(
        edit(&|v| v["study"]["inductor"]["core"]["material"] = " ".into()),
        Err(IoError::Invalid(_))
    ));
    // Non-finite numbers cannot be written.
    let mut l = table_inductor();
    l.winding.alpha_t = Some(f64::NAN);
    let p = with_inductor(common::buck(), Some(l));
    assert!(matches!(p.to_json(), Err(IoError::Invalid(_))));
    let mut l = dowell_inductor(ThermalReference::Ambient);
    l.thermal.r_th = f64::INFINITY;
    let p = with_inductor(common::buck(), Some(l));
    assert!(matches!(p.to_json(), Err(IoError::Invalid(_))));
}

/// Core inputs built by hand from the stored file `v5_buck_inductor_table`.
fn table_params_by_hand() -> InductorParams {
    InductorParams {
        // `example-ferrite` of jouleon-library (k = 1.5 W/m³, α = 1.4, β = 2.5).
        core: SteinmetzParams {
            k: 1.5,
            alpha: 1.4,
            beta: 2.5,
        },
        v_e: 3e-6,
        a_e: 5e-5,
        turns: 10,
        winding: WindingResistance {
            r_dc_20: 3e-3,
            alpha_t: COPPER_TC,
            ac_factor: AcResistanceFactor::Table(AcFactorTable {
                frequencies: vec![1e5, 1e6, 1e7],
                factors: vec![1.2, 2.5, 6.0],
            }),
        },
        steinmetz_t: None,
    }
}

fn dowell_params_by_hand() -> InductorParams {
    InductorParams {
        winding: WindingResistance {
            r_dc_20: 3e-3,
            alpha_t: 0.00393,
            ac_factor: AcResistanceFactor::Dowell(dowell()),
        },
        ..table_params_by_hand()
    }
}

fn without_inductor(p: &Project) -> Project {
    with_inductor(p.clone(), None)
}

fn device_total(r: &ProjectResult) -> f64 {
    r.devices
        .iter()
        .map(|d| d.conduction + d.switching + d.reverse_recovery)
        .sum()
}

#[test]
fn inductor_params_map_the_file_to_the_core() {
    let Study::Buck {
        inductor: Some(l), ..
    } = expected_table().study
    else {
        unreachable!()
    };
    assert_eq!(inductor_params(&l).unwrap(), table_params_by_hand());
    let l = dowell_inductor(ThermalReference::Heatsink);
    assert_eq!(inductor_params(&l).unwrap(), dowell_params_by_hand());
    let mut l = table_inductor();
    l.core = CoreMaterial::Library {
        material: "n87".into(),
    };
    assert!(matches!(inductor_params(&l), Err(IoError::Invalid(_))));
}

#[test]
fn buck_total_is_devices_plus_core_plus_winding() {
    let p = Project::from_json(V5_TABLE).unwrap();
    let r = evaluate(&p).unwrap();
    let base = evaluate(&without_inductor(&p)).unwrap();
    assert_eq!(base.inductor, None);
    // The inductor does not change the switches (one-way coupling to ambient).
    assert_eq!(r.devices, base.devices);

    let direct = op()
        .inductor_losses_coupled(&table_params_by_hand(), 15.0, 40.0)
        .unwrap();
    let l = r.inductor.clone().unwrap();
    assert_eq!(l.p_core, direct.losses.p_core);
    assert_eq!(l.p_winding, direct.losses.p_winding);
    assert_eq!(
        l.p_winding_extrapolated,
        direct.losses.p_winding_extrapolated
    );
    assert_eq!(l.winding_extrapolated, direct.losses.winding_extrapolated);
    assert_eq!(l.t_winding, direct.t_winding);
    assert_eq!(l.iterations, direct.iterations);
    assert_eq!(l.t_ref, 40.0);
    assert!(l.p_core > 0.0 && l.p_winding > 0.0);
    // The table ends at 10 MHz: harmonics above it are clamped and flagged.
    assert!(l.winding_extrapolated && l.p_winding_extrapolated > 0.0);

    let want = base.total_loss + direct.losses.p_core + direct.losses.p_winding;
    assert_rel("total", r.total_loss, want, 1e-12);
    assert_rel(
        "total vs. device sum",
        r.total_loss,
        device_total(&r) + l.p_core + l.p_winding,
        1e-12,
    );
    // η = P_out/(P_out + P_loss) with P_out = 12 V · 20 A = 240 W.
    assert_rel(
        "eta",
        r.efficiency.unwrap(),
        240.0 / (240.0 + r.total_loss),
        1e-12,
    );
    // The result JSON of a project without inductor has no inductor key (unchanged shape).
    let v = serde_json::to_value(&base).unwrap();
    assert!(v.get("inductor").is_none());
    let v = serde_json::to_value(r).unwrap();
    assert_eq!(v["inductor"]["p_core"], l.p_core);
}

#[test]
fn inductor_on_the_heat_sink_uses_the_solved_sink_temperature() {
    let p = Project::from_json(V5_HEATSINK).unwrap();
    let r = evaluate(&p).unwrap();
    let base = evaluate(&without_inductor(&p)).unwrap();
    assert_eq!(r.devices, base.devices);
    assert_eq!(r.t_sink, base.t_sink);
    let t_sink = r.t_sink.unwrap();
    let direct = op()
        .inductor_losses_coupled(&dowell_params_by_hand(), 15.0, t_sink)
        .unwrap();
    let l = r.inductor.clone().unwrap();
    assert_eq!(l.t_ref, t_sink);
    assert_eq!(l.t_winding, direct.t_winding);
    assert_rel(
        "total",
        r.total_loss,
        base.total_loss + direct.losses.p_core + direct.losses.p_winding,
        1e-12,
    );
    // Hot sink ⇒ hotter winding than with the same path to ambient.
    assert!(l.t_winding > t_sink && t_sink > 40.0);

    // A heat-sink reference without a shared heat sink cannot be evaluated.
    let q = Project {
        thermal: common::buck().thermal,
        ..p
    };
    assert!(matches!(evaluate(&q), Err(IoError::Invalid(_))));
}

#[test]
fn inductor_errors_and_unsupported_values() {
    // Core range errors surface as calculation errors (e.g. zero turns, A_e = 0).
    let mut l = table_inductor();
    l.turns = 0;
    let p = with_inductor(common::buck(), Some(l));
    assert!(matches!(evaluate(&p), Err(IoError::Calculation(_))));
    let mut l = table_inductor();
    l.a_e = 0.0;
    let p = with_inductor(common::buck(), Some(l));
    assert!(matches!(evaluate(&p), Err(IoError::Calculation(_))));
    // Unknown library material.
    let mut l = table_inductor();
    l.core = CoreMaterial::Library {
        material: "example-iron".into(),
    };
    let p = with_inductor(common::buck(), Some(l));
    assert!(matches!(evaluate(&p), Err(IoError::Invalid(_))));
    // The informational inductance must be positive when given (audit 2026-12-01).
    for bad in [0.0, -1.0] {
        let mut l = table_inductor();
        l.l = Some(bad);
        let p = with_inductor(common::buck(), Some(l));
        assert!(
            matches!(evaluate(&p), Err(IoError::Invalid(_))),
            "l = {bad}"
        );
    }
}

/// F_R(f) from a jouleon-fem2d foil-winding template: `inductor_params` holds the table of
/// `rac_sweep` called directly, and the losses are the core's with that table.
#[test]
fn fem2d_foil_winding_ac_factor_is_recomputed_on_evaluate() {
    // Small model (narrow window, coarse mesh, two frequencies): the test checks the mapping,
    // not the field solution, which `jouleon-fem2d` verifies against Dowell.
    let (m, d, g, b, sigma) = (2usize, 1e-4, 2e-5, 2e-3, 5.8e7);
    let freqs = vec![1e5, 5e5];
    let mut l = table_inductor();
    l.winding.ac_factor = AcFactor::Fem2d(Fem2dAcFactor {
        model: Fem2dWindingModel::FoilWinding {
            layers: m as u32,
            thickness: d,
            gap: g,
            width: b,
            sigma,
            mu_r: 1.0,
            fineness: 0.5,
        },
        frequencies: freqs.clone(),
        refinement: 0,
    });
    let model = jouleon_fem2d::templates::foil_winding(m, d, g, b, sigma, 1.0, 0.5).unwrap();
    let sweep = jouleon_fem2d::templates::eddy::rac_sweep(&model, &freqs, 0).unwrap();
    let table = AcFactorTable {
        frequencies: sweep.iter().map(|p| p.f_hz).collect(),
        factors: sweep.iter().map(|p| p.f_r).collect(),
    };
    // F_R rises with frequency (skin and proximity effect).
    assert!(table.factors.windows(2).all(|w| w[1] > w[0]) && table.factors[0] >= 1.0);

    let p = with_inductor(common::buck(), Some(l));
    let r = evaluate(&p).unwrap();
    let by_hand = InductorParams {
        winding: WindingResistance {
            ac_factor: AcResistanceFactor::Table(table),
            ..table_params_by_hand().winding
        },
        ..table_params_by_hand()
    };
    let direct = op().inductor_losses_coupled(&by_hand, 15.0, 40.0).unwrap();
    let base = evaluate(&without_inductor(&p)).unwrap();
    // Same sweep ⇒ bit-identical inductor result.
    let l = r.inductor.clone().unwrap();
    assert_eq!(l.p_winding, direct.losses.p_winding);
    assert_eq!(l.t_winding, direct.t_winding);
    assert_rel(
        "total",
        r.total_loss,
        base.total_loss + direct.losses.p_core + direct.losses.p_winding,
        1e-12,
    );

    // Errors of the template are calculation errors (layers out of range, no frequency).
    let mut q = p.clone();
    if let Study::Buck {
        inductor: Some(l), ..
    } = &mut q.study
    {
        if let AcFactor::Fem2d(spec) = &mut l.winding.ac_factor {
            spec.frequencies.clear();
        }
    }
    assert!(matches!(evaluate(&q), Err(IoError::Calculation(_))));
}

/// Shooting (mode 3) with an inductor: the device part is the periodic simulation, the
/// inductor part the core's inductor model of the simulated inductor current;
/// `evaluate_with_waveforms` returns the same result plus the core's waveforms of that run.
#[test]
fn shooting_with_inductor_returns_result_and_waveforms() {
    let p = Project::from_json(V5_SHOOTING).unwrap();
    let e = evaluate_with_waveforms(&p).unwrap();
    let r = &e.result;
    assert_eq!(r.mode, SimulationMode::Shooting);
    let periodic = e.periodic.as_ref().unwrap();
    // The statistics and losses come from that very run.
    let st = r.periodic.unwrap();
    assert_eq!(st.period, periodic.solution.period);
    assert_eq!(st.newton_iterations, periodic.solution.newton_iterations);
    assert_eq!(st.residual, periodic.solution.residual);
    assert!(!periodic.solution.waveforms.times.is_empty());
    let devices: f64 = periodic.losses.total();

    // Since format version 6 the inductor part comes from the simulated inductor current of
    // the same run (core `PeriodicResult::inductor_losses_coupled`).
    let direct = periodic
        .inductor_losses_coupled("L", &dowell_params_by_hand(), 15.0, 40.0, None)
        .unwrap();
    let l = r.inductor.clone().unwrap();
    assert_eq!(l.t_winding, direct.t_winding);
    assert_eq!(l.p_core, direct.losses.losses.p_core);
    assert_eq!(l.p_winding, direct.losses.losses.p_winding);
    assert_rel(
        "total",
        r.total_loss,
        devices + direct.losses.losses.p_core + direct.losses.losses.p_winding,
        1e-12,
    );
    // CCM: close to the analytic triangle model of the operating point (independent path).
    let analytic = op()
        .inductor_losses_coupled(&dowell_params_by_hand(), 15.0, 40.0)
        .unwrap();
    // Compare the temperature rise over the 40 °C ambient and the core loss, not the absolute
    // winding temperature: a relative tolerance on °C depends on the offset of the scale
    // (#157). Budget as in `tests/reference/transient/buck-mode3-inductor-ccm/README.md`: the
    // simulated current differs from the ideal triangle by the R_DS(on) drops (volt-seconds
    // ~1e-4) and the output-voltage ripple (v_L < 1e-3); sampling truncates the spectrum
    // (~1e-5 on the winding loss).
    // - ΔT = R_th·(P_core + P_winding): the winding loss is 96 % of it and dominated by the
    //   20 A DC part, so the ripple deviations enter only at the ~1e-4 level. rel 1e-3 is a
    //   factor ~5 margin and stricter than the former 1e-3 on °C (= 0.28 % of ΔT here).
    // - P_core ∝ ΔB^β with β = 2.5: 2.5·(1e-3 + 1e-4) ≈ 2.8e-3, so rel 3e-3. A ΔB from the
    //   wrong volt-seconds or a missing iGSE duty term fails by far more than that.
    let t_ambient = 40.0;
    assert_rel(
        "ΔT winding",
        l.t_winding - t_ambient,
        analytic.t_winding - t_ambient,
        1e-3,
    );
    assert_rel("p_core", l.p_core, analytic.losses.p_core, 3e-3);
    // The split view and `evaluate` give the same result (the run is deterministic).
    let f = ProjectFile::from(p.clone());
    let g = evaluate_file_with_waveforms(&f).unwrap();
    assert_eq!(&g.result, r);
    assert_eq!(evaluate_file(&f).unwrap(), *r);

    // A heat-sink reference is not available in the periodic modes (per-device thermal).
    let mut q = p;
    if let Study::Buck {
        inductor: Some(l), ..
    } = &mut q.study
    {
        l.thermal.reference = ThermalReference::Heatsink;
    }
    assert!(matches!(evaluate(&q), Err(IoError::Invalid(_))));
}

#[test]
fn analytic_evaluation_has_no_waveforms() {
    let p = Project::from_json(V5_TABLE).unwrap();
    let e = evaluate_with_waveforms(&p).unwrap();
    assert!(e.periodic.is_none());
    assert_eq!(e.result, evaluate(&p).unwrap());
}
