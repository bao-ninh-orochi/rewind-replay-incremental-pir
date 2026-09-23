//! [`Layout`] — the `ρ×ω` matrix shape both LWE schemes pack records into.
//!
//! # Purpose
//!
//! Paper §4.1 (also stated generally in §3.2's preliminaries): `N̂`
//! records, each `w` cells in `[0,p)`, are arranged as a matrix
//! `D ∈ [0,p)^{ρ×ω}` with `ℓ` records per row, `ρ = ⌈N̂/ℓ⌉`, `ω = ℓ·w`.
//! FrodoPIR takes `ℓ=1` (a record is a row); SimplePIR packs several
//! records per row to keep `D` near square. Cell `κ ∈ [w]` of record `i`
//! lies at row `row(i) = ⌊i/ℓ⌋`, column `col(i,κ) = (i mod ℓ)·w + κ`.
//!
//! `Layout` is pure shape arithmetic — it owns no cells. [`crate::Database`]
//! stores the cells at this shape.
//!
//! # Design / architecture
//!
//! One type replaces IKPIR's two: FrodoPIR's `(n_rows, row_width)` (no
//! reshape) and SimplePIR's `reshape_dims`/`translate`
//! (`backend/simple/backend.rs`) are both instances of `Layout` with
//! different `ℓ`. `Layout::for_scheme::<S>` asks the scheme for `ℓ`
//! ([`crate::LweScheme::records_per_row`]: `1` for `Frodo`,
//! `max(1,round(√(N̂/w)))` for `Simple`, matching IKPIR's `reshape_dims`'s
//! `k`) and builds the layout from it; every other method (`row`, `col`,
//! `record_range`, …) is scheme-independent pure arithmetic.
//!
//! **The flat-window identity.** For every `i`, the flat row-major offset
//! of `(row(i), col(i,0))` inside a `ρ×ω` matrix is
//! `row(i)·ω + col(i,0) = ⌊i/ℓ⌋·ℓw + (i mod ℓ)·w = w·(⌊i/ℓ⌋·ℓ + i mod ℓ) =
//! w·i`, using `⌊i/ℓ⌋·ℓ + (i mod ℓ) = i` (Euclidean division). So record
//! `i`'s `w` cells occupy the *contiguous* flat window `[i·w, (i+1)·w)` —
//! the same range a plain record-major array `[record_0 ‖ record_1 ‖ …]`
//! would use. [`record_range`](Layout::record_range) returns exactly this
//! window, and the unit test `record_window_is_contiguous` checks the
//! identity for random shapes. This is what lets
//! [`crate::Database::from_records`] be a plain `copy_from_slice` with no
//! reshape step, for both schemes.
//!
//! # Complexity
//!
//! Every method here is `O(1)`.
//!
//! # Related files
//!
//! - [`crate::scheme`] — `LweScheme::records_per_row` supplies `ℓ` to
//!   [`Layout::for_scheme`].
//! - [`crate::pir::Database`] — stores cells at this shape.

use crate::error::LweError;
use crate::scheme::LweScheme;
use std::ops::Range;

/// The `ρ×ω` shape a database is packed into: `N̂` records of `w` cells,
/// `ℓ` records per row.
///
/// Copy because it is four `u32`s, passed around freely (every
/// `PublicParams`/`Database` carries one by value).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    num_records: u32,
    record_cells: u32,
    records_per_row: u32,
    rows: u32,
}

impl Layout {
    /// Build a layout directly from `(N̂, w, ℓ)`.
    ///
    /// `ρ = ⌈N̂/ℓ⌉` is derived, never taken from the caller — it is a
    /// dependent quantity, not an independent knob.
    ///
    /// # Errors
    ///
    /// [`LweError::ZeroRecordCells`] if `record_cells == 0`;
    /// [`LweError::ZeroRecordsPerRow`] if `records_per_row == 0`;
    /// [`LweError::ShapeOverflow`] if `ω = ℓ·w` does not fit `u32`, or
    /// `ρ·ω` cells do not fit `usize`.
    pub fn new(
        num_records: u32,
        record_cells: u32,
        records_per_row: u32,
    ) -> Result<Self, LweError> {
        if record_cells == 0 {
            return Err(LweError::ZeroRecordCells);
        }
        if records_per_row == 0 {
            return Err(LweError::ZeroRecordsPerRow);
        }
        let rows = num_records.div_ceil(records_per_row);
        let cols = records_per_row
            .checked_mul(record_cells)
            .ok_or(LweError::ShapeOverflow)?;
        (rows as usize)
            .checked_mul(cols as usize)
            .ok_or(LweError::ShapeOverflow)?;
        Ok(Self {
            num_records,
            record_cells,
            records_per_row,
            rows,
        })
    }

