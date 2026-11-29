//! Progress observer of the switching / shooting evaluation (`*_observed`, issue #140).
//!
//! Expected values: a `Control::Stop` answer must end the run with the core's
//! `Error::Cancelled` (mapped to `IoError::Calculation`), and an always-`Continue` observer
//! must give exactly (bit for bit) the result of the plain function, since the observer is the
//! only difference between the two calls and the run is deterministic. No physics is checked
//! here; the periodic simulation is verified in `jouleon-core`.

use jouleon_core::circuit::{Control, Progress};
use jouleon_core::Error;
use jouleon_io::{
    evaluate_file_with_waveforms, evaluate_file_with_waveforms_observed, evaluate_with_waveforms,
    evaluate_with_waveforms_observed, IoError, Project, ProjectFile, SimulationMode,
};

const V5_SHOOTING: &str = include_str!("data/v5_buck_inductor_shooting.jouleon");
const V4_SWITCHING: &str = include_str!("data/v4_buck_switching.jouleon");
const V5_TABLE: &str = include_str!("data/v5_buck_inductor_table.jouleon");

/// An observer that answers `Continue` `n` times and `Stop` from then on; counts its calls.
fn stop_after(n: usize, calls: &mut usize) -> impl FnMut(Progress) -> Control + '_ {
    move |_| {
        *calls += 1;
        if *calls > n {
            Control::Stop
        } else {
            Control::Continue
        }
    }
}

#[test]
fn stop_cancels_shooting_and_switching_runs() {
    for (text, mode) in [
        (V5_SHOOTING, SimulationMode::Shooting),
        (V4_SWITCHING, SimulationMode::Switching),
    ] {
        let f = ProjectFile::from_json(text).unwrap();
        assert_eq!(f.simulation.mode, mode);

        let mut calls = 0;
        let r = evaluate_file_with_waveforms_observed(&f, &mut stop_after(3, &mut calls));
        assert!(
            matches!(r, Err(IoError::Calculation(Error::Cancelled))),
            "{mode:?}: {r:?}"
        );
        // The core stops at the first `Stop` answer.
        assert_eq!(calls, 4, "{mode:?}");

        let p = Project::from(f);
        let mut calls = 0;
        let r = evaluate_with_waveforms_observed(&p, &mut stop_after(0, &mut calls));
        assert!(
            matches!(r, Err(IoError::Calculation(Error::Cancelled))),
            "{mode:?}: {r:?}"
        );
        assert_eq!(calls, 1, "{mode:?}");
    }
}

#[test]
fn continue_observer_gives_the_plain_result() {
    let f = ProjectFile::from_json(V5_SHOOTING).unwrap();
    let plain = evaluate_file_with_waveforms(&f).unwrap();
    let mut calls = 0_usize;
    let mut last_t = 0.0_f64;
    let observed = evaluate_file_with_waveforms_observed(&f, &mut |p: Progress| {
        calls += 1;
        // Total simulated time never decreases over the call.
        assert!(p.t_simulated >= last_t);
        last_t = p.t_simulated;
        Control::Continue
    })
    .unwrap();
    assert!(calls > 0);
    assert_eq!(observed.result, plain.result);
    assert_eq!(observed.periodic, plain.periodic);

    let p = Project::from(f);
    let plain = evaluate_with_waveforms(&p).unwrap();
    let observed = evaluate_with_waveforms_observed(&p, &mut |_| Control::Continue).unwrap();
    assert_eq!(observed.result, plain.result);
    assert_eq!(observed.periodic, plain.periodic);
}

#[test]
fn analytic_mode_never_calls_the_observer() {
    let p = Project::from_json(V5_TABLE).unwrap();
    assert_eq!(p.simulation.mode, SimulationMode::Analytic);
    let mut calls = 0;
    let e = evaluate_with_waveforms_observed(&p, &mut stop_after(0, &mut calls)).unwrap();
    assert_eq!(calls, 0);
    assert_eq!(e.result, evaluate_with_waveforms(&p).unwrap().result);
}
