//! [`measure`] — warm-up-then-repeat timing, and [`Stats`], the summary
//! every timed bench in this crate reports for one operation.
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
//! # Black-boxing contract
//!
//! [`measure`] wraps each call's return value in [`std::hint::black_box`]
//! itself, so the compiler cannot prove the result is unused and elide the
//! call. It has no visibility into what a closure's *inputs* are, so the
//! caller is responsible for passing already-`black_box`ed arguments into
//! the timed operation — every bench in this crate does.
//!
//! # Related files
//!
//! - `benches/t1_lwe_ops.rs` — the first consumer.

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
}
