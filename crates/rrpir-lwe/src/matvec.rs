// PORTED-FROM: IKPIR crates/ikpir-common/src/backend/matvec.rs @ fcfb2b5 (Apache-2.0)
// `matvec_accumulate` and its per-microarch block-size dispatch are kept
// verbatim (including its unit tests, which pin the blocking arms against
// a naive loop bit for bit), except: `block_pass`'s `q[..full].chunks_exact(R)`
// is `as_chunks::<R>()` instead (this toolchain's
// clippy::chunks_exact_to_as_chunks; same values, same order); and
// `block_pass` is pinned `#[inline(never)]` here, where IKPIR leaves it
// plain `#[inline]` (S10 -- see that attribute's own comment for why).
// `column_dot_accumulate` is new: it has no IKPIR equivalent. It replaces
// this file's earlier `matvec_accumulate_window` (S9, hint column-major):
// once `Hint` stores `H` as `ω` contiguous `n`-entry columns instead of `n`
// contiguous `ω`-entry rows, a column *window* is already a contiguous
// sub-range, so there is nothing left to "window" -- `recover` and
// `prepare` both just fold `q` against a run of whole columns.

//! Width-adaptive register-blocked accumulate matvec for row-major `D`,
//! plus a plain dot-product accumulate for column-major `H`.
//!
//! # Purpose
//!
//! [`crate::pir::answer`] (`ans = qu·D`) folds a vector against every
//! column of the row-major database `D`. The naive loop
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
//! [`crate::pir::Hint`] is the transposed shape: column-major, `ω`
//! contiguous `n`-entry columns (S9). [`crate::pir::recover`] reads a
//! contiguous run of `w` of them (paper §4.1: "only the `w` columns of
//! `cols(i)` are read, cost `n·w`, never a whole row") and
//! [`crate::prepared::prepare`] (`c = s·H`) reads all `ω`; either way each
//! column is already its own contiguous vector, so [`column_dot_accumulate`]
//! needs no blocking — it is one plain dot product per column, the thing
//! `matvec_accumulate`'s blocking exists to *approximate* over a row-major
//! matrix, done exactly.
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
//! - **Inlining is pinned, not left to LLVM.** `block_pass` is
//!   `#[inline(never)]`, not plain `#[inline]`, because in this crate's
//!   call graph the plain hint let the inliner pick a ~5× slower codegen
//!   at FrodoPIR's ω on aarch64 (11 GB/s vs. 57 GB/s) — see the attribute
//!   itself for the measurement.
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
//! - [`crate::pir`] — `answer` (row-major `D`, via [`matvec_accumulate`])
//!   and `recover` (column-major `H`, via [`column_dot_accumulate`]).
//! - [`crate::prepared`] — `prepare`'s `c = s·H`, also via
//!   [`column_dot_accumulate`].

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
//
// Pinned to `#[inline(never)]`; IKPIR's original is plain `#[inline]`. Left
// to LLVM, that hint is only a suggestion, and in this crate's call graph
// the inliner's choice cost ~5x throughput on the `513..=1024 =>
// block_pass::<2>` arm on aarch64 (FrodoPIR's ω): 11 GB/s inlined vs.
// 57 GB/s not, measured on the same `db.cells()`/`qu` slices. `never`, not
// `always`: both restore 57 GB/s here, but `never` compiles each `R`
// monomorphisation on its own, with `noalias` on its own slice parameters,
// independent of whichever caller would otherwise decide to fold it in --
// and `matvec_accumulate` calls `block_pass` once per `answer`, so the
// call itself is free to keep.
#[inline(never)]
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

