//! [`measure`]/[`measure_batched`] — warm-up-then-repeat timing, and
//! [`Stats`], the summary every timed bench in this crate reports for one
//! operation.
//!
//! # Purpose
//!
//! Every bench binary needs the same discipline: run the operation a few
//! times to warm caches and branch predictors, discard those, then time
//! `reps` further calls and report `median_ns`/`mean_ns`/`min_ns`/`max_ns`/
//! `stddev_ns` (median is the primary, outlier-robust figure; the rest let a
//! reader judge stability). [`measure`] implements exactly that; the
//! aggregation math ([`Stats::from_samples`]) is exposed separately so it
//! has a fast, deterministic unit test independent of wall-clock timing.
//!
//! # Pooled inputs vs. [`measure_batched`]
//!
//! A caller that needs a *fresh, mutated* input per repetition (e.g. one
//! `Hint` to patch in place, since `patch_hint` mutates it) cannot reuse
//! one input across `reps` calls of [`measure`] the way a read-only
//! operation can. The tempting fix — build a `Vec` of `warmup+reps` inputs
//! ahead of time, `pop()` one per call — holds every input alive
//! *simultaneously*, so its peak memory is `(warmup+reps)` times one
//! input's size. For a small input that is harmless; for a large one (a
//! cloned `Hint`, `Database`, or `Client` at paper scale) it is not: this
//! crate's history includes a real paper-scale run where such a pool did
//! not fit in memory and the resulting swap I/O corrupted the very
//! measurement it was building. [`measure_batched`] is the fix: it calls
//! `setup` immediately before each timed `op`, so at most *one* input is
//! ever alive — at the cost of `setup`'s own cost varying per call, which
//! is exactly why it must run outside the timer. Any pooled measurement
//! whose input is large should use [`measure_batched`], never a
//! pre-built `Vec` pool.
//!
//! # Black-boxing contract
//!
//! Both functions wrap each call's return value in [`std::hint::black_box`]
//! themselves, so the compiler cannot prove the result is unused and elide
//! the call. Neither has visibility into what a closure's *inputs* are, so
//! the caller is responsible for passing already-`black_box`ed arguments
//! into the timed operation — every bench in this crate does.
//!
//! # Related files
//!
//! - `benches/t1_lwe_ops.rs` — the first consumer of [`measure`].
//! - `benches/t1_staleness_ops.rs` — the first consumer of
//!   [`measure_batched`] (`patch_ns_per_cell`/`service_patch_ns_per_cell`,
//!   each a `Hint` clone per repetition).

use std::hint::black_box;
use std::time::Instant;

/// Summary statistics of one operation's timed repetitions, in nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stats {
    /// Number of timed repetitions this summary was computed from (warm-up
    /// iterations are not included).
    pub reps: u32,
    /// The middle sample (or the mean of the two middle samples, for an
    /// even sample count) — the primary, outlier-robust figure this crate
    /// reports.
    pub median_ns: f64,
    /// Arithmetic mean of the samples.
    pub mean_ns: f64,
    /// Smallest sample.
    pub min_ns: f64,
    /// Largest sample.
    pub max_ns: f64,
    /// Population standard deviation of the samples.
    pub stddev_ns: f64,
}

