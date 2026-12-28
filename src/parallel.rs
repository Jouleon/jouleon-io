//! Parallel evaluation of independent kernel runs (sweep points, surrogate training and check
//! points, field solves of a frequency sweep).
//!
//! `jouleon-core` has no threads (AGENTS.md rule 3), so the fan-out lives here. Every point is
//! an independent project run, so the results do not depend on the number of threads or the
//! order in which the points finish: [`map_points`] returns them in input order.
//!
//! The thread count is [`threads`]: the environment variable `JOULEON_THREADS` (≥ 1) when set,
//! else `std::thread::available_parallelism`, else 1. On targets without threads
//! (`wasm32-unknown-unknown`) `available_parallelism` fails and everything runs on the calling
//! thread.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use jouleon_core::circuit::{Control, Progress};

/// Name of the environment variable that sets the number of worker threads (count, ≥ 1).
pub const THREADS_ENV: &str = "JOULEON_THREADS";

/// Number of worker threads for parallel kernel runs (count, ≥ 1): `JOULEON_THREADS` when it is
/// a positive integer, else the available parallelism of the machine, else 1.
pub fn threads() -> usize {
    if let Some(n) = std::env::var(THREADS_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n >= 1)
    {
        return n;
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// Shortest time between two progress reports of one worker's run (s). The calling thread's
/// run observer sees the progress of the parallel runs at this rate; cancels take effect at
/// the next time step regardless.
const FORWARD_INTERVAL: Duration = Duration::from_millis(50);

/// What a worker reports to the calling thread.
enum Msg<R, P> {
    /// Progress of the running kernel run of point `index`.
    Run(usize, P),
    /// Point `index` is done.
    Done(usize, R),
}

/// Evaluates `eval` at every item of `items` on up to `threads` threads and returns the results
/// in input order, or `None` when the run was cancelled.
///
/// `eval(item, run_observer)` runs one point; its `run_observer` forwards the progress of the
/// single run to `run_observer` here (on the calling thread; with several threads at most
/// every 50 ms per run) and returns [`Control::Stop`] once
/// the sweep is cancelled. `done(finished, total, result)` is called on the calling thread after every
/// finished point with the number of finished points (completion order). The sweep is
/// cancelled when `run_observer` or `done` returns [`Control::Stop`], or when `is_cancel(&r)`
/// is true for a result; points that are running finish (their run observer stops them), no
/// new point starts.
///
/// With `threads ≤ 1` or a single item everything runs on the calling thread, in order.
pub fn map_points<T, R, F>(
    items: &[T],
    threads: usize,
    eval: F,
    is_cancel: &dyn Fn(&R) -> bool,
    run_observer: &mut dyn FnMut(Progress) -> Control,
    done: &mut dyn FnMut(usize, usize, &R) -> Control,
) -> Option<Vec<R>>
where
    T: Sync,
    R: Send,
    F: Fn(&T, &mut dyn FnMut(Progress) -> Control) -> R + Sync,
{
    map_observed(
        items,
        threads,
        eval,
        is_cancel,
        &mut |_, p| run_observer(p),
        done,
    )
}

/// [`map_points`] for runs with any progress type `P`; `run_observer` also gets the index of the
/// point in `items` that reports.
pub fn map_observed<T, R, P, F>(
    items: &[T],
    threads: usize,
    eval: F,
    is_cancel: &dyn Fn(&R) -> bool,
    run_observer: &mut dyn FnMut(usize, P) -> Control,
    done: &mut dyn FnMut(usize, usize, &R) -> Control,
) -> Option<Vec<R>>
where
    T: Sync,
    R: Send,
    P: Send,
    F: Fn(&T, &mut dyn FnMut(P) -> Control) -> R + Sync,
{
    let total = items.len();
    let threads = threads.min(total).max(1);
    if threads == 1 {
        let mut out = Vec::with_capacity(total);
        for (k, item) in items.iter().enumerate() {
            let r = eval(item, &mut |p| run_observer(k, p));
            let stop = is_cancel(&r);
            out.push(r);
            if stop || done(k + 1, total, out.last().expect("just pushed")) == Control::Stop {
                return None;
            }
        }
        return Some(out);
    }

    let next = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    let mut slots: Vec<Option<R>> = (0..total).map(|_| None).collect();
    let (tx, rx) = mpsc::channel::<Msg<R, P>>();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let tx = tx.clone();
            let (next, cancelled, eval) = (&next, &cancelled, &eval);
            scope.spawn(move || loop {
                if cancelled.load(Ordering::Relaxed) {
                    break;
                }
                let k = next.fetch_add(1, Ordering::Relaxed);
                if k >= total {
                    break;
                }
                // Forwarding every time step wakes the calling thread thousands of times per
                // second (measured: 8× slower on 2 threads); forward at most every
                // FORWARD_INTERVAL per worker and check the cancel flag at every step.
                let mut last: Option<Instant> = None;
                let mut forward = |p: P| {
                    if cancelled.load(Ordering::Relaxed) {
                        return Control::Stop;
                    }
                    if last.is_none_or(|t| t.elapsed() >= FORWARD_INTERVAL) {
                        last = Some(Instant::now());
                        // A closed receiver means the caller is gone: stop.
                        if tx.send(Msg::Run(k, p)).is_err() {
                            return Control::Stop;
                        }
                    }
                    Control::Continue
                };
                let r = eval(&items[k], &mut forward);
                if tx.send(Msg::Done(k, r)).is_err() {
                    break;
                }
            });
        }
        drop(tx);
        let mut finished = 0;
        // Receives until every worker has dropped its sender.
        for msg in rx {
            match msg {
                Msg::Run(k, p) => {
                    if !cancelled.load(Ordering::Relaxed) && run_observer(k, p) == Control::Stop {
                        cancelled.store(true, Ordering::Relaxed);
                    }
                }
                Msg::Done(k, r) => {
                    if is_cancel(&r) {
                        cancelled.store(true, Ordering::Relaxed);
                    }
                    finished += 1;
                    if !cancelled.load(Ordering::Relaxed)
                        && done(finished, total, &r) == Control::Stop
                    {
                        cancelled.store(true, Ordering::Relaxed);
                    }
                    slots[k] = Some(r);
                }
            }
        }
    });
    if cancelled.load(Ordering::Relaxed) {
        return None;
    }
    // Every slot is filled: workers stop early only after a cancel.
    slots.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: &f64, _: &mut dyn FnMut(Progress) -> Control) -> f64 {
        x * x
    }

    #[test]
    fn results_keep_input_order_for_any_thread_count() {
        let items: Vec<f64> = (0..97).map(|k| k as f64).collect();
        let expected: Vec<f64> = items.iter().map(|x| x * x).collect();
        for threads in [1, 2, 3, 8, 200] {
            let mut calls = 0;
            let r = map_points(
                &items,
                threads,
                square,
                &|_| false,
                &mut |_| Control::Continue,
                &mut |n, total, _| {
                    calls += 1;
                    assert_eq!(n, calls);
                    assert_eq!(total, 97);
                    Control::Continue
                },
            )
            .unwrap();
            assert_eq!(r, expected, "threads = {threads}");
            assert_eq!(calls, 97);
        }
    }

    #[test]
    fn stop_from_done_cancels() {
        let items: Vec<f64> = (0..50).map(|k| k as f64).collect();
        for threads in [1, 4] {
            let r = map_points(
                &items,
                threads,
                square,
                &|_| false,
                &mut |_| Control::Continue,
                &mut |n, _, _| {
                    if n >= 3 {
                        Control::Stop
                    } else {
                        Control::Continue
                    }
                },
            );
            assert!(r.is_none(), "threads = {threads}");
        }
    }

    #[test]
    fn a_cancel_result_cancels() {
        let items: Vec<f64> = (0..20).map(|k| k as f64).collect();
        for threads in [1, 4] {
            let r = map_points(
                &items,
                threads,
                square,
                &|r: &f64| *r == 25.0,
                &mut |_| Control::Continue,
                &mut |_, _, _| Control::Continue,
            );
            assert!(r.is_none(), "threads = {threads}");
            assert!(r.is_none(), "threads = {threads}");
        }
    }
}
