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
//! Proposition 4.6's bound. `qu`, `ans`, and `layout` are public and this
//! crate cannot otherwise guarantee they were derived from the same
//! deployment as `f` (e.g. a client that queried before a row-capacity
//! growth and finishes after one now has a `qu` shorter than the current
//! `layout`), so both functions check `qu`'s and `ans`'s lengths and every
//! `F` entry's `(record, cell)` against `layout` up front and return a
//! typed error rather than indexing out of bounds.
//!
//! # Complexity
//!
//! [`rewind`]: `Θ(|supp F|)` multiply-adds in `Z_q`, plus `O(|supp F|)` to
//! validate. [`rewind_restricted`]: `Θ(|supp F ∩ cols(i)|)` multiply-adds
//! plus, when `f` is indexed by the layout's `ℓ`
//! ([`Staleness::with_residue_classes`], which every [`crate::Client`]
//! does), a walk over only the records of residue `i mod ℓ`: `O(|supp F ∩
//! cols(i)|)` in total. (An `F` built with [`Staleness::new`] has one
//! class, so there it is `O(|supp F ∩ cols(i)|) + O(records(F))`, the cost
//! earlier versions of this module documented — S8 finding F-A3: a bench
//! that priced the column as "per changed cell" from the op count, rather
//! than from the total staleness `c`, silently mixed that scan in.) Both
//! variants return the same multiply-add count and write the same cells as
//! before; only the walk is shorter.
//!
//! # Related files
//!
//! - [`crate::staleness`] — `F`, the matrix being read.
//! - [`crate::replay::replay`] — the matching forward move, `Replay`.
//! - [`crate::client`] — `Client::finish` (client-side rewind, full or
//!   restricted) and `Client::query` (which decides which to use).
//! - [`crate::server`] — `Server::answer_rewound` (server-side rewind).

