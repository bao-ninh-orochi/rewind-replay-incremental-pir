//! [`measure`]/[`measure_batched`]/[`measure_sequential`] — calibrated,
//! warm-up-then-repeat timing, and [`Stats`], the summary every timed bench
//! in this crate reports for one operation.
//!
//! # Purpose
//!
//! Every bench binary needs the same discipline: run the operation a few
//! times to warm caches and branch predictors, discard those, then time
//! further calls and report `median_ns`/`mean_ns`/`min_ns`/`max_ns`/
//! `stddev_ns` (median is the primary, outlier-robust figure; the rest let a
//! reader judge stability). [`measure`] and [`measure_batched`] implement
//! exactly that, calibrated (see below); [`measure_sequential`] keeps the
//! older, uncalibrated exactly-`warmup+reps`-calls semantics for an
//! operation that cannot be timed any other way. The aggregation math
//! ([`Stats::from_samples`]) is exposed separately so it has a fast,
//! deterministic unit test independent of wall-clock timing.
//!
//! # Calibration (S8 finding F-A2)
//!
//! A single call timed with [`Instant`] is only as precise as the platform
//! timer's own resolution: Apple Silicon's `Instant` ticks every 41.67 ns
//! (a 24 MHz counter), so a sub-microsecond operation's "one sample" is
//! quantized to an exact multiple of that tick — including, for a fast
//! enough operation, a reported `0.0 ns`. A full paper-scale run of this
//! crate once produced exactly that: `replay_median_ns` and small-`c`
//! `rewind_*_median_ns` values that were exact tick multiples, some `0.0`.
//! [`MIN_SAMPLE_NS`] is the fix: [`measure`] and [`measure_batched`] each
//! find the smallest power-of-two batch size `k` (starting at `k = 1`,
//! doubling) whose back-to-back calls span at least [`MIN_SAMPLE_NS`], then
//! report `elapsed(k calls) / k` as one sample — at least 240 ticks per
//! sample, keeping quantization error under 0.42%. An operation that is
//! already at or above [`MIN_SAMPLE_NS`] on its own is measured exactly as
//! before: the first probe (`k = 1`) already clears the threshold, so no
//! batching happens. This is harmless on a nanosecond-resolution clock
//! (Linux): the calibration loop still runs, but stops at `k = 1` the
//! moment any real op takes at least 10 µs.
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
//! measurement it was building. [`measure_batched`] is the fix: it builds
//! at most one *batch* of fresh inputs at a time (see "Calibration" above),
//! capped at `MAX_POOL` regardless of how fast `op` is — at most one
//! input is ever alive when a call takes at least [`MIN_SAMPLE_NS`] on its
//! own (exactly the old, unpooled behavior), otherwise at most `MAX_POOL`.
//! Any pooled measurement whose input is large should rely on this cap
//! rather than a hand-built `Vec` pool of its own.
//!
//! # `measure_sequential`: when calibration cannot apply
//!
//! [`measure`]/[`measure_batched`] both assume `op` (and, for the latter,
//! `setup`) can be called an unbounded number of times — calibration may
//! call either far more than `warmup + reps` times before it ever takes a
//! sample. That assumption fails for an operation that consumes a specific,
//! pre-built *sequence* (e.g. one of `total` distinct pre-built batches,
//! each usable only once) or otherwise advances irreversible state one step
//! per call: calling it more times than the sequence has elements would
//! panic, or silently measure the wrong step. [`measure_sequential`] is for
//! exactly that case: it keeps the original, uncalibrated contract — exactly
//! `warmup + reps` calls, one timed sample per call — so it is only valid
//! for an operation already comfortably above the platform timer's
//! resolution (tens of microseconds or more), where quantization is not a
//! concern in the first place. `t4_incremental::time_batches` is the first
//! consumer (each pre-built batch is applied exactly once).
//!
//! # Black-boxing contract
//!
//! Every output [`measure`]/[`measure_batched`] collects during a timed
//! batch is held in a `Vec` and [`std::hint::black_box`]ed as a whole only
//! *after* the batch's elapsed time is captured, so the compiler cannot
//! prove any call's result is unused and elide it, and so that a `Drop`
//! impl on the output type is never charged to the timed region (today's
//! rule, kept: a result's drop is untimed) — the calibration batches this
//! entails also warm the allocator for that batch size before the reps
//! that are actually reported run. [`measure_sequential`] black-boxes each
//! individual output the same way, immediately after its own single-call
//! timer stops. None of the three has visibility into what a closure's
//! *inputs* are, or into a mutation a closure makes through a captured
//! `&mut` reference rather than its return value, so the caller remains
//! responsible for `black_box`ing those itself — every bench in this crate
//! does (e.g. a scratch buffer mutated in place by `rewind`/
//! `rewind_restricted`, whose own return value, a multiply-add count, does
//! not depend on the buffer's contents and so would not otherwise keep the
//! mutation from being optimized away).
//!
//! # Related files
//!
//! - `benches/t1_lwe_ops.rs` — the first consumer of [`measure`].
//! - `benches/t1_staleness_ops.rs` — the first consumer of
//!   [`measure_batched`] (`patch_ns_per_cell`/`service_patch_ns_per_cell`,
//!   each a `Hint` clone per repetition).
//! - `benches/t4_incremental.rs` — the first consumer of
//!   [`measure_sequential`] (`time_batches`, over pre-built batches).

