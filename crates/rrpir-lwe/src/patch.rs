// PORTED-FROM: IKPIR crates/ikpir-common/src/backend/patch.rs @ fcfb2b5 (Apache-2.0)
// `TouchedRuns` (rebuild/is_empty/apply) is kept, adapted: column offsets
// are `u32` (not `u16` -- IKPIR's own `translate` doc notes a u16 can
// truncate at wide reshape rows; this crate avoids the hazard outright)
// and deltas are `i32` (not `i64`, matching `CellDelta::delta`); there is
// no `column_of` translation closure, because `Layout::row`/`Layout::col`
// already compute the final hint row/column for both schemes (IKPIR needs
// the closure only because its row/cell coordinates arrive in
// pre-reshape space). The group-by-row step and `CellDelta` are new: they
// have no `ikpir-common` equivalent (IKPIR receives already row-grouped
// deltas from its server crate, which this crate does not have).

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
//! Executing the formula literally — one hint column at a time, `k`
//! inside — would make a batch of `t` patched columns sweep the whole
//! `n×ω` hint `t` times (`H` is row-major, so consecutive `k` for one
//! column are `ω` apart). `TouchedRuns` (crate-internal) inverts the loops: `k` (the
//! hint row) outside, the touched columns — coalesced into contiguous
//! runs — inside, so the patch makes **one** pass over the hint. Because
//! `record`s sharing a row have adjacent columns (`col(i,κ)=(i mod
//! ℓ)·w+κ`), a batch of edits to nearby records often coalesces into few,
//! wide runs.
//!
//! `patch_hint` first groups the flat `&[CellDelta]` by `row(record)`
//! (several distinct records can share one row when `ℓ>1`), validating
//! every delta's `record`/`cell` *before* applying any of them (server
//! validates the whole batch atomically — ONR-005), then runs
//! `TouchedRuns` once per touched row.
//!
//! # Complexity
//!
//! `O(deltas.len()·log(deltas.len()))` to group and sort, plus
//! `Θ(touched_columns·n)` to apply — `Θ(n)` per changed cell, matching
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
use std::collections::BTreeMap;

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

/// One database row's touched hint columns, coalesced into maximal
/// contiguous runs. Reuse one instance across a batch: [`rebuild`]
/// clears and refills, keeping the allocations.
///
/// [`rebuild`]: Self::rebuild
pub(crate) struct TouchedRuns {
    /// Deltas of every touched column, run by run, in column order.
    deltas: Vec<u32>,
    /// `(first hint column, run length)` per run, in column order.
    runs: Vec<(usize, usize)>,
    /// Sort/merge scratch for [`rebuild`](Self::rebuild).
    scratch: Vec<(usize, u32)>,
}

impl TouchedRuns {
    /// An empty buffer that has not allocated yet.
    pub(crate) const fn new() -> Self {
        Self {
            deltas: Vec::new(),
            runs: Vec::new(),
            scratch: Vec::new(),
        }
    }

    /// Refill from one row's sparse `(column, Δ)` edits (already in final
    /// hint-column coordinates — no translation).
    ///
    /// Zero deltas are dropped, duplicate columns are summed, and the
    /// survivors are coalesced into runs.
    ///
    /// # Complexity
    ///
    /// `O(t log t)` in the number of edits `t`.
    pub(crate) fn rebuild(&mut self, cells: &[(u32, i32)]) {
        self.scratch.clear();
        self.deltas.clear();
        self.runs.clear();

        self.scratch.extend(
            cells
                .iter()
                .filter(|(_, delta)| *delta != 0)
                .map(|&(col, delta)| (col as usize, delta as u32)),
        );
        // Coalescing needs column order; sorting here costs one pass per
        // row, far cheaper than the alternative of splitting runs inside
        // the lwe_dim-deep sweep below.
        self.scratch.sort_unstable_by_key(|&(col, _)| col);

        let mut last_col: Option<usize> = None;
        for i in 0..self.scratch.len() {
            let (col, delta) = self.scratch[i];
            match last_col {
                Some(prev) if prev == col => {
                    let last = self
                        .deltas
                        .last_mut()
                        .expect("a previous column implies a pushed delta");
                    *last = last.wrapping_add(delta);
                }
                Some(prev) if prev + 1 == col => {
                    self.deltas.push(delta);
                    self.runs
                        .last_mut()
                        .expect("a previous column implies an open run")
                        .1 += 1;
                    last_col = Some(col);
                }
                _ => {
                    self.runs.push((col, 1));
                    self.deltas.push(delta);
                    last_col = Some(col);
                }
            }
        }
    }