use crate::error::UipirError;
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
/// # Errors
///
/// [`UipirError::LengthMismatch`] if `qu.len() != layout.rows()` or
/// `ans.len() != layout.cols()` (e.g. a query issued before a
/// row-capacity growth, finished after one); [`UipirError::RecordIndexOutOfRange`] /
/// [`UipirError::CellIndexOutOfRange`] if `f` holds an entry outside
/// `layout`'s current bounds. Every length check runs before any write,
/// so a length-mismatch error leaves `ans` untouched; an out-of-range `F`
/// entry is only ever reached after the two length checks already
/// passed, but **`ans` may already have been partially updated by
/// entries processed before the offending one** — on error, `ans` must
/// be treated as corrupted and discarded, never reused.
pub fn rewind(
    layout: &Layout,
    qu: &[u32],
    f: &Staleness,
    ans: &mut [u32],
) -> Result<usize, UipirError> {
    let rows = layout.rows() as usize;
    let cols = layout.cols() as usize;
    let w = layout.record_cells();
    if qu.len() != rows {
        return Err(UipirError::LengthMismatch {
            what: "query",
            expected: rows,
            got: qu.len(),
        });
    }
    if ans.len() != cols {
        return Err(UipirError::LengthMismatch {
            what: "answer",
            expected: cols,
            got: ans.len(),
        });
    }
    let mut multiply_adds = 0usize;
    for (record, cells) in f.records() {
        if record >= layout.num_records() {
            return Err(UipirError::RecordIndexOutOfRange {
                index: record,
                bound: layout.num_records(),
            });
        }
        // Safe: `record < layout.num_records()` guarantees
        // `layout.row(record) < layout.rows() == qu.len()` (Layout's own
        // invariant, proved and tested in rrpir-lwe).
        let qu_row = qu[layout.row(record) as usize];
        // `col(record, κ) = (record mod ℓ)·w + κ`: the record's column base
        // is computed once here, not once per cell -- the per-cell `mod ℓ`
        // cost a full Rewind about 1.8x a restricted one for identical work.
        let col_base = layout.col(record, 0) as usize;
        for &(cell, delta) in cells {
            if cell >= w {
                return Err(UipirError::CellIndexOutOfRange {
                    index: cell,
                    bound: w,
                });
            }
            // Safe: `record < num_records` and `cell < record_cells`
            // guarantee `col_base + cell = layout.col(record, cell) <
            // layout.cols() == ans.len()`.
            let col = col_base + cell as usize;
            ans[col] = ans[col].wrapping_sub(qu_row.wrapping_mul(delta as u32));
            multiply_adds += 1;
        }
    }
    Ok(multiply_adds)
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
///
/// # Errors
///
/// Same as [`rewind`] (the length checks do not depend on `index`, so a
/// stale `qu`/`ans` is rejected identically); the same "`ans` may be
/// partially updated on error" caveat applies.
pub fn rewind_restricted(
    layout: &Layout,
    qu: &[u32],
    f: &Staleness,
    ans: &mut [u32],
    index: u32,
) -> Result<usize, UipirError> {
    let rows = layout.rows() as usize;
    let cols = layout.cols() as usize;
    let w = layout.record_cells();
    if qu.len() != rows {
        return Err(UipirError::LengthMismatch {
            what: "query",
            expected: rows,
            got: qu.len(),
        });
    }
    if ans.len() != cols {
        return Err(UipirError::LengthMismatch {
            what: "answer",
            expected: cols,
            got: ans.len(),
        });
    }
    let ell = layout.records_per_row();
    let residue = index % ell;
    let mut multiply_adds = 0usize;
    for (record, cells) in f.records_with_residue(ell, residue) {
        if record >= layout.num_records() {
            return Err(UipirError::RecordIndexOutOfRange {
                index: record,
                bound: layout.num_records(),
            });
        }
        let qu_row = qu[layout.row(record) as usize];
        let col_base = layout.col(record, 0) as usize;
        for &(cell, delta) in cells {
            if cell >= w {
                return Err(UipirError::CellIndexOutOfRange {
                    index: cell,
                    bound: w,
                });
            }
            let col = col_base + cell as usize;
            ans[col] = ans[col].wrapping_sub(qu_row.wrapping_mul(delta as u32));
            multiply_adds += 1;
        }
    }
    Ok(multiply_adds)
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
        let ops = rewind(&layout, &qu, &f, &mut ans).unwrap();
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
        let full_ops = rewind(&layout, &qu, &f, &mut full).unwrap();
        assert_eq!(full_ops, 5);

        let mut restricted = [1000u32, 2000, 3000, 4000];
        // index=0 -> residue 0 -> records 0 and 4 only (3 entries).
        let restricted_ops = rewind_restricted(&layout, &qu, &f, &mut restricted, 0).unwrap();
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

    /// Indexing `F` by residue class changes only how fast the restricted
    /// Rewind finds its entries: answers and counts are identical to a
    /// single-class `F` (which scans and filters), for every index.
    #[test]
    fn restricted_is_bit_identical_with_and_without_residue_classes() {
        let layout = Layout::new(12, 3, 3).unwrap(); // ell=3, w=3, rows=4, cols=9
        let b = TranscriptBounds {
            num_records: 12,
            record_cells: 3,
            plaintext_bits: 8,
        };
        let entries: Vec<CellDelta> = (0..12u32)
            .flat_map(|r| {
                (0..3u32)
                    .filter(move |c| (r + c) % 2 == 0)
                    .map(move |c| CellDelta {
                        record: r,
                        cell: c,
                        delta: (r * 5 + c) as i32 - 20,
                    })
            })
            .filter(|d| d.delta != 0)
            .collect();
        let t = Transcript::from_parts(1, entries);
        let mut flat = Staleness::new();
        let mut classed = Staleness::with_residue_classes(3);
        flat.apply(&t, &b).unwrap();
        classed.apply(&t, &b).unwrap();
        let qu = [3u32, 1_000_003, 77, 9_999];
        for index in 0..12 {
            let mut a = [11u32, 22, 33, 44, 55, 66, 77, 88, 99];
            let mut c = a;
            let ops_flat = rewind_restricted(&layout, &qu, &flat, &mut a, index).unwrap();
            let ops_classed = rewind_restricted(&layout, &qu, &classed, &mut c, index).unwrap();
            assert_eq!((ops_flat, a), (ops_classed, c), "index {index}");
            assert!(ops_flat > 0);
        }
    }

    #[test]
    fn rewind_rejects_wrong_query_length() {
        let layout = Layout::new(4, 3, 1).unwrap();
        let f = Staleness::new();
        let qu = [1u32, 2, 3]; // rows=4, so this is too short
        let mut ans = [0u32; 3];
        assert_eq!(
            rewind(&layout, &qu, &f, &mut ans),
            Err(UipirError::LengthMismatch {
                what: "query",
                expected: 4,
                got: 3
            })
        );
    }

    #[test]
    fn rewind_rejects_wrong_answer_length() {
        let layout = Layout::new(4, 3, 1).unwrap();
        let f = Staleness::new();
        let qu = [1u32, 2, 3, 4];
        let mut ans = [0u32; 2]; // cols=3, so this is too short
        assert_eq!(
            rewind(&layout, &qu, &f, &mut ans),
            Err(UipirError::LengthMismatch {
                what: "answer",
                expected: 3,
                got: 2
            })
        );
    }

    /// A staleness map built against a *larger* layout than the one
    /// `rewind` is now called with (e.g. a query issued before a
    /// row-capacity growth, then rewound against a shrunk-back-down test
    /// layout) is rejected with a typed error instead of panicking.
    #[test]
    fn rewind_rejects_f_entry_outside_current_layout() {
        let big_bounds = TranscriptBounds {
            num_records: 8,
            record_cells: 3,
            plaintext_bits: 8,
        };
        let mut f = Staleness::new();
        f.apply(
            &Transcript::from_parts(
                1,
                vec![CellDelta {
                    record: 6, // valid for the 8-record layout, not for the 4-record one below
                    cell: 0,
                    delta: 1,
                }],
            ),
            &big_bounds,
        )
        .unwrap();

        let small_layout = Layout::new(4, 3, 1).unwrap();
        let qu = [1u32, 2, 3, 4];
        let mut ans = [0u32; 3];
        assert_eq!(
            rewind(&small_layout, &qu, &f, &mut ans),
            Err(UipirError::RecordIndexOutOfRange { index: 6, bound: 4 })
        );

        let mut ans2 = [0u32; 3];
        assert_eq!(
            rewind_restricted(&small_layout, &qu, &f, &mut ans2, 0),
            Err(UipirError::RecordIndexOutOfRange { index: 6, bound: 4 })
        );
    }

    #[test]
    fn rewind_rejects_f_entry_with_cell_outside_current_layout() {
        let bounds9 = TranscriptBounds {
            num_records: 4,
            record_cells: 9,
            plaintext_bits: 8,
        };
        let mut f = Staleness::new();
        f.apply(
            &Transcript::from_parts(
                1,
                vec![CellDelta {
                    record: 0,
                    cell: 7, // valid for w=9, not for w=3 below
                    delta: 1,
                }],
            ),
            &bounds9,
        )
        .unwrap();

        let narrow_layout = Layout::new(4, 3, 1).unwrap();
        let qu = [1u32, 2, 3, 4];
        let mut ans = [0u32; 3];
        assert_eq!(
            rewind(&narrow_layout, &qu, &f, &mut ans),
            Err(UipirError::CellIndexOutOfRange { index: 7, bound: 3 })
        );
    }
}