    /// Build a layout for `N̂` records of `w` cells, asking scheme `S` for
    /// `ℓ` ([`LweScheme::records_per_row`]).
    ///
    /// # Errors
    ///
    /// Same as [`Layout::new`].
    pub fn for_scheme<S: LweScheme>(num_records: u32, record_cells: u32) -> Result<Self, LweError> {
        if record_cells == 0 {
            return Err(LweError::ZeroRecordCells);
        }
        let records_per_row = S::records_per_row(num_records, record_cells);
        Self::new(num_records, record_cells, records_per_row)
    }

    /// `N̂`, the number of records this layout holds.
    pub fn num_records(&self) -> u32 {
        self.num_records
    }

    /// `w`, cells per record.
    pub fn record_cells(&self) -> u32 {
        self.record_cells
    }

    /// `ℓ`, records packed per row.
    pub fn records_per_row(&self) -> u32 {
        self.records_per_row
    }

    /// `ρ = ⌈N̂/ℓ⌉`, the number of rows.
    pub fn rows(&self) -> u32 {
        self.rows
    }

    /// `ω = ℓ·w`, the number of columns (row width).
    ///
    /// Never overflows: [`Layout::new`] already checked `ℓ·w` fits `u32`.
    pub fn cols(&self) -> u32 {
        self.records_per_row * self.record_cells
    }

    /// `row(i) = ⌊i/ℓ⌋`.
    pub fn row(&self, i: u32) -> u32 {
        i / self.records_per_row
    }

    /// `col(i,κ) = (i mod ℓ)·w + κ`.
    pub fn col(&self, i: u32, cell: u32) -> u32 {
        (i % self.records_per_row) * self.record_cells + cell
    }

    /// `cols(i) = {col(i,κ)}_{κ∈[w]}`, the `w` columns record `i` occupies
    /// within its row.
    pub fn record_cols(&self, i: u32) -> Range<u32> {
        let base = (i % self.records_per_row) * self.record_cells;
        base..base + self.record_cells
    }

    /// The flat row-major window record `i` occupies in a `ρ×ω` buffer:
    /// `[i·w, (i+1)·w)` — see the module docs for why this coincides with
    /// `(row(i), cols(i))` for every `ℓ`.
    pub fn record_range(&self, i: u32) -> Range<usize> {
        let w = self.record_cells as usize;
        let start = i as usize * w;
        start..start + w
    }

    /// `ρ·ω`, the total number of cells (including zero-padding beyond the
    /// last record).
    pub fn total_cells(&self) -> usize {
        self.rows as usize * self.cols() as usize
    }

