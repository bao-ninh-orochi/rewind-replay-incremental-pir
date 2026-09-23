// PORTED-FROM: IKPIR crates/ikpir-common/src/backend/parallel.rs @ fcfb2b5 (Apache-2.0)
// Changed: the env-var knob is renamed IKPIR_SETUP_THREADS ->
// RRPIR_SETUP_THREADS; `setup_threads`'s nested `if let`s are collapsed into
// one let-chain (this toolchain's clippy::collapsible_if; same logic);
// otherwise verbatim (constants, fan-out helpers, and their tests).

//! Scoped-thread fan-out behind `setup_parallel` and
//! `expand_public_matrix_parallel`.
//!
//! # Purpose
//!
//! Two embarrassingly parallel setup kernels split across cores:
//!
//! - the hint precompute `H = A^T·D`, partitioned by **bands of `H`
//!   rows** (each band is a disjoint output region, so no reduction is
//!   ever needed), and
//! - the ChaCha20 expansion of the public matrix `A^T`, partitioned by
//!   **runs of output words** (each run re-seeks the same keystream).
//!
//! Both partitions are static and uniform — every task does the same
//! amount of work — so this module deliberately provides only a
//! fixed-partition scoped fan-out, not a work-stealing pool.
//!
//! # Design / architecture
//!
//! - **`std::thread::scope`, no dependency.** Tasks borrow the inputs and
//!   write into disjoint `&mut` sub-slices of the output, so the
//!   optimized path costs this crate zero new dependencies and no
//!   `Arc`/`Mutex` machinery.
//! - **Bit-exactness by construction.** A task owns a contiguous slice of
//!   the *output* and no two tasks touch the same cell, so every output
//!   cell accumulates the same terms in the same order as the
//!   single-threaded reference — this is what lets `setup_parallel` and
//!   `expand_public_matrix_parallel` promise bit-identical results
//!   (tested in `pir.rs`/`sampler.rs`).
//! - **Public shapes only.** Thread count and chunk length depend only on
//!   `(rows, lwe_dim, ω)` and the machine's core count — never on database
//!   contents or on any secret.
//! - **Reproducible thread count.** [`setup_threads`] reads
//!   `RRPIR_SETUP_THREADS` first, falling back to
//!   `std::thread::available_parallelism`. Setting it to `1` makes every
//!   optimized entry point degrade to the reference schedule.
//!
//! # Related files
//!
//! - `sampler` (crate-internal) — `sample_public_matrix_parallel`.
//! - [`crate::pir`] — `compute_hint_parallel`.

/// Environment variable overriding the optimized path's worker count.
///
/// Parsed as a `usize ≥ 1`, then clamped to [`MAX_SETUP_THREADS`];
/// anything else is ignored. `1` forces the sequential schedule everywhere
/// in the optimized path.
pub const SETUP_THREADS_ENV: &str = "RRPIR_SETUP_THREADS";

/// Upper bound on the optimized path's worker count.
///
/// The fan-out spawns one thread per chunk, and chunk count follows the
/// requested worker count, not the machine; without a ceiling, a mistyped
/// huge `RRPIR_SETUP_THREADS` would ask for an enormous number of chunks
/// and fail on thread exhaustion rather than on anything the caller could
/// diagnose. The value is far above any real core count, so it constrains
/// typos and nothing else.
pub const MAX_SETUP_THREADS: usize = 1024;

/// Minimum multiply-accumulate count worth fanning the hint precompute out
/// over. Below it, `compute_hint_parallel` runs the reference schedule —
/// thread spawn would dominate the arithmetic at unit-test shapes.
#[doc(hidden)]
pub const PAR_MIN_HINT_MACS: u64 = 1 << 20;

/// Minimum keystream length, in `u32` words, worth fanning the public
/// matrix expansion out over. Below it, `sample_public_matrix_parallel`
/// runs the reference schedule.
#[doc(hidden)]
pub const PAR_MIN_WORDS: usize = 1 << 18;

