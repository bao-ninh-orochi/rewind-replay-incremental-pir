// PREVIOUSLY PORTED-FROM: IKPIR crates/ikpir-common/src/backend/patch.rs @
// fcfb2b5 (Apache-2.0). `TouchedRuns`, the row-major run-coalescing kernel
// adapted from it, is removed by S9 (hint column-major): its only purpose
// was to fake column contiguity over a row-major `H` by inverting the
// loops and coalescing touched columns into runs; a column-major `H`
// already has that contiguity, so patching is now a plain sort-merge-axpy
// with no relation to IKPIR's kernel. `CellDelta` and the
// validate-before-apply structure were always this crate's own. See
// `NOTICE`.

//! `patch_hint` — the entry-level hint patch, Eq. (2), the incremental
//! baseline the paper's Rewind is measured against.
//!
//! # Purpose
//!
//! Paper §4.1, Eq. (2): a change of `γ` to record `j`, cell `κ` moves hint
//! column `x = col(j,κ)` by `γ` times column `row(j)` of `A`:
//! `H[:,x] += γ·A[:,row(j)]`. Applied per-cell (as opposed to densifying a
//! whole row's edits and refreshing every column — the row-level patch of
//! SimplePIR), this costs `n` multiply-adds per changed cell,
//! independent of `ω` — the "entry-level" sharpening of iSimplePIR, and
//! the strongest fair baseline the paper compares Rewind against.
//!
//! # Design / architecture
//!
//! `H` is stored column-major ([`crate::pir::Hint`], S9), so `H[:,x]` —
//! the one column Eq. (2) updates per changed cell — is already a
//! contiguous `n`-entry slice: executing the formula literally, one delta
//! at a time, is now exactly the cache-friendly access pattern. (This used
//! to be the *slow* order — consecutive `k` for one column were `ω`
//! apart in the old row-major `H` — which is what the now-removed
//! `TouchedRuns` kernel existed to work around, by inverting the loops and
//! coalescing touched columns into contiguous runs; see this file's
//! header.)
//!
//! `patch_hint` validates every delta's `record`/`cell` *before* applying
//! any of them (server validates the whole batch atomically — ONR-005),
//! maps each surviving delta to `(col, row, γ)`, and sorts by `(col,
//! row)`. Sorting by column first (not row first) keeps one `H^T` column
//! hot across consecutive deltas that share it, even when they come from
//! *different* rows — several records share a row when `ℓ>1`, but several
//! different rows can also share a column, when their `(record mod
//! ℓ)·w+κ` coincide. The sort also brings duplicates of one `(record,
//! cell)` — equivalently, one exact `(row, col)` pair — together, so they
//! merge by wrapping sum (the same folding `TouchedRuns` used to do per
//! row, now flat over the whole batch, dropping merged sums of zero).
//! Each surviving group then applies one contiguous axpy `H^T[col][:] +=
//! γ·A^T[row][:]`.
//!
//! # Complexity
//!
//! `O(deltas.len()·log(deltas.len()))` to sort, plus `Θ(distinct
//! (row,col) groups · n)` to apply — `Θ(n)` per changed cell, matching
//! the paper's Eq. (2) cost.
//!
//! # Related files
//!
//! - [`crate::pir`] — `Hint`, `PublicMatrix`, `PublicParams`.
//! - [`crate::prepared::repair_prepared`] — keeps a queued prepared pair's
//!   cached decode material in step with the same deltas.

use crate::error::LweError;
use crate::pir::{Hint, PublicMatrix, PublicParams};
use crate::scheme::LweScheme;

/// One record's changed cell: `(j, κ, γ)` in the paper's notation.
///
/// `delta` is a *signed* change over `ℤ` (Remark 4.2: the staleness `F` is
/// tracked over `ℤ`, never reduced mod `p`, elsewhere in this workspace);
/// here it only ever needs to be mapped into `Z_q` (`delta as u32`, exact
/// two's-complement reduction mod `2^32`), which is what patching the hint
/// does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellDelta {
    /// The changed record, `j`.
    pub record: u32,
    /// The changed cell within the record, `κ`.
    pub cell: u32,
    /// The signed net change, `γ`.
    pub delta: i32,
}