    /// A layout with the same `ℓ`, `w` but `rows` rows (capacity `rows·ℓ`
    /// records) — used to reserve row capacity ahead of time so a later
    /// insert can be realized as a [`crate::patch_hint`] instead of a new
    /// `Setup` (Remark 5.3, "growth without a new hint").
    ///
    /// Equivalent to `Layout::new(rows*records_per_row, record_cells,
    /// records_per_row)`, so `ℓ`/`w` never drift during growth (only `ρ`
    /// does) — required for existing `row`/`col` values to stay valid.
    ///
    /// # Errors
    ///
    /// Same as [`Layout::new`] (only reachable via the `ℓ·w`/`ρ·ω`
    /// overflow guards, since `rows*records_per_row` cannot be zero-width).
    pub fn with_rows(&self, rows: u32) -> Result<Self, LweError> {
        let num_records = rows
            .checked_mul(self.records_per_row)
            .ok_or(LweError::ShapeOverflow)?;
        Self::new(num_records, self.record_cells, self.records_per_row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheme::{Frodo, Simple};
    use proptest::prelude::*;

    /// The module docs' central identity: record `i`'s flat window
    /// `[i·w,(i+1)·w)` equals `(row(i), cols(i))`'s position in a `ρ×ω`
    /// row-major buffer, for random `(N̂, w, ℓ)` and every `i < N̂`.
    #[test]
    fn record_window_is_contiguous() {
        let mut cases = vec![(1u32, 1u32, 1u32), (7, 3, 1), (7, 3, 2), (100, 4, 9)];
        // A few pseudo-random shapes, deterministic (no proptest needed for
        // an exhaustive-per-shape check).
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20 {
            let n = 1 + (next() % 200) as u32;
            let w = 1 + (next() % 8) as u32;
            let l = 1 + (next() % 6) as u32;
            cases.push((n, w, l));
        }

        for (n, w, l) in cases {
            let layout = Layout::new(n, w, l).unwrap();
            let cols = layout.cols();
            for i in 0..n {
                let flat = layout.record_range(i);
                let row = layout.row(i);
                let record_cols = layout.record_cols(i);
                let expected_start = row as usize * cols as usize + record_cols.start as usize;
                assert_eq!(
                    flat.start, expected_start,
                    "n={n} w={w} l={l} i={i}: flat window start diverges from (row,col)"
                );
                assert_eq!(flat.end - flat.start, w as usize);
                assert_eq!(record_cols.end - record_cols.start, w);
            }
        }
    }

    /// Direct re-derivation of the paper's `row`/`col` formulas, independent
    /// of the implementation.
    #[test]
    fn row_col_match_paper_formulas() {
        let layout = Layout::new(23, 5, 4).unwrap();
        for i in 0..23u32 {
            assert_eq!(layout.row(i), i / 4);
            for kappa in 0..5u32 {
                assert_eq!(layout.col(i, kappa), (i % 4) * 5 + kappa);
            }
        }
    }

    /// `Simple::records_per_row` keeps `ρ` close to `ω` (near-square `D`).
    #[test]
    fn simple_is_near_square() {
        let layout = Layout::for_scheme::<Simple>(1 << 20, 32).unwrap();
        let ratio = f64::from(layout.rows()) / f64::from(layout.cols());
        assert!(
            (0.5..2.0).contains(&ratio),
            "rows={} cols={} ratio={ratio}",
            layout.rows(),
            layout.cols()
        );
        // Frodo always uses ℓ=1, one record per row, however far from
        // square that leaves D.
        let frodo = Layout::for_scheme::<Frodo>(1 << 20, 32).unwrap();
        assert_eq!(frodo.records_per_row(), 1);
        assert_eq!(frodo.rows(), 1 << 20);
    }

    /// Rows at or beyond `⌈N̂/ℓ⌉` (equivalently, columns/records not
    /// addressed by any `i < N̂`) exist only as declared capacity/padding —
    /// `total_cells` accounts for them, but no `record_range`/`row`/`col`
    /// of a valid `i` ever reaches into a later row than the last real
    /// record's.
    #[test]
    fn padding_rows_are_beyond_capacity() {
        // N=7, l=3 -> rows=ceil(7/3)=3, last record (i=6) is in row 2
        // (0-indexed), leaving row slots 2's third slot (and none beyond)
        // unpadded within that row, no further rows exist beyond it.
        let layout = Layout::new(7, 2, 3).unwrap();
        assert_eq!(layout.rows(), 3);
        let last_row = layout.row(6);
        assert_eq!(last_row, 2);
        assert!(last_row < layout.rows());
        // total_cells covers the padding within/after the last record.
        assert_eq!(layout.total_cells(), 3 * layout.cols() as usize);
        assert!(layout.total_cells() > 7 * 2);
    }

    #[test]
    fn zero_record_cells_is_rejected() {
        assert_eq!(Layout::new(4, 0, 1), Err(LweError::ZeroRecordCells));
    }

    #[test]
    fn zero_records_per_row_is_rejected() {
        assert_eq!(Layout::new(4, 2, 0), Err(LweError::ZeroRecordsPerRow));
    }

    #[test]
    fn with_rows_preserves_ell_and_w() {
        let layout = Layout::for_scheme::<Simple>(1000, 16).unwrap();
        let grown = layout.with_rows(layout.rows() + 5).unwrap();
        assert_eq!(grown.records_per_row(), layout.records_per_row());
        assert_eq!(grown.record_cells(), layout.record_cells());
        assert_eq!(grown.rows(), layout.rows() + 5);
    }

    proptest! {
        /// Property-test companion to `record_window_is_contiguous`, over
        /// a wider shape space than the hand-picked/xorshift cases above.
        #[test]
        fn record_window_matches_row_col_prop(
            n in 1u32..500,
            w in 1u32..12,
            l in 1u32..10,
        ) {
            let layout = Layout::new(n, w, l).unwrap();
            let cols = layout.cols();
            for i in 0..n {
                let flat = layout.record_range(i);
                let row = layout.row(i);
                let record_cols = layout.record_cols(i);
                let expected_start = row as usize * cols as usize + record_cols.start as usize;
                prop_assert_eq!(flat.start, expected_start);
            }
        }
    }
}