/// ChaCha20's refill-buffer size in `u32` words — the indivisible unit of
/// the keystream partition, so every worker's `set_word_pos` seek lands on
/// a buffer boundary.
pub(crate) const CHACHA_BUFFER_WORDS: usize = 64;

/// Worker count the optimized setup path fans out to.
///
/// `RRPIR_SETUP_THREADS` wins if it parses to a positive integer;
/// otherwise `std::thread::available_parallelism()`, itself falling back
/// to `1` on platforms that cannot report it.
pub fn setup_threads() -> usize {
    // PORTED-FROM note: collapsed from three nested `if let`s into one
    // let-chain (clippy::collapsible_if on this toolchain) — same logic.
    if let Ok(raw) = std::env::var(SETUP_THREADS_ENV)
        && let Ok(n) = raw.trim().parse::<usize>()
        && n >= 1
    {
        return n.min(MAX_SETUP_THREADS);
    }
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(MAX_SETUP_THREADS)
}

/// Chunk length that splits `total` elements into **at most** `parts`
/// contiguous chunks, each a whole multiple of `unit` elements.
///
/// # Arguments
///
/// - `total` — number of elements to partition.
/// - `unit` — indivisible group size (a hint row, a ChaCha block); the
///   returned length is always a multiple of it. Treated as `1` if zero.
/// - `parts` — desired chunk count (the worker count). Treated as `1` if
///   zero.
///
/// # Returns
///
/// The chunk length in elements, at least `unit`. The actual chunk count
/// is `total.div_ceil(len) ≤ parts`.
pub(crate) const fn balanced_chunk_len(total: usize, unit: usize, parts: usize) -> usize {
    let unit = if unit == 0 { 1 } else { unit };
    let parts = if parts == 0 { 1 } else { parts };
    total.div_ceil(parts).div_ceil(unit) * unit
}

/// Apply `f` to each `chunk_len`-sized contiguous chunk of `data`, one
/// scoped thread per chunk.
///
/// `f(offset, chunk)` receives the index of the chunk's first element
/// within `data`, so a task can recover its absolute position.
///
/// # Constraints
///
/// Chunks are disjoint, so `f` must not need to observe another chunk's
/// writes — every caller in this crate satisfies that by construction. A
/// single chunk (or `chunk_len == 0`) runs inline on the calling thread.
///
/// # Panics
///
/// Propagates a panic from any task after all tasks have been joined
/// (`std::thread::scope` semantics).
pub(crate) fn par_chunks_mut<T, F>(data: &mut [T], chunk_len: usize, f: F)
where
    T: Send,
    F: Fn(usize, &mut [T]) + Sync,
{
    if chunk_len == 0 || data.len() <= chunk_len {
        f(0, data);
        return;
    }
    std::thread::scope(|scope| {
        for (i, chunk) in data.chunks_mut(chunk_len).enumerate() {
            let f = &f;
            scope.spawn(move || f(i * chunk_len, chunk));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balanced_chunk_len_respects_unit_and_parts() {
        assert_eq!(balanced_chunk_len(1000, 7, 4), 252);
        assert_eq!(1000usize.div_ceil(252), 4);
        assert_eq!(balanced_chunk_len(10, 7, 64), 7);
        assert_eq!(balanced_chunk_len(10, 0, 0), 10);
        assert_eq!(balanced_chunk_len(0, 4, 8), 0);
    }

    #[test]
    fn par_chunks_mut_visits_every_element_with_absolute_offsets() {
        for chunk_len in [0usize, 1, 3, 7, 64, 1000] {
            let mut data = vec![0usize; 100];
            par_chunks_mut(&mut data, chunk_len, |offset, chunk| {
                for (i, cell) in chunk.iter_mut().enumerate() {
                    *cell = offset + i;
                }
            });
            assert_eq!(data, (0..100).collect::<Vec<_>>(), "chunk_len={chunk_len}");
        }
    }

    #[test]
    fn setup_threads_is_at_least_one() {
        assert!(setup_threads() >= 1);
    }
}