impl Stats {
    /// Summarize raw nanosecond samples into [`Stats`]. Public (rather than
    /// reachable only through [`measure`]) so the aggregation math has a
    /// synthetic, fast unit test independent of real timing.
    ///
    /// # Constraints
    ///
    /// Panics if `samples` is empty — every caller in this crate runs at
    /// least one repetition.
    pub fn from_samples(samples: &[f64]) -> Self {
        assert!(!samples.is_empty(), "Stats::from_samples: no samples");
        let mut sorted = samples.to_vec();
        sorted.sort_by(|a, b| a.partial_cmp(b).expect("timing samples are finite"));
        let n = sorted.len();
        let min_ns = sorted[0];
        let max_ns = sorted[n - 1];
        let mean_ns = sorted.iter().sum::<f64>() / n as f64;
        let median_ns = if n.is_multiple_of(2) {
            (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
        } else {
            sorted[n / 2]
        };
        let variance = sorted.iter().map(|x| (x - mean_ns).powi(2)).sum::<f64>() / n as f64;
        let stddev_ns = variance.sqrt();
        Self {
            reps: n as u32,
            median_ns,
            mean_ns,
            min_ns,
            max_ns,
            stddev_ns,
        }
    }
}

/// Run `op` `warmup` times (discarded) then `reps` more times, timing each
/// of the latter with [`Instant`] and summarizing into [`Stats`]. Each
/// call's return value is [`black_box`]ed so it cannot be optimized away;
/// see the module docs for the inputs half of that contract.
///
/// # Constraints
///
/// `reps` must be at least 1 (see [`Stats::from_samples`]).
pub fn measure<T>(warmup: u32, reps: u32, mut op: impl FnMut() -> T) -> Stats {
    for _ in 0..warmup {
        black_box(op());
    }
    let mut samples = Vec::with_capacity(reps as usize);
    for _ in 0..reps {
        let t0 = Instant::now();
        let out = op();
        let dt = t0.elapsed();
        black_box(out);
        samples.push(dt.as_nanos() as f64);
    }
    Stats::from_samples(&samples)
}

/// Like [`measure`], but for an operation that needs a fresh input per
/// call rather than reusing one read-only value: `setup` builds that
/// input (untimed), then `op` consumes it (timed). Only one input is ever
/// alive at a time — never a `(warmup+reps)`-sized pool — which is the
/// whole reason this function exists (see the module docs).
///
/// # Constraints
///
/// `reps` must be at least 1 (see [`Stats::from_samples`]).
pub fn measure_batched<I, T>(
    warmup: u32,
    reps: u32,
    mut setup: impl FnMut() -> I,
    mut op: impl FnMut(I) -> T,
) -> Stats {
    for _ in 0..warmup {
        let input = setup();
        black_box(op(input));
    }
    let mut samples = Vec::with_capacity(reps as usize);
    for _ in 0..reps {
        let input = setup();
        let t0 = Instant::now();
        let out = op(input);
        let dt = t0.elapsed();
        black_box(out);
        samples.push(dt.as_nanos() as f64);
    }
    Stats::from_samples(&samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_samples_odd_length() {
        let s = Stats::from_samples(&[30.0, 10.0, 20.0]);
        assert_eq!(s.reps, 3);
        assert_eq!(s.min_ns, 10.0);
        assert_eq!(s.max_ns, 30.0);
        assert_eq!(s.median_ns, 20.0);
        assert_eq!(s.mean_ns, 20.0);
        assert!((s.stddev_ns - (200.0f64 / 3.0).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn from_samples_even_length_averages_middle_two() {
        let s = Stats::from_samples(&[10.0, 20.0, 30.0, 40.0]);
        assert_eq!(s.median_ns, 25.0);
        assert_eq!(s.mean_ns, 25.0);
        assert_eq!(s.min_ns, 10.0);
        assert_eq!(s.max_ns, 40.0);
    }

    #[test]
    fn from_samples_ignores_input_order() {
        let a = Stats::from_samples(&[5.0, 1.0, 3.0, 2.0, 4.0]);
        let b = Stats::from_samples(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(a, b);
    }

    #[test]
    #[should_panic(expected = "no samples")]
    fn from_samples_empty_panics() {
        Stats::from_samples(&[]);
    }

    /// `measure` runs exactly `warmup + reps` calls, and its `Stats.reps`
    /// reflects only the timed ones.
    #[test]
    fn measure_runs_warmup_then_reps() {
        let mut calls = 0u32;
        let stats = measure(3, 5, || {
            calls += 1;
            calls
        });
        assert_eq!(calls, 8);
        assert_eq!(stats.reps, 5);
        assert!(stats.min_ns >= 0.0);
    }

    #[test]
    fn measure_with_zero_warmup() {
        let mut calls = 0u32;
        let stats = measure(0, 4, || {
            calls += 1;
            calls
        });
        assert_eq!(calls, 4);
        assert_eq!(stats.reps, 4);
    }

    /// `measure_batched` calls `setup` and `op` exactly `warmup + reps`
    /// times each, in `setup`-then-`op` order, and `Stats.reps` reflects
    /// only the timed ones.
    #[test]
    fn measure_batched_runs_setup_then_op_warmup_then_reps_times() {
        use std::cell::Cell;
        let setup_calls = Cell::new(0u32);
        let op_calls = Cell::new(0u32);
        let stats = measure_batched(
            3,
            5,
            || {
                setup_calls.set(setup_calls.get() + 1);
                setup_calls.get()
            },
            |input| {
                op_calls.set(op_calls.get() + 1);
                // The input `setup` just produced is the one `op` receives
                // (never a stale or reused one from an earlier call).
                assert_eq!(input, setup_calls.get());
                input
            },
        );
        assert_eq!(setup_calls.get(), 8);
        assert_eq!(op_calls.get(), 8);
        assert_eq!(stats.reps, 5);
    }

    /// The whole point of `measure_batched`: `setup`'s own cost is excluded
    /// from the timed samples. `setup` sleeps far longer than `op` takes,
    /// so a measurement that (incorrectly) included `setup`'s cost would
    /// blow past this test's generous upper bound.
    #[test]
    fn measure_batched_excludes_setups_cost_from_the_timing() {
        let stats = measure_batched(
            1,
            3,
            || {
                std::thread::sleep(std::time::Duration::from_millis(20));
            },
            |()| (),
        );
        assert!(
            stats.max_ns < 5_000_000.0,
            "measure_batched timed setup's 20ms sleep: max_ns={}",
            stats.max_ns
        );
    }

    /// Only one input is ever alive at a time: a counter incremented by
    /// `setup` and decremented after `op` returns never exceeds 1, proving
    /// this is not a `(warmup+reps)`-sized pool held simultaneously.
    #[test]
    fn measure_batched_never_holds_more_than_one_input_alive() {
        use std::cell::Cell;
        let alive = Cell::new(0u32);
        let peak = Cell::new(0u32);
        let stats = measure_batched(
            2,
            4,
            || {
                alive.set(alive.get() + 1);
                peak.set(peak.get().max(alive.get()));
            },
            |()| {
                alive.set(alive.get() - 1);
            },
        );
        assert_eq!(peak.get(), 1, "more than one input was alive at once");
        assert_eq!(stats.reps, 4);
    }
}