    /// Whether the last [`rebuild`](Self::rebuild) left anything to patch
    /// (a row whose edits all cancelled to zero lands here).
    pub(crate) fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// Apply `H[k,c] += a_row[k]·Δ_c mod 2^32` for every touched column
    /// `c`, sweeping the hint once.
    ///
    /// # Complexity
    ///
    /// `O(touched_columns·a_row.len())`, over `a_row.len()·(run count)`
    /// contiguous slices.
    pub(crate) fn apply(&self, a_row: &[u32], hint: &mut [u32], hint_row_width: usize) {
        debug_assert_eq!(hint.len(), a_row.len() * hint_row_width);
        for (k, &aik) in a_row.iter().enumerate() {
            let h_row = &mut hint[k * hint_row_width..(k + 1) * hint_row_width];
            let mut fed = 0;
            for &(start, len) in &self.runs {
                let dst = &mut h_row[start..start + len];
                let src = &self.deltas[fed..fed + len];
                for (h, &delta) in dst.iter_mut().zip(src) {
                    *h = h.wrapping_add(aik.wrapping_mul(delta));
                }
                fed += len;
            }
        }
    }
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

    let mut by_row: BTreeMap<u32, Vec<(u32, i32)>> = BTreeMap::new();
    for d in deltas {
        let row = params.layout().row(d.record);
        let col = params.layout().col(d.record, d.cell);
        by_row.entry(row).or_default().push((col, d.delta));
    }

    let cols = params.layout().cols() as usize;
    let hint_data = hint.data_mut();
    let mut touched = TouchedRuns::new();
    for (row, cells) in by_row {
        touched.rebuild(&cells);
        if touched.is_empty() {
            continue;
        }
        let a_row = a.row(row);
        touched.apply(a_row, hint_data, cols);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference: the formula executed literally, one column at a time.
    fn oracle(cells: &[(u32, i32)], a_row: &[u32], hint: &mut [u32], hint_row_width: usize) {
        for &(col, delta) in cells {
            if delta == 0 {
                continue;
            }
            for (k, &aik) in a_row.iter().enumerate() {
                let idx = k * hint_row_width + col as usize;
                hint[idx] = hint[idx].wrapping_add(aik.wrapping_mul(delta as u32));
            }
        }
    }

    fn fixture(hint_row_width: usize, lwe_dim: usize) -> (Vec<u32>, Vec<u32>) {
        let a_row: Vec<u32> = (0..lwe_dim)
            .map(|k| (k as u32).wrapping_mul(2_654_435_761).wrapping_add(7))
            .collect();
        let hint: Vec<u32> = (0..lwe_dim * hint_row_width)
            .map(|i| (i as u32).wrapping_mul(40_503))
            .collect();
        (a_row, hint)
    }

    /// Coalescing must not change the arithmetic: contiguous runs, gaps,
    /// duplicates, zero deltas, negative deltas, and unsorted input all
    /// reproduce the literal per-column formula bit for bit.
    #[test]
    fn touched_runs_matches_literal_formula() {
        let (w, n) = (32usize, 8usize);
        let cases: &[&[(u32, i32)]] = &[
            &[(3, 5)],
            &[(3, 5), (4, -9), (5, 1)],
            &[(0, 3), (1, 4), (17, -2), (18, 8)],
            &[(9, 7), (9, -2), (9, 4)],
            &[(6, 0), (7, 3), (8, 0)],
            &[(20, -1), (2, 6), (21, 3), (3, -4)],
            &[(31, i32::MIN)],
            &[(5, 0)],
        ];
        for cells in cases {
            let (a_row, hint0) = fixture(w, n);
            let mut got = hint0.clone();
            let mut want = hint0;

            let mut runs = TouchedRuns::new();
            runs.rebuild(cells);
            if !runs.is_empty() {
                runs.apply(&a_row, &mut got, w);
            }
            oracle(cells, &a_row, &mut want, w);

            assert_eq!(got, want, "diverged on {cells:?}");
        }
    }

    #[test]
    fn touched_runs_rebuild_clears_previous_row() {
        let (w, n) = (16usize, 4usize);
        let (a_row, hint0) = fixture(w, n);
        let mut runs = TouchedRuns::new();

        runs.rebuild(&[(0, 5), (1, 6), (2, 7)]);
        let mut scratch = hint0.clone();
        runs.apply(&a_row, &mut scratch, w);

        let second: &[(u32, i32)] = &[(9, -3)];
        runs.rebuild(second);
        let mut got = hint0.clone();
        runs.apply(&a_row, &mut got, w);

        let mut want = hint0;
        oracle(second, &a_row, &mut want, w);
        assert_eq!(got, want);
    }

    #[test]
    fn touched_runs_all_zero_row_is_empty() {
        let mut runs = TouchedRuns::new();
        runs.rebuild(&[(1, 0), (2, 0)]);
        assert!(runs.is_empty());
    }
}