/// Fold a column-major matrix's columns against `q`: `acc[j] += <q,
/// column_j>` for every column `j`, where `data` holds `acc.len()`
/// contiguous columns of `q.len()` entries each.
///
/// This is [`recover`](crate::pir::recover)'s and
/// [`prepare`](crate::prepared::prepare)'s kernel against [`crate::pir::Hint`]
/// (`H` stored column-major, S9): `recover` passes a sub-slice of
/// [`Hint::as_slice`](crate::pir::Hint::as_slice) covering the `w` columns
/// `cols(i)` (a column *window* is itself a contiguous run of columns, so
/// no separate windowed variant is needed — just a shorter `data`);
/// `prepare` passes the whole hint, all `ω` columns.
///
/// # Arguments
///
/// - `acc` — accumulator, one cell per column; updated in place. Pass a
///   zeroed buffer for a plain dot product per column.
/// - `data` — column-major matrix; `data.len()` must equal `acc.len() *
///   q.len()`.
/// - `q` — one coefficient per row (the length of one column).
///
/// # Constraints
///
/// Debug-only assertion on the shape (`data.len() == acc.len() *
/// q.len()`); every caller in this crate derives these lengths from the
/// same validated [`crate::Layout`]/[`crate::pir::Hint`], so a mismatch
/// here is an internal invariant violation, not caller input. An empty `q`
/// is a no-op (guarded explicitly: `chunks_exact` would otherwise panic on
/// a zero chunk size, even over an empty `data`).
///
/// # Complexity
///
/// `Θ(acc.len()·q.len())` wrapping multiply-adds — no blocking: unlike
/// [`matvec_accumulate`]'s row-major `D`, where the accumulator is
/// revisited once per row (so amortising its traffic is the whole point),
/// here every column is already a complete, contiguous dot product with
/// its own scalar accumulator, so there is no traffic left to amortise.
pub(crate) fn column_dot_accumulate(acc: &mut [u32], data: &[u32], q: &[u32]) {
    debug_assert_eq!(data.len(), acc.len() * q.len());
    if q.is_empty() {
        return;
    }
    for (out, column) in acc.iter_mut().zip(data.chunks_exact(q.len())) {
        let mut sum = *out;
        for (&qi, &cell) in q.iter().zip(column) {
            sum = sum.wrapping_add(qi.wrapping_mul(cell));
        }
        *out = sum;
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

    proptest! {
        /// Property-test companion: random shapes, always agreeing with
        /// the naive full computation.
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
            prop_assert_eq!(got, expected);
        }
    }

    /// Reference for [`column_dot_accumulate`]: the same fold, written as a
    /// plain nested loop with no chunking, so the two can diverge only on
    /// a chunking bug (off-by-one, wrong stride), not on the arithmetic.
    fn naive_column_dot(acc: &mut [u32], data: &[u32], q: &[u32]) {
        let n = q.len();
        if n == 0 {
            return;
        }
        for j in 0..acc.len() {
            for k in 0..n {
                acc[j] = acc[j].wrapping_add(q[k].wrapping_mul(data[j * n + k]));
            }
        }
    }

    /// Every shape (including `n=1` and widths that do not divide evenly
    /// into any particular block size — column-dot has no blocking to
    /// straddle, but the chunking itself still has an edge at the last
    /// column) agrees with [`naive_column_dot`] bit for bit.
    #[test]
    fn column_dot_accumulate_matches_naive_across_shapes() {
        let shapes = [
            (1usize, 1usize),
            (1, 7),
            (7, 1),
            (3, 5),
            (16, 29),
            (129, 3),
            (5, 2049),
            (17, 11),
        ];
        for (n, cols) in shapes {
            let mut data = vec![0u32; n * cols];
            let mut q = vec![0u32; n];
            fill_pseudorandom(&mut data, 0x5EED_0000 ^ ((n as u32) << 12) ^ cols as u32);
            fill_pseudorandom(&mut q, 0xC0DE_0000 | n as u32);

            let mut expected = vec![0u32; cols];
            naive_column_dot(&mut expected, &data, &q);
            let mut got = vec![0u32; cols];
            column_dot_accumulate(&mut got, &data, &q);
            assert_eq!(got, expected, "mismatch at n={n} cols={cols}");
        }
    }

    #[test]
    fn column_dot_accumulate_accumulates_in_place() {
        let (n, cols) = (10usize, 6usize);
        let mut data = vec![0u32; n * cols];
        let mut q = vec![0u32; n];
        fill_pseudorandom(&mut data, 0x2468_ACE0);
        fill_pseudorandom(&mut q, 0x1357_9BDF);

        let mut base = vec![0u32; cols];
        fill_pseudorandom(&mut base, 0xF0F0_0F0F);

        let mut expected = base.clone();
        naive_column_dot(&mut expected, &data, &q);
        let mut got = base;
        column_dot_accumulate(&mut got, &data, &q);
        assert_eq!(got, expected);
    }

    #[test]
    fn column_dot_accumulate_empty_q_is_noop() {
        let mut acc = [3u32, 4, 5];
        column_dot_accumulate(&mut acc, &[], &[]);
        assert_eq!(acc, [3, 4, 5]);
    }

    /// A column *window* (S9's replacement for the old windowed matvec) is
    /// just a contiguous sub-range of columns: calling
    /// `column_dot_accumulate` on `data[start*n..end*n]` must agree with
    /// slicing the full computation's output afterwards.
    #[test]
    fn column_dot_accumulate_on_a_column_range_matches_full_then_slice() {
        let (n, cols) = (9usize, 20usize);
        let mut data = vec![0u32; n * cols];
        let mut q = vec![0u32; n];
        fill_pseudorandom(&mut data, 0xAAAA_5555);
        fill_pseudorandom(&mut q, 0x5555_AAAA);

        let mut full = vec![0u32; cols];
        naive_column_dot(&mut full, &data, &q);

        for (start, len) in [(0usize, cols), (0, 5), (10, 8), (cols - 1, 1)] {
            let mut windowed = vec![0u32; len];
            column_dot_accumulate(&mut windowed, &data[start * n..(start + len) * n], &q);
            assert_eq!(
                windowed,
                full[start..start + len],
                "start={start} len={len}"
            );
        }
    }

    proptest! {
        /// Property-test companion to `column_dot_accumulate_matches_naive_across_shapes`.
        #[test]
        fn column_dot_accumulate_equals_naive(
            n in 1usize..40,
            cols in 1usize..300,
            seed_d in any::<u32>(),
            seed_q in any::<u32>(),
        ) {
            let mut data = vec![0u32; n * cols];
            let mut q = vec![0u32; n];
            fill_pseudorandom(&mut data, seed_d | 1);
            fill_pseudorandom(&mut q, seed_q | 1);

            let mut expected = vec![0u32; cols];
            naive_column_dot(&mut expected, &data, &q);
            let mut got = vec![0u32; cols];
            column_dot_accumulate(&mut got, &data, &q);
            prop_assert_eq!(got, expected);
        }
    }
}
