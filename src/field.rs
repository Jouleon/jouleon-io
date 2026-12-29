//! Independent 2D field solves side by side: the frequencies of an R_ac(f) sweep, or the coils and
//! frequencies of a free model.
//!
//! `jouleon-fem2d` has no threads (AGENTS.md rule 3), so the fan-out lives here, on
//! [`crate::parallel`]. Every solve is the same as alone, so the results do not depend on the
//! number of threads.

use std::cell::{Cell, RefCell};

use jouleon_core::circuit::Control;
use jouleon_core::{Error, Result};
use jouleon_fem2d::templates::{rac_sweep_with, EddyCurrentModel, RacPoint};
use jouleon_fem2d::SolveProgress;

use crate::parallel::{map_observed, threads};

/// Largest number of field solves at the same time (count). Every solve needs its own memory: about
/// 0.6 GB on the finest mesh of a sweep (refinement 3), of which the factorisation takes up to 0.25 GB,
/// so four of them need about 1.8 GB (measured) and more cores would need still more.
const MAX_SOLVES: usize = 4;

/// Progress of [`solve_all`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SweepProgress {
    /// Fraction of all solves done, dimensionless in [0, 1], non-decreasing.
    pub fraction: f64,
    /// Finished solves (count).
    pub done: usize,
    /// All solves (count).
    pub total: usize,
}

/// Runs `solve` for every item, up to [`threads`] and at most 4 of them at the same time, and
/// returns the results in the order of `items`, or `None` when `observer` stopped the run.
///
/// `solve` hands its second argument to the field solve as observer (`*_observed` functions of
/// `jouleon-fem2d`), or ignores it; then a stop takes effect only between two solves. `observer`
/// is called on the calling thread.
pub fn solve_all<T, R, F>(
    items: &[T],
    solve: F,
    observer: &mut dyn FnMut(SweepProgress) -> Control,
) -> Option<Vec<R>>
where
    T: Sync,
    R: Send,
    F: Fn(&T, &mut dyn FnMut(SolveProgress) -> Control) -> R + Sync,
{
    solve_all_on(threads().min(MAX_SOLVES), items, solve, observer)
}

fn solve_all_on<T, R, F>(
    threads: usize,
    items: &[T],
    solve: F,
    observer: &mut dyn FnMut(SweepProgress) -> Control,
) -> Option<Vec<R>>
where
    T: Sync,
    R: Send,
    F: Fn(&T, &mut dyn FnMut(SolveProgress) -> Control) -> R + Sync,
{
    let total = items.len();
    // Fraction of every solve and the finished ones; the last report of a solve may be missing.
    let state = RefCell::new((vec![0.0; total], 0));
    let observer = RefCell::new(observer);
    // A stop holds, also when a solve ignores it and the observer would go on later.
    let stopped = Cell::new(false);
    let report = || {
        let (fractions, done) = &*state.borrow();
        let sum = fractions.iter().sum::<f64>().max(*done as f64);
        let progress = SweepProgress {
            fraction: if total == 0 { 1.0 } else { sum / total as f64 },
            done: *done,
            total,
        };
        if !stopped.get() && (observer.borrow_mut())(progress) == Control::Stop {
            stopped.set(true);
        }
        if stopped.get() {
            Control::Stop
        } else {
            Control::Continue
        }
    };
    if report() == Control::Stop {
        return None;
    }
    map_observed(
        items,
        threads,
        solve,
        &|_| false,
        &mut |k, p: SolveProgress| {
            state.borrow_mut().0[k] = p.fraction;
            report()
        },
        &mut |done, _, _| {
            state.borrow_mut().1 = done;
            report()
        },
    )
}

