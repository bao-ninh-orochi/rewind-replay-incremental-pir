//! [`rewind`] / [`rewind_restricted`] — move an answer back to the pin
//! (paper §4, Lemma 4.1).
//!
//! # Purpose
//!
//! `Rewind(qu, F, ans') = ans' − qu·F`. Since `ans' = qu·D_cur` and
//! `F = D_cur − D_{t̄}`, linearity gives `ans = qu·D_{t̄}` exactly (Lemma
//! 4.1) — the answer [`rrpir_lwe::recover`] would have produced against
//! the *pinned* database, decodable with the hint `Setup` built and never
//! touched since. `qu` is public (no client secret appears in this
//! module's signatures — §4.5: "Rewind uses no client secret, so the
//! server can run it for the client"), so [`rewind`] is called both from
//! [`crate::client::Client::finish`] and from
//! [`crate::server::Server::answer_rewound`].
//!
//! [`rewind_restricted`] is the client-side optimisation of §4:
//! "`Recover` reads only `cols(i)`, \[so\] a client that runs Rewind itself
//! may skip the entries of `F` outside those columns." Column
//! `col(j,κ) = (j mod ℓ)·w+κ` depends on `j` only through `j mod ℓ`, so
//! restricting to `cols(i)` is exactly restricting to records `j ≡ i
//! (mod ℓ)` — any row, since every row contributes to `ans` independently
//! through its own `qu[row(j)]` weight.
//!
//! # Design / architecture
//!
//! Both functions iterate [`Staleness::records`], which visits only
//! nonzero entries, so the cost is exactly `|supp F|` (full) or the
//! subset of it with the matching residue (restricted) multiply-adds —
//! Proposition 4.6's bound. Neither validates its inputs: `qu`, `ans`,
//! and `layout` all come from already-validated internal state (a
//! [`Staleness`] only ever holds entries checked against the same
//! deployment's layout at accumulation time — [`crate::Staleness::apply`]),
//! so an out-of-range `row`/`col` here would be this crate's own bug, not
//! caller input; debug assertions catch it in tests without costing a
//! release-mode branch.
//!
//! # Complexity
//!
//! [`rewind`]: `Θ(|supp F|)` multiply-adds in `Z_q`. [`rewind_restricted`]:
//! `Θ(|supp F ∩ cols(i)|)`.
//!
//! # Related files
//!
//! - [`crate::staleness`] — `F`, the matrix being read.
//! - [`crate::replay::replay`] — the matching forward move, `Replay`.
//! - [`crate::client`] — `Client::finish` (client-side rewind, full or
//!   restricted) and `Client::query` (which decides which to use).
//! - [`crate::server`] — `Server::answer_rewound` (server-side rewind).

use crate::staleness::Staleness;
use rrpir_lwe::Layout;

/// `Rewind(qu, F, ans')` (paper Fig. 3, Lemma 4.1): subtract
/// `qu[row(j)]·F[j][κ]` from `ans[col(j,κ)]` for every nonzero `F[j][κ]`,
/// in place. Returns the number of multiply-adds performed
/// (Proposition 4.6: at most `|supp F|`).
///
/// # Arguments
///
/// - `layout` — the deployment's `ρ×ω` shape (for `row`/`col`).
/// - `qu` — the query vector, length `ρ`. Public: no client secret.
/// - `f` — the staleness matrix to rewind by.
/// - `ans` — the answer to correct in place, length `ω`.
///
/// # Constraints
///
/// Every `(record, cell)` in `f` must be within `layout`'s bounds (always
/// true for an `F` built by [`crate::Staleness::apply`] against this same
/// `layout`); debug-only indexing assertions catch a violation in tests.
pub fn rewind(layout: &Layout, qu: &[u32], f: &Staleness, ans: &mut [u32]) -> usize {
    debug_assert_eq!(
        qu.len(),
        layout.rows() as usize,
        "rewind: qu sized for layout"
    );
    debug_assert_eq!(
        ans.len(),
        layout.cols() as usize,
        "rewind: ans sized for layout"
    );
    let mut multiply_adds = 0usize;
    for (record, cells) in f.records() {
        let qu_row = qu[layout.row(record) as usize];
        for &(cell, delta) in cells {
            let col = layout.col(record, cell) as usize;
            ans[col] = ans[col].wrapping_sub(qu_row.wrapping_mul(delta as u32));
            multiply_adds += 1;
        }
    }
    multiply_adds
}

