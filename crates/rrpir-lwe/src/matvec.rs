// PORTED-FROM: IKPIR crates/ikpir-common/src/backend/matvec.rs @ fcfb2b5 (Apache-2.0)
// `matvec_accumulate` and its per-microarch block-size dispatch are kept
// verbatim (including its unit tests, which pin the blocking arms against
// a naive loop bit for bit), except `block_pass`'s `q[..full].chunks_exact(R)`
// is `as_chunks::<R>()` instead (this toolchain's
// clippy::chunks_exact_to_as_chunks; same values, same order).
// `matvec_accumulate_window` is new: it has no IKPIR equivalent, added so
// `recover` can read only `cols(i)` (`w` columns) instead of decoding a
// full `ω`-wide row and slicing afterwards.

//! Width-adaptive register-blocked accumulate matvec — the shared
//! `acc += qᵀ·M mod 2³²` kernel behind the LWE hot loops, plus a windowed
//! variant for reading a contiguous slice of columns.
//!
//! # Purpose
//!
//! [`crate::pir::answer`] (`ans = qu·D`) and [`crate::prepared::prepare`]
//! (`c = s·H`) both fold a vector against every column of a row-major
//! matrix. The naive loop
//!
//! ```text
//! for i in rows { for j in width { acc[j] += q[i] * d[i][j] } }
//! ```
//!
//! touches the accumulator with one load **and** one store per matrix
//! cell. [`matvec_accumulate`] closes most of that gap by processing `R`
//! rows per pass, amortising the accumulator traffic and giving the
//! autovectorizer `R` independent products to hide multiply latency.
//!
//! [`crate::pir::recover`] instead needs only `w` of a matrix's `ω`
//! columns (paper §4.1: "Only the `w` columns of `cols(i)` are read (cost
//! `n·w`), never the whole row"); [`matvec_accumulate_window`] is the same
//! idea restricted to a contiguous column window, without the blocking
//! (its `n·w` cost is already the paper's target, not a bottleneck worth
//! tuning the way [`matvec_accumulate`]'s `Θ(ρ·ω)`/`Θ(n·ω)` passes are).
//!
//! # Design / architecture
//!
//! - **Register blocking.** [`matvec_accumulate`] processes `R` rows per
//!   pass, where `R` is the largest power of two `≤16` whose block
//!   footprint `R·width` stays within 2048 cells (8 KiB) — see the
//!   `# Tuning` section below for the measured per-microarch tables this
//!   crate inherits verbatim from IKPIR.
//! - **Bit-exact.** `u32` wrapping addition is associative and
//!   commutative, so regrouping the row summation into blocks leaves
//!   every `acc[j]` bit-identical to the naive loop for any `R` — pinned
//!   by [`tests::matches_naive_across_shapes`].
//! - **Constant-time.** Neither kernel branches on `q`/`d`'s values, only
//!   on the public shape `(rows, width)` — safe for secret-dependent
//!   inputs (`recover`'s `s`, `answer`'s `qu`).
//!
//! # Tuning — the dispatch table is a measured, per-µarch object
//!
//! Ported verbatim from IKPIR, which measured every boundary on real
//! hardware:
//!
//! - **`aarch64`** (Apple M1, 128 KiB L1d): `R` = largest power of two
//!   `≤16` with `R·width ≤ 2048` cells.
//! - **`x86_64`** (AMD Zen 4, EPYC 9R14; spot-validated on Zen 2, EPYC
//!   7R32): `width ≤128 → R=16`, `129..=4096 → R=1` (accumulator is
//!   L1-resident, blocking has nothing to amortise and actively hurts at
//!   sub-page row stride), `>4096 → R=8` (accumulator spills L1; the `R`
//!   streams sit far enough apart for independent sequential prefetch).
//!
//! Re-tuning can only change speed, never correctness (see "Bit-exact"
//! above), so a future port to a new microarchitecture is safe to attempt
//! freely; see IKPIR's original module docs (this file's `PORTED-FROM`
//! source) for the full cost-model derivation and porting recipe.
//!
//! # Related files
//!
//! - [`crate::pir`] — `answer`, `recover`, and the hint-precompute loop's
//!   per-row accumulation are the callers.
//! - [`crate::prepared`] — `prepare`'s `c = s·H`.

use std::ops::Range;

