//! Format version 13 (v2.11.0, #286): the multi-parameter `sweep` section
//! ([`sweep_project`]), the migration of the format-12 own-circuit `study.sweep` and the old
//! single-purpose sweeps as wrappers that reproduce their results bit for bit.

use jouleon_core::circuit::Control;
use jouleon_core::optimize::{grid_sweep, Spacing, SweepAxis};
use jouleon_io::{
    evaluate_document, evaluate_point, sweep, sweep_project, with_parameter, IoError, Project,
    ProjectDocument, ProjectParameter, ProjectSweep, ProjectSweepAxis, Study, SweepRange,
    SweepSpacing, SweepTarget,
};

const V12_CIRCUIT_SWEEP: &str = include_str!("data/v12_circuit_sweep.jouleon");
const BUCK_OPTIMIZER: &str = include_str!("../../../examples/projects/buck-optimizer.jouleon");

fn buck() -> ProjectDocument {
    ProjectDocument::from_json(BUCK_OPTIMIZER).unwrap()
}

fn axis(target: ProjectParameter, range: SweepRange) -> ProjectSweepAxis {
    ProjectSweepAxis {
        target: SweepTarget::Project(target),
        range,
    }
}

#[test]
fn v12_circuit_sweep_migrates_to_one_values_axis() {
    let p = Project::from_json(V12_CIRCUIT_SWEEP).unwrap();
    assert!(matches!(p.study, Study::Circuit { .. }));
    assert_eq!(
        p.sweep,
        Some(ProjectSweep::circuit_values(
            "R1",
            "r",
            vec![500.0, 1000.0, 2000.0]
        ))
    );
    let s = p.to_json().unwrap();
    assert!(s.starts_with("{\n  \"format_version\": 13,"));
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert!(v["study"].get("sweep").is_none());
    assert_eq!(
        v["sweep"]["axes"][0]["target"]["circuit"]["symbol"],
        serde_json::json!("R1")
    );
    assert_eq!(
        v["sweep"]["axes"][0]["range"]["values"],
        serde_json::json!([500.0, 1000.0, 2000.0])
    );
    assert_eq!(Project::from_json(&s).unwrap(), p);
    // The old one-axis view of the circuit sweep is unchanged.
    let old = jouleon_io::circuit_sweep_of(&p).unwrap().unwrap();
    assert_eq!((old.symbol.as_str(), old.parameter.as_str()), ("R1", "r"));
    assert_eq!(old.values, vec![500.0, 1000.0, 2000.0]);
    // A format-12 file may not use the version-13 section.
    let bad = s.replacen("\"format_version\": 13,", "\"format_version\": 12,", 1);
    let e = Project::from_json(&bad).unwrap_err();
    assert!(matches!(e, IoError::Invalid(_)), "{e:?}");
    assert!(e.to_string().contains("added in version 13"), "{e}");
}

/// 3×2 grid: the points run row-major (last axis fastest) and each equals the project
/// evaluated directly at those values.
#[test]
fn grid_3x2_row_major_order_and_values() {
    let doc = buck();
    let sw = ProjectSweep {
        axes: vec![
            axis(
                ProjectParameter::LoadCurrent,
                SweepRange::Values(vec![10.0, 15.0, 20.0]),
            ),
            axis(
                ProjectParameter::SwitchingFrequency,
                SweepRange::Grid {
                    lower: 1e5,
                    upper: 2e5,
                    points: 2,
                    spacing: SweepSpacing::Linear,
                },
            ),
        ],
        outputs: Vec::new(),
    };
    let r = sweep_project(&doc, &sw, &mut |_| Control::Continue).unwrap();
    assert_eq!(r.axis_values, vec![vec![10.0, 15.0, 20.0], vec![1e5, 2e5]]);
    let xs: Vec<Vec<f64>> = r.points.iter().map(|p| p.x.clone()).collect();
    assert_eq!(
        xs,
        vec![
            vec![10.0, 1e5],
            vec![10.0, 2e5],
            vec![15.0, 1e5],
            vec![15.0, 2e5],
            vec![20.0, 1e5],
            vec![20.0, 2e5],
        ]
    );
    let total = r.output("total_loss").unwrap();
    let p_out = r.output("p_out").unwrap();
    for pt in &r.points {
        let mut p = with_parameter(&doc.project, ProjectParameter::LoadCurrent, pt.x[0]).unwrap();
        p = with_parameter(&p, ProjectParameter::SwitchingFrequency, pt.x[1]).unwrap();
        let direct = evaluate_document(&ProjectDocument {
            project: p,
            components: doc.components.clone(),
        })
        .unwrap();
        assert_eq!(pt.values[total], Some(direct.total_loss));
        // P_out = V_out·I_out = 12 V · I_out by hand.
        assert_eq!(pt.values[p_out], Some(12.0 * pt.x[0]));
    }
    for key in [
        "efficiency",
        "t_j_max",
        "loss:high_side",
        "t_j:low_side",
        "objective",
        "constraint:t_j_max",
    ] {
        assert!(r.output(key).is_some(), "{key}");
    }
    assert_eq!(r.outputs[total].unit, "W");
}