/// Apply `deltas` to `hint` in place: `H[:,col(j,κ)] += γ·A[:,row(j)]` for
/// every `(j,κ,γ)` in `deltas` (paper Eq. (2)).
///
/// Every delta is validated *before* any is applied, so a rejected batch
/// leaves `hint` untouched.
///
/// # Errors
///
/// [`LweError::IndexOutOfRange`] if any `delta.record >=
/// params.layout().num_records()` or `delta.cell >=
/// params.layout().record_cells()`.
///
/// # Complexity
///
/// See the module docs.
pub fn patch_hint<S: LweScheme>(
    params: &PublicParams<S>,
    a: &PublicMatrix,
    hint: &mut Hint,
    deltas: &[CellDelta],
) -> Result<(), LweError> {
    let num_records = params.layout().num_records();
    let record_cells = params.layout().record_cells();
    for d in deltas {
        if d.record >= num_records {
            return Err(LweError::IndexOutOfRange {
                what: "record",
                index: d.record,
                bound: num_records,
            });
        }
        if d.cell >= record_cells {
            return Err(LweError::IndexOutOfRange {
                what: "cell",
                index: d.cell,
                bound: record_cells,
            });
        }
    }

    // (col, row, γ), sorted by (col, row): duplicates of one (record,
    // cell) -- equivalently, one exact (row, col) pair -- become adjacent,
    // and consecutive deltas sharing a column keep `H^T[col]` hot even
    // when they come from different rows (module docs).
    let mut mapped: Vec<(u32, u32, i32)> = deltas
        .iter()
        .map(|d| {
            (
                params.layout().col(d.record, d.cell),
                params.layout().row(d.record),
                d.delta,
            )
        })
        .collect();
    mapped.sort_unstable_by_key(|&(col, row, _)| (col, row));

    let n = params.config().lwe_dim() as usize;
    let hint_data = hint.data_mut();
    let mut i = 0;
    while i < mapped.len() {
        let (col, row, first_delta) = mapped[i];
        let mut sum = first_delta as u32;
        let mut j = i + 1;
        while j < mapped.len() && mapped[j].0 == col && mapped[j].1 == row {
            sum = sum.wrapping_add(mapped[j].2 as u32);
            j += 1;
        }
        if sum != 0 {
            let a_row = a.row(row);
            let h_col = &mut hint_data[col as usize * n..(col as usize + 1) * n];
            for (h, &aik) in h_col.iter_mut().zip(a_row) {
                *h = h.wrapping_add(aik.wrapping_mul(sum));
            }
        }
        i = j;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Layout;
    use crate::pir::{Database, LweConfig, compute_hint, expand_public_matrix};
    use crate::scheme::Frodo;

    /// Reference: apply every delta's Eq. (2) update literally and
    /// independently, one at a time, with no sorting or merging.
    fn oracle<S: LweScheme>(
        params: &PublicParams<S>,
        a: &PublicMatrix,
        hint: &mut Hint,
        deltas: &[CellDelta],
    ) {
        let n = params.config().lwe_dim() as usize;
        for d in deltas {
            let row = params.layout().row(d.record);
            let col = params.layout().col(d.record, d.cell) as usize;
            let a_row = a.row(row);
            let h_col = &mut hint.data_mut()[col * n..(col + 1) * n];
            for (h, &aik) in h_col.iter_mut().zip(a_row) {
                *h = h.wrapping_add(aik.wrapping_mul(d.delta as u32));
            }
        }
    }

    /// `ℓ=2` (two records per row): record `i` and record `i+2` land in
    /// different rows but can share a hint column, letting the test below
    /// exercise "several rows share a column" directly.
    fn fixture() -> (PublicParams<Frodo>, PublicMatrix, Hint) {
        let layout = Layout::new(8, 3, 2).unwrap();
        let config = LweConfig::new(12, 8).unwrap();
        let db = Database::zeroed(layout);
        let params = PublicParams::<Frodo>::new(config, layout, [9u8; 32]);
        let matrix = expand_public_matrix(&params);
        let hint = compute_hint(&params, &matrix, &db);
        (params, matrix, hint)
    }

    /// `patch_hint`'s sort/merge/axpy pipeline agrees with the literal,
    /// unsorted, unmerged Eq. (2) formula: duplicates of one cell (merge),
    /// a batch summing to zero (skipped, `hint` untouched by it), several
    /// distinct rows sharing one hint column (`ℓ=2`: records `0` and `2`
    /// both map to column `1`), and cells spread over every row.
    #[test]
    fn patch_hint_matches_literal_formula() {
        let cases: &[&[CellDelta]] = &[
            &[CellDelta {
                record: 0,
                cell: 0,
                delta: 5,
            }],
            // Duplicates of one cell: merge to a net nonzero delta.
            &[
                CellDelta {
                    record: 1,
                    cell: 2,
                    delta: 5,
                },
                CellDelta {
                    record: 1,
                    cell: 2,
                    delta: 9,
                },
                CellDelta {
                    record: 1,
                    cell: 2,
                    delta: -3,
                },
            ],
            // A batch summing to zero: skipped entirely.
            &[
                CellDelta {
                    record: 2,
                    cell: 0,
                    delta: 40,
                },
                CellDelta {
                    record: 2,
                    cell: 0,
                    delta: -40,
                },
            ],
            // record 0 and record 2 both map to column 1 ((0%2)*3+1 =
            // (2%2)*3+1 = 1) but different rows (row(0)=0, row(2)=1): two
            // distinct axpy contributions land in the same hint column.
            &[
                CellDelta {
                    record: 0,
                    cell: 1,
                    delta: 6,
                },
                CellDelta {
                    record: 2,
                    cell: 1,
                    delta: -11,
                },
            ],
            // Cells spread over every row of the 8-record, ℓ=2 layout.
            &[
                CellDelta {
                    record: 0,
                    cell: 0,
                    delta: 1,
                },
                CellDelta {
                    record: 1,
                    cell: 1,
                    delta: 2,
                },
                CellDelta {
                    record: 2,
                    cell: 2,
                    delta: 3,
                },
                CellDelta {
                    record: 3,
                    cell: 0,
                    delta: -4,
                },
                CellDelta {
                    record: 4,
                    cell: 1,
                    delta: 5,
                },
                CellDelta {
                    record: 5,
                    cell: 2,
                    delta: -6,
                },
                CellDelta {
                    record: 6,
                    cell: 0,
                    delta: 7,
                },
                CellDelta {
                    record: 7,
                    cell: 1,
                    delta: i32::MIN,
                },
            ],
        ];

        for deltas in cases {
            let (params, matrix, mut got) = fixture();
            patch_hint(&params, &matrix, &mut got, deltas).unwrap();

            let (_, _, mut want) = fixture();
            oracle(&params, &matrix, &mut want, deltas);

            assert_eq!(got.as_slice(), want.as_slice(), "diverged on {deltas:?}");
        }
    }
}