use std::hint::black_box;
use std::time::Instant;

/// Minimum wall-clock span, in nanoseconds, one timed sample must cover
/// (S8 finding F-A2): at 41.67 ns per tick (Apple Silicon's 24 MHz
/// `Instant`), this is at least 240 ticks, keeping quantization error under
/// 0.42%. Harmless on a nanosecond-resolution clock (Linux): a real op at
/// or above this cost clears it on the first, unbatched probe.
pub const MIN_SAMPLE_NS: u64 = 10_000;

/// Upper bound on the batch size [`measure`]'s calibration will grow `k`
/// to before giving up and timing whatever batch it has. Even an operation
/// cheap enough to need this many back-to-back calls to reach
/// [`MIN_SAMPLE_NS`] still gets a real sample, rather than looping forever.
const MAX_ITERS: u32 = 1 << 16;

/// Upper bound on how many inputs [`measure_batched`] ever builds ahead of
/// one timed batch. Large enough that a genuinely sub-microsecond `op`
/// still gets calibrated into a real sample; small enough that even a
/// large input (a paper-scale `Hint` clone) pools only to a bounded, known
/// memory cost — never the unbounded `warmup+reps` this crate's history
/// already got burned by once (see the module docs).
const MAX_POOL: u32 = 16;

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

/// Time one batch of `k` back-to-back calls to `op`, holding every output
/// alive in a `Vec` pre-allocated to `k` so none of them drops until after
/// the timer stops (the black-boxing contract's drop-timing half — module
/// docs). Returns the whole batch's elapsed nanoseconds.
fn time_batch<T>(k: u32, op: &mut impl FnMut() -> T) -> u128 {
    let mut outputs = Vec::with_capacity(k as usize);
    let t0 = Instant::now();
    for _ in 0..k {
        outputs.push(op());
    }
    let dt = t0.elapsed();
    black_box(outputs);
    dt.as_nanos()
}

/// Grow `k` from 1, doubling, until one batch of `k` back-to-back calls to
/// `op` spans at least [`MIN_SAMPLE_NS`] or `k` reaches [`MAX_ITERS`] — an
/// op already at or above [`MIN_SAMPLE_NS`] on its own stops at `k = 1`
/// after that first probe, so a slow op is never batched.
fn calibrate<T>(op: &mut impl FnMut() -> T) -> u32 {
    let mut k: u32 = 1;
    loop {
        let elapsed_ns = time_batch(k, op);
        if elapsed_ns as u64 >= MIN_SAMPLE_NS || k >= MAX_ITERS {
            return k;
        }
        k = k.saturating_mul(2).min(MAX_ITERS);
    }
}