#[test]
fn explicit_values_axis_runs_in_the_given_order() {
    let doc = buck();
    let sw = ProjectSweep {
        axes: vec![axis(
            ProjectParameter::AmbientTemperature,
            SweepRange::Values(vec![60.0, 25.0, 40.0]),
        )],
        outputs: vec!["t_j_max".into()],
    };
    let r = sweep_project(&doc, &sw, &mut |_| Control::Continue).unwrap();
    let x: Vec<f64> = r.points.iter().map(|p| p.x[0]).collect();
    assert_eq!(x, vec![60.0, 25.0, 40.0]);
    let t = r.output("t_j_max").unwrap();
    let tj: Vec<f64> = r.points.iter().map(|p| p.values[t].unwrap()).collect();
    assert!(tj[0] > tj[2] && tj[2] > tj[1], "{tj:?}");
    // Bad sweeps: no axes, a target twice, a parameter the buck does not have.
    let mut bad = sw.clone();
    bad.axes.clear();
    assert!(sweep_project(&doc, &bad, &mut |_| Control::Continue).is_err());
    let mut bad = sw.clone();
    bad.axes.push(sw.axes[0].clone());
    assert!(sweep_project(&doc, &bad, &mut |_| Control::Continue).is_err());
    let bad = ProjectSweep {
        axes: vec![axis(
            ProjectParameter::PhaseShift,
            SweepRange::Values(vec![0.1]),
        )],
        outputs: Vec::new(),
    };
    assert!(sweep_project(&doc, &bad, &mut |_| Control::Continue).is_err());
}

/// The optimizer's grid sweep through the new path equals the former direct call of the core's
/// `grid_sweep` with `evaluate_point` bit for bit.
#[test]
fn optimizer_sweep_is_bit_identical_to_the_former_direct_grid_sweep() {
    let doc = buck();
    let mut settings = doc.project.optimizer.clone().unwrap();
    settings.parameters[0].lower = 50e3;
    settings.parameters[0].upper = 400e3;
    for spacing in [Spacing::Linear, Spacing::Log] {
        let new = sweep(&doc, &settings, 6, spacing).unwrap();
        let axes: Vec<SweepAxis> = settings
            .parameters
            .iter()
            .map(|p| SweepAxis {
                name: p.parameter.name().into(),
                lower: p.lower,
                upper: p.upper,
                points: 6,
                spacing,
                integer: p.parameter.is_integer(),
            })
            .collect();
        let old = grid_sweep(
            &axes,
            &mut |x| {
                evaluate_point(&doc, &settings, x).map_err(|e| match e {
                    IoError::Calculation(e) => e,
                    other => jouleon_core::Error::InvalidParameter(other.to_string()),
                })
            },
            &mut |_| Control::Continue,
        )
        .unwrap();
        assert_eq!(new, old, "{spacing:?}");
    }
}

#[test]
fn a_stopped_observer_cancels_the_sweep() {
    let doc = buck();
    let sw = ProjectSweep {
        axes: vec![axis(
            ProjectParameter::LoadCurrent,
            SweepRange::Values(vec![10.0, 20.0]),
        )],
        outputs: Vec::new(),
    };
    let e = sweep_project(&doc, &sw, &mut |_| Control::Stop).unwrap_err();
    assert!(
        matches!(e, IoError::Calculation(jouleon_core::Error::Cancelled)),
        "{e:?}"
    );
}