/// The restricted twin of [`rewind`]: touches only records `j ≡ index
/// (mod ℓ)`, i.e. exactly the entries of `F` that lie in `cols(index)` —
/// equal to [`rewind`] restricted to those columns (paper §4, tested by
/// `restricted_equals_full_on_record_cols`), and the only entries a
/// client decoding record `index` ever needs to have rewound.
///
/// # Arguments
///
/// Same as [`rewind`], plus `index` — the record about to be recovered.
pub fn rewind_restricted(
    layout: &Layout,
    qu: &[u32],
    f: &Staleness,
    ans: &mut [u32],
    index: u32,
) -> usize {
    debug_assert_eq!(
        qu.len(),
        layout.rows() as usize,
        "rewind: qu sized for layout"
    );
    debug_assert_eq!(
        ans.len(),
        layout.cols() as usize,
        "rewind: ans sized for layout"
    );
    let ell = layout.records_per_row();
    let residue = index % ell;
    let mut multiply_adds = 0usize;
    for (record, cells) in f.records() {
        if record % ell != residue {
            continue;
        }
        let qu_row = qu[layout.row(record) as usize];
        for &(cell, delta) in cells {
            let col = layout.col(record, cell) as usize;
            ans[col] = ans[col].wrapping_sub(qu_row.wrapping_mul(delta as u32));
            multiply_adds += 1;
        }
    }
    multiply_adds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Transcript, TranscriptBounds};
    use rrpir_lwe::CellDelta;

    fn bounds(num_records: u32, record_cells: u32) -> TranscriptBounds {
        TranscriptBounds {
            num_records,
            record_cells,
            plaintext_bits: 8,
        }
    }

    /// Direct hand-computed check of the formula, `ℓ=1` (Frodo shape): a
    /// single nonzero entry, `ans[col] -= qu[row]*delta` and nothing
    /// else moves.
    #[test]
    fn rewind_subtracts_exactly_the_named_cell() {
        let layout = Layout::new(4, 3, 1).unwrap(); // rows=4, cols=3, ell=1
        let mut f = Staleness::new();
        f.apply(
            &Transcript::from_parts(
                1,
                vec![CellDelta {
                    record: 2,
                    cell: 1,
                    delta: 7,
                }],
            ),
            &bounds(4, 3),
        )
        .unwrap();

        let qu = [10u32, 20, 30, 40];
        let mut ans = [100u32, 200, 300];
        let ops = rewind(&layout, &qu, &f, &mut ans);
        assert_eq!(ops, 1);
        // record 2 -> row 2, cell 1 -> col 1. ans[1] -= qu[2]*7 = 30*7=210.
        assert_eq!(ans, [100, 200u32.wrapping_sub(210), 300]);
    }

    /// `rewind_restricted` on `cols(index)` matches `rewind` restricted
    /// to the same columns (including two different-row records that
    /// share a residue and so write the *same* column), and leaves every
    /// column outside `cols(index)` untouched, unlike full `rewind`.
    #[test]
    fn restricted_matches_full_on_matching_residue_only() {
        let layout = Layout::new(6, 2, 2).unwrap(); // ell=2, w=2, cols=4, rows=3
        // cols(0) = {0,1} (residue 0), cols(1) = {2,3} (residue 1).
        let mut f = Staleness::new();
        f.apply(
            &Transcript::from_parts(
                1,
                vec![
                    CellDelta {
                        record: 0,
                        cell: 0,
                        delta: 3,
                    }, // residue 0, row 0 -> col 0
                    CellDelta {
                        record: 0,
                        cell: 1,
                        delta: 9,
                    }, // residue 0, row 0 -> col 1
                    CellDelta {
                        record: 1,
                        cell: 0,
                        delta: 5,
                    }, // residue 1, row 0 -> col 2
                    CellDelta {
                        record: 3,
                        cell: 1,
                        delta: 7,
                    }, // residue 1, row 1 -> col 3
                    CellDelta {
                        record: 4,
                        cell: 1,
                        delta: -2,
                    }, // residue 0, row 2 (different row!) -> col 1 too
                ],
            ),
            &bounds(6, 2),
        )
        .unwrap();

        let qu = [1u32, 2, 3]; // rows = 3
        let mut full = [1000u32, 2000, 3000, 4000];
        let full_ops = rewind(&layout, &qu, &f, &mut full);
        assert_eq!(full_ops, 5);

        let mut restricted = [1000u32, 2000, 3000, 4000];
        // index=0 -> residue 0 -> records 0 and 4 only (3 entries).
        let restricted_ops = rewind_restricted(&layout, &qu, &f, &mut restricted, 0);
        assert_eq!(restricted_ops, 3);
        assert_eq!(
            restricted[0..2],
            full[0..2],
            "cols(0) must match rewind exactly, including the cross-row overlap at col 1"
        );
        assert_eq!(restricted[2], 3000, "col 2 is outside cols(0): untouched");
        assert_eq!(restricted[3], 4000, "col 3 is outside cols(0): untouched");
        assert_ne!(restricted[2], full[2], "full rewind does touch col 2");
        assert_ne!(restricted[3], full[3], "full rewind does touch col 3");
    }
}