/// R_ac(f) table of `model`: [`jouleon_fem2d::templates::rac_sweep`] with the frequencies solved
/// side by side ([`solve_all`]). `freqs` in Hz, `refinement` as there.
///
/// Errors: those of [`jouleon_fem2d::templates::rac_sweep`], and [`Error::Cancelled`] when
/// `observer` stopped the run.
pub fn rac_sweep(
    model: &EddyCurrentModel,
    freqs: &[f64],
    refinement: u32,
    observer: &mut dyn FnMut(SweepProgress) -> Control,
) -> Result<Vec<RacPoint>> {
    rac_sweep_with(freqs, |needed| {
        solve_all(
            needed,
            |&f, o| model.solve_observed(f, refinement, o),
            observer,
        )
        .ok_or(Error::Cancelled)?
        .into_iter()
        .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jouleon_fem2d::templates;

    fn wire() -> EddyCurrentModel {
        templates::round_wire(1e-3, 5e-3, 5.8e7, 1.0, 0.5).unwrap()
    }

    #[test]
    fn sweep_equals_the_serial_one_with_zero_and_repeated_frequencies() {
        let freqs = [1e4, 0.0, 1e5, 3e5, 1e5];
        let want = templates::rac_sweep(&wire(), &freqs, 0).unwrap();
        let got = rac_sweep(&wire(), &freqs, 0, &mut |_| Control::Continue).unwrap();
        assert_eq!(got, want);
        for bad in [vec![], vec![-1.0], vec![1e3; 257]] {
            let e = rac_sweep(&wire(), &bad, 0, &mut |_| Control::Continue).unwrap_err();
            assert_eq!(e, templates::rac_sweep(&wire(), &bad, 0).unwrap_err());
        }
    }

    #[test]
    fn progress_is_monotone_and_ends_at_one() {
        let items = [0.0, 1e4, 1e5, 2e5, 3e5];
        for threads in [1, 3] {
            let mut last = SweepProgress {
                fraction: 0.0,
                done: 0,
                total: 5,
            };
            let model = wire();
            let r = solve_all_on(
                threads,
                &items,
                |&f, o| model.solve_observed(f, 0, o),
                &mut |p| {
                    assert!(p.fraction >= last.fraction && p.done >= last.done, "{p:?}");
                    last = p;
                    Control::Continue
                },
            );
            assert_eq!(r.unwrap().len(), 5);
            assert_eq!((last.fraction, last.done, last.total), (1.0, 5, 5));
        }
    }

    #[test]
    fn a_single_stop_holds() {
        // The observer stops once during the first solve, which takes no notice.
        for threads in [1, 3] {
            let model = wire();
            let mut calls = 0;
            let r = solve_all_on(
                threads,
                &[1e4; 5],
                |&f, o| {
                    model
                        .solve_observed(f, 0, &mut |p| {
                            let _ = o(p);
                            Control::Continue
                        })
                        .unwrap();
                },
                &mut |_| {
                    calls += 1;
                    if calls == 2 {
                        Control::Stop
                    } else {
                        Control::Continue
                    }
                },
            );
            assert_eq!((r, calls), (None, 2), "{threads}");
        }
    }

    #[test]
    fn nothing_to_solve_is_done() {
        let mut last = None;
        let r = solve_all(&[], |_: &f64, _| 1, &mut |p| {
            last = Some(p.fraction);
            Control::Continue
        });
        assert_eq!((r, last), (Some(vec![]), Some(1.0)));
    }

    #[test]
    fn stop_ends_the_running_solves() {
        let items = [1e4; 6];
        for threads in [1, 3] {
            // Before the start, during the first solves, and after two of them.
            for (at, limit) in [(0.0, 0), (1e-9, 4), (2.0 / 6.0, 5)] {
                let finished = std::sync::atomic::AtomicUsize::new(0);
                let model = wire();
                let r = solve_all_on(
                    threads,
                    &items,
                    |&f, o| {
                        let r = model.solve_observed(f, 1, o);
                        if r.is_ok() {
                            finished.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    },
                    &mut |p| {
                        if p.fraction >= at {
                            Control::Stop
                        } else {
                            Control::Continue
                        }
                    },
                );
                assert!(r.is_none(), "{threads} {at}");
                let n = finished.load(std::sync::atomic::Ordering::Relaxed);
                assert!(n <= limit, "{threads} {at}: {n} solves ended");
            }
        }
    }
}