/// Run `op` `warmup` times (discarded), calibrate a batch size `k` (module
/// docs, "Calibration"), then take `reps` samples, each the elapsed time of
/// `k` back-to-back calls divided by `k`. Summarizes into [`Stats`].
///
/// # Contract
///
/// `op` must be *repeatable*: every call does the same work and consumes
/// nothing pre-built (no popping from a queue or a pre-built sequence, no
/// advancing state that changes what the *next* call does). Calibration
/// may call it any number of times at or above `warmup + reps`, so an `op`
/// that cannot tolerate that many calls must use [`measure_sequential`]
/// instead.
///
/// # Constraints
///
/// `reps` must be at least 1 (see [`Stats::from_samples`]).
pub fn measure<T>(warmup: u32, reps: u32, mut op: impl FnMut() -> T) -> Stats {
    for _ in 0..warmup {
        black_box(op());
    }
    let k = calibrate(&mut op);
    let mut samples = Vec::with_capacity(reps as usize);
    for _ in 0..reps {
        let elapsed_ns = time_batch(k, &mut op);
        samples.push(elapsed_ns as f64 / f64::from(k));
    }
    Stats::from_samples(&samples)
}

/// Like [`time_batch`], but for an operation that needs a fresh input per
/// call: build `k` inputs with `setup` (untimed, in call order), then time
/// consuming all `k` of them with `op`, in that same order, holding every
/// output alive until the timer stops. At most `k` inputs are ever alive
/// at once.
fn time_batch_pooled<I, T>(
    k: u32,
    setup: &mut impl FnMut() -> I,
    op: &mut impl FnMut(I) -> T,
) -> u128 {
    let mut inputs = Vec::with_capacity(k as usize);
    for _ in 0..k {
        inputs.push(setup());
    }
    let mut outputs = Vec::with_capacity(k as usize);
    let t0 = Instant::now();
    // `drain`, not `for input in inputs`: consuming the Vec by value would
    // free its (now empty) buffer when the loop ends, inside the timed
    // region; draining keeps that buffer alive until after `dt`.
    for input in inputs.drain(..) {
        outputs.push(op(input));
    }
    let dt = t0.elapsed();
    black_box(outputs);
    drop(inputs);
    dt.as_nanos()
}

/// Like [`calibrate`], capped at [`MAX_POOL`] rather than [`MAX_ITERS`]
/// (module docs, "Pooled inputs").
fn calibrate_batched<I, T>(setup: &mut impl FnMut() -> I, op: &mut impl FnMut(I) -> T) -> u32 {
    let mut k: u32 = 1;
    loop {
        let elapsed_ns = time_batch_pooled(k, setup, op);
        if elapsed_ns as u64 >= MIN_SAMPLE_NS || k >= MAX_POOL {
            return k;
        }
        k = k.saturating_mul(2).min(MAX_POOL);
    }
}

/// Like [`measure`], but for an operation that needs a fresh input per
/// call rather than reusing one read-only value: `setup` builds each input
/// (untimed), then `op` consumes it (timed). Calibrated exactly as
/// [`measure`] (module docs, "Calibration"), over a pool capped at
/// `MAX_POOL`: at most one input is ever alive when `op` takes at least
/// [`MIN_SAMPLE_NS`] on its own — the original, unpooled behavior this
/// function exists for (module docs, "Pooled inputs") — otherwise at most
/// `MAX_POOL`, never the unbounded `warmup+reps` a hand-built pool would
/// hold.
///
/// # Contract
///
/// `op` must be repeatable given a fresh input each time (as [`measure`]'s
/// own contract, but per-input rather than global). `setup` may be called
/// more than `warmup + reps` times.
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
    let k = calibrate_batched(&mut setup, &mut op);
    let mut samples = Vec::with_capacity(reps as usize);
    for _ in 0..reps {
        let elapsed_ns = time_batch_pooled(k, &mut setup, &mut op);
        samples.push(elapsed_ns as f64 / f64::from(k));
    }
    Stats::from_samples(&samples)
}