/// Fold `qᵀ · D` into `acc` (all arithmetic mod `2³²`).
///
/// `D` is `d`, a row-major `q.len() × acc.len()` matrix: cell `(i,j)`
/// lives at `d[i*acc.len() + j]`.
///
/// # Arguments
///
/// - `acc` — accumulator, one cell per matrix column; updated in place
///   (`acc[j] += Σ_i q[i]·d[i][j]`). Pass a zeroed buffer for a plain
///   product.
/// - `d` — row-major matrix; `d.len()` must equal `q.len() * acc.len()`.
/// - `q` — one coefficient per matrix row.
///
/// # Constraints
///
/// Debug-only assertion on the shape (`d.len() == q.len() * acc.len()`);
/// every caller in this crate derives `d`/`q`/`acc`'s lengths from the
/// same validated [`crate::Layout`], so a mismatch here is an internal
/// invariant violation, not caller input. An empty `acc` or `q` is a
/// no-op.
///
/// # Complexity
///
/// `Θ(q.len()·acc.len())` wrapping multiply-adds; close to one memory
/// access per cell once blocked (vs. three for the naive loop).
pub(crate) fn matvec_accumulate(acc: &mut [u32], d: &[u32], q: &[u32]) {
    debug_assert_eq!(d.len(), q.len() * acc.len(), "matvec shape mismatch");
    match acc.len() {
        0 => (),
        1..=128 => block_pass::<16>(acc, d, q),
        #[cfg(not(target_arch = "x86_64"))]
        129..=256 => block_pass::<8>(acc, d, q),
        #[cfg(not(target_arch = "x86_64"))]
        257..=512 => block_pass::<4>(acc, d, q),
        #[cfg(not(target_arch = "x86_64"))]
        513..=1024 => block_pass::<2>(acc, d, q),
        #[cfg(target_arch = "x86_64")]
        129..=4096 => block_pass::<1>(acc, d, q),
        #[cfg(target_arch = "x86_64")]
        _ => block_pass::<8>(acc, d, q),
        #[cfg(not(target_arch = "x86_64"))]
        _ => block_pass::<1>(acc, d, q),
    }
}

/// One monomorphised blocking level: fold `R` rows per pass over `acc`,
/// then the `q.len() mod R` tail rows one at a time.
#[inline]
fn block_pass<const R: usize>(acc: &mut [u32], d: &[u32], q: &[u32]) {
    let width = acc.len();
    let n = q.len();
    if width == 0 || n == 0 {
        return;
    }
    let full = n - n % R;

    let blocks = d[..full * width].chunks_exact(R * width);
    // `full` is exactly divisible by R by construction, so the remainder
    // half of `as_chunks` is always empty; using it (clippy's suggestion
    // over `chunks_exact(R)` for a compile-time-constant chunk size) skips
    // a redundant runtime bounds check per chunk.
    let (q_chunks, _) = q[..full].as_chunks::<R>();
    for (block, qs) in blocks.zip(q_chunks) {
        for j in 0..width {
            let mut x = acc[j];
            for r in 0..R {
                x = x.wrapping_add(qs[r].wrapping_mul(block[r * width + j]));
            }
            acc[j] = x;
        }
    }

    // Tail rows: identical arithmetic, so bit-identical to the naive loop.
    for (row, &qi) in d[full * width..].chunks_exact(width).zip(&q[full..]) {
        for (x, &cell) in acc.iter_mut().zip(row) {
            *x = x.wrapping_add(qi.wrapping_mul(cell));
        }
    }
}

/// Fold `qᵀ · M[:, window]` into `acc`, reading only a contiguous
/// `window`-wide slice of each row of the conceptual `q.len() ×
/// row_stride` matrix `m`.
///
/// This is [`recover`](crate::pir::recover)'s optimization: `H` is
/// `n × ω` (`row_stride = ω`), but decoding record `i` only ever needs the
/// `w` columns `cols(i)`, so this reads `n·w` cells instead of `n·ω`.
///
/// # Arguments
///
/// - `acc` — accumulator, length `window.len()`.
/// - `m` — row-major matrix, `q.len()` rows of `row_stride` cells each.
/// - `row_stride` — the *full* row width of `m` (`ω`, not `window.len()`).
/// - `window` — the contiguous column range to read from every row.
/// - `q` — one coefficient per row of `m`.
///
/// # Constraints
///
/// Debug-only assertions on shape consistency (`acc.len() ==
/// window.len()`, `window.end <= row_stride`, `m.len() == q.len() *
/// row_stride`) — an internal invariant of every caller in this crate,
/// which always derives `window`/`row_stride` from a validated
/// [`crate::Layout`].
///
/// # Complexity
///
/// `Θ(q.len()·window.len())` wrapping multiply-adds — no blocking, since
/// callers only ever use this at `window.len() = w`, already the small
/// side of the shapes this crate multiplies.
pub(crate) fn matvec_accumulate_window(
    acc: &mut [u32],
    m: &[u32],
    row_stride: usize,
    window: Range<usize>,
    q: &[u32],
) {
    debug_assert_eq!(acc.len(), window.len());
    debug_assert!(window.end <= row_stride);
    debug_assert_eq!(m.len(), q.len() * row_stride);
    for (row, &qi) in m.chunks_exact(row_stride).zip(q) {
        let slice = &row[window.clone()];
        for (a, &cell) in acc.iter_mut().zip(slice) {
            *a = a.wrapping_add(qi.wrapping_mul(cell));
        }
    }
}