/// Run `op` `warmup` times (discarded) then exactly `reps` more times, one
/// per timed sample — no calibration, no batching (module docs,
/// "`measure_sequential`: when calibration cannot apply"). Each call's
/// return value is [`black_box`]ed so it cannot be optimized away; see the
/// module docs for the inputs half of that contract.
///
/// # Contract
///
/// Only valid for an operation already comfortably above the platform
/// timer's resolution (tens of microseconds or more): unlike [`measure`],
/// nothing here corrects for tick quantization. Use this instead of
/// [`measure`]/[`measure_batched`] when `op` consumes a pre-built sequence
/// or otherwise advances state irreversibly, so it cannot be called an
/// unbounded number of times to calibrate a batch size.
///
/// # Constraints
///
/// `reps` must be at least 1 (see [`Stats::from_samples`]).
pub fn measure_sequential<T>(warmup: u32, reps: u32, mut op: impl FnMut() -> T) -> Stats {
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

/// Evicts the data caches between timed operations by rewriting a buffer
/// larger than any last-level cache this crate runs on (64 MiB by
/// default, [`CacheEvictor::DEFAULT_BYTES`]; a C4D/Turin core's L3 slice is
/// 32 MB, an Apple M1's L2+SLC 20 MB). A bench calls [`CacheEvictor::evict`]
/// untimed, right before a timed call, when the real protocol would reach
/// that call with cold caches -- e.g. a client's `finish`, which in a real
/// deployment runs after its own `Query` has streamed the whole `ρ×n`
/// public matrix through the cache. Read-modify-write of every word, so
/// every line is both loaded and dirtied; the buffer is `black_box`ed so
/// the pass cannot be optimized away.
pub struct CacheEvictor {
    buf: Vec<u64>,
    pass: u64,
}

impl CacheEvictor {
    /// The default buffer size: 64 MiB.
    pub const DEFAULT_BYTES: usize = 64 << 20;

    /// A buffer of `bytes` (at least one word), zero-initialized.
    pub fn new(bytes: usize) -> Self {
        Self {
            buf: vec![0u64; (bytes / 8).max(1)],
            pass: 0,
        }
    }

    /// The buffer's size in bytes.
    pub fn bytes(&self) -> usize {
        self.buf.len() * 8
    }

    /// Rewrite every word of the buffer once.
    pub fn evict(&mut self) {
        self.pass = self.pass.wrapping_add(1);
        let pass = self.pass;
        for word in self.buf.iter_mut() {
            *word = word.wrapping_add(pass);
        }
        black_box(&self.buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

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

    // -- measure: calibration -------------------------------------------

    /// A fast (~ns) op is calibrated into a batch and called far more than
    /// `warmup + reps` times, yet `Stats.reps` still reflects only the
    /// `reps` samples actually reported.
    #[test]
    fn measure_calibrates_a_fast_op_into_a_batch() {
        let mut calls = 0u32;
        let stats = measure(3, 5, || {
            calls += 1;
            calls
        });
        assert!(
            calls > 3 + 5,
            "a near-zero-cost op should be batched well beyond warmup+reps: calls={calls}"
        );
        assert_eq!(stats.reps, 5);
    }

    /// A slow op (already at or above `MIN_SAMPLE_NS` on its own) is never
    /// batched: exactly one calibration probe (`k = 1`), then exactly
    /// `reps` more single calls, on top of `warmup` untimed ones.
    #[test]
    fn measure_does_not_batch_a_slow_op() {
        let mut calls = 0u32;
        let stats = measure(2, 3, || {
            calls += 1;
            std::thread::sleep(std::time::Duration::from_millis(1));
        });
        assert_eq!(
            calls,
            2 + 1 + 3,
            "expected warmup + one calibration probe + reps"
        );
        assert_eq!(stats.reps, 3);
    }

    /// Every output `measure` produces is eventually dropped (no leak via
    /// the batching `Vec`), and — using a counter of calls not yet
    /// dropped — a batch of more than one call really does hold its
    /// earlier outputs alive until the whole batch's timer stops, rather
    /// than dropping each one as it is produced.
    #[test]
    fn measure_holds_a_batchs_outputs_alive_until_the_batch_ends() {
        struct Tracked<'a>(&'a Cell<u32>);
        impl<'a> Drop for Tracked<'a> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        let calls = Cell::new(0u32);
        let dropped = Cell::new(0u32);
        let max_outstanding = Cell::new(0u32);
        let stats = measure(1, 3, || {
            calls.set(calls.get() + 1);
            max_outstanding.set(max_outstanding.get().max(calls.get() - dropped.get()));
            Tracked(&dropped)
        });
        assert_eq!(
            dropped.get(),
            calls.get(),
            "every output must eventually be dropped"
        );
        assert!(
            max_outstanding.get() > 1,
            "a near-zero-cost op should calibrate k > 1, holding more than one output alive \
             at once within a batch: max_outstanding={}",
            max_outstanding.get()
        );
        assert_eq!(stats.reps, 3);
    }

    // -- measure_batched ---------------------------------------------------

    /// `setup` and `op` are called the same number of times, each `op`
    /// call consuming the input its own `setup` call produced, in FIFO
    /// order — never a stale or reused input — even once batching pools
    /// more than one input ahead of a timed batch.
    #[test]
    fn measure_batched_feeds_each_op_the_input_its_own_setup_call_produced() {
        let next_input = Cell::new(0u32);
        let next_expected = Cell::new(0u32);
        let stats = measure_batched(
            2,
            3,
            || {
                next_input.set(next_input.get() + 1);
                next_input.get()
            },
            |input| {
                next_expected.set(next_expected.get() + 1);
                assert_eq!(
                    input,
                    next_expected.get(),
                    "op received an input out of FIFO order"
                );
                input
            },
        );
        assert_eq!(
            next_input.get(),
            next_expected.get(),
            "every setup output must be consumed exactly once"
        );
        assert_eq!(stats.reps, 3);
    }

    /// The whole point of `measure_batched`: `setup`'s own cost is excluded
    /// from the timed samples, even once its cost (here, a short sleep) is
    /// paid up to `MAX_POOL` times per batch.
    #[test]
    fn measure_batched_excludes_setups_cost_from_the_timing() {
        let stats = measure_batched(
            1,
            3,
            || {
                std::thread::sleep(std::time::Duration::from_millis(5));
            },
            |()| (),
        );
        assert!(
            stats.max_ns < 5_000_000.0,
            "measure_batched timed setup's sleep: max_ns={}",
            stats.max_ns
        );
    }

    /// A near-zero-cost op pools inputs up to `MAX_POOL`, never past it.
    #[test]
    fn measure_batched_never_holds_more_than_max_pool_inputs_alive() {
        let alive = Cell::new(0u32);
        let peak = Cell::new(0u32);
        let stats = measure_batched(
            1,
            3,
            || {
                alive.set(alive.get() + 1);
                peak.set(peak.get().max(alive.get()));
            },
            |()| {
                alive.set(alive.get() - 1);
            },
        );
        assert_eq!(
            peak.get(),
            MAX_POOL,
            "a near-zero-cost op should calibrate k up to the MAX_POOL cap"
        );
        assert_eq!(stats.reps, 3);
    }

    /// A slow op (>= `MIN_SAMPLE_NS` on its own) never pools more than one
    /// input at a time — the original, unpooled behavior for anything
    /// above the calibration threshold.
    #[test]
    fn measure_batched_holds_exactly_one_input_alive_for_a_slow_op() {
        let alive = Cell::new(0u32);
        let peak = Cell::new(0u32);
        let stats = measure_batched(
            1,
            2,
            || {
                alive.set(alive.get() + 1);
                peak.set(peak.get().max(alive.get()));
            },
            |()| {
                std::thread::sleep(std::time::Duration::from_millis(1));
                alive.set(alive.get() - 1);
            },
        );
        assert_eq!(
            peak.get(),
            1,
            "a slow op must never pool more than one input"
        );
        assert_eq!(stats.reps, 2);
    }

    // -- measure_sequential --------------------------------------------------
    // The old `measure`'s exact-count tests move here: `measure_sequential`
    // keeps that original, uncalibrated contract verbatim.

    /// `measure_sequential` runs exactly `warmup + reps` calls, and its
    /// `Stats.reps` reflects only the timed ones.
    #[test]
    fn measure_sequential_runs_warmup_then_reps() {
        let mut calls = 0u32;
        let stats = measure_sequential(3, 5, || {
            calls += 1;
            calls
        });
        assert_eq!(calls, 8);
        assert_eq!(stats.reps, 5);
        assert!(stats.min_ns >= 0.0);
    }

    #[test]
    fn measure_sequential_with_zero_warmup() {
        let mut calls = 0u32;
        let stats = measure_sequential(0, 4, || {
            calls += 1;
            calls
        });
        assert_eq!(calls, 4);
        assert_eq!(stats.reps, 4);
    }

    #[test]
    fn cache_evictor_rewrites_every_word() {
        let mut ev = CacheEvictor::new(4096);
        assert_eq!(ev.bytes(), 4096);
        ev.evict();
        ev.evict();
        assert!(ev.buf.iter().all(|&w| w == 3), "two passes add 1 then 2");
        assert_eq!(CacheEvictor::new(0).bytes(), 8, "at least one word");
    }
}