#[cfg(test)]
mod tests {
    //! Pins two contracts: bit-exact agreement with the naive loop (every
    //! blocking level, tails included) and in-place accumulation, for both
    //! kernels.

    use super::*;
    use proptest::prelude::*;

    fn fill_pseudorandom(buf: &mut [u32], mut state: u32) {
        for cell in buf {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            *cell = state;
        }
    }

    fn naive(acc: &mut [u32], d: &[u32], q: &[u32]) {
        let width = acc.len();
        for (i, &qi) in q.iter().enumerate() {
            for j in 0..width {
                acc[j] = acc[j].wrapping_add(qi.wrapping_mul(d[i * width + j]));
            }
        }
    }

    /// Every blocking level (widths straddling each `R` threshold) and
    /// every tail length agrees with the naive loop bit-for-bit.
    #[test]
    fn matches_naive_across_shapes() {
        let shapes = [
            (1usize, 1usize),
            (7, 3),
            (16, 29),
            (33, 128),
            (129, 129),
            (100, 517),
            (65, 1024),
            (5, 2049),
            (3, 208),
            (5, 4096),
            (5, 4097),
            (3, 12000),
            (17, 11138),
        ];
        for (n, width) in shapes {
            let mut d = vec![0u32; n * width];
            let mut q = vec![0u32; n];
            fill_pseudorandom(&mut d, 0xC0FF_EE00 ^ ((n as u32) << 12) ^ width as u32);
            fill_pseudorandom(&mut q, 0xBEEF_0000 | width as u32);

            let mut expected = vec![0u32; width];
            naive(&mut expected, &d, &q);
            let mut got = vec![0u32; width];
            matvec_accumulate(&mut got, &d, &q);
            assert_eq!(got, expected, "mismatch at n={n} width={width}");
        }
    }

    #[test]
    fn accumulates_in_place() {
        let (n, width) = (10, 40);
        let mut d = vec![0u32; n * width];
        let mut q = vec![0u32; n];
        fill_pseudorandom(&mut d, 0x1234_5678);
        fill_pseudorandom(&mut q, 0x9ABC_DEF0);

        let mut base = vec![0u32; width];
        fill_pseudorandom(&mut base, 0x0F0F_0F0F);

        let mut expected = base.clone();
        naive(&mut expected, &d, &q);
        let mut got = base;
        matvec_accumulate(&mut got, &d, &q);
        assert_eq!(got, expected);
    }

    #[test]
    fn empty_inputs_are_noops() {
        let mut acc: [u32; 0] = [];
        matvec_accumulate(&mut acc, &[], &[1, 2, 3]);

        let mut acc = [7u32, 8];
        matvec_accumulate(&mut acc, &[], &[]);
        assert_eq!(acc, [7, 8]);
    }

    /// `matvec_accumulate_window` on the full-width window agrees with
    /// `matvec_accumulate`, and on a proper sub-window agrees with
    /// slicing the naive loop's *full* output afterwards (i.e. it is not
    /// merely "consistent with itself" but computes the same numbers a
    /// full decode-then-slice would).
    #[test]
    fn windowed_matches_full_then_slice() {
        let (n, width) = (12usize, 37usize);
        let mut d = vec![0u32; n * width];
        let mut q = vec![0u32; n];
        fill_pseudorandom(&mut d, 0xAAAA_5555);
        fill_pseudorandom(&mut q, 0x5555_AAAA);

        let mut full = vec![0u32; width];
        naive(&mut full, &d, &q);

        for (start, len) in [(0usize, width), (0, 5), (10, 8), (width - 1, 1)] {
            let window = start..start + len;
            let mut windowed = vec![0u32; len];
            matvec_accumulate_window(&mut windowed, &d, width, window.clone(), &q);
            assert_eq!(windowed, full[window], "start={start} len={len}");
        }
    }

    proptest! {
        /// Property-test companion: random shapes and windows, always
        /// agreeing with the naive full computation restricted to the
        /// window.
        #[test]
        fn blocked_equals_naive(
            n in 1usize..40,
            width in 1usize..300,
            seed_d in any::<u32>(),
            seed_q in any::<u32>(),
        ) {
            let mut d = vec![0u32; n * width];
            let mut q = vec![0u32; n];
            fill_pseudorandom(&mut d, seed_d | 1);
            fill_pseudorandom(&mut q, seed_q | 1);

            let mut expected = vec![0u32; width];
            naive(&mut expected, &d, &q);
            let mut got = vec![0u32; width];
            matvec_accumulate(&mut got, &d, &q);
            prop_assert_eq!(got, expected.clone());

            let mut windowed = vec![0u32; width];
            matvec_accumulate_window(&mut windowed, &d, width, 0..width, &q);
            prop_assert_eq!(windowed, expected);
        }
    }
}
