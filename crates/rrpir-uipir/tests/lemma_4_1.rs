//! Lemma 4.1 (`Rewind`): `Rewind(qu, F, qu·D') = qu·D` for every `qu ∈
//! Z_q^ρ` and every `D, D'` with integer difference `F = D' − D`.
//!
//! The identity is checked against an independent reference matvec
//! (`qu_dot_d`, not `rrpir_lwe::answer`), over **arbitrary** `qu`
//! (uniform over all of `u32`, not just what `rrpir_lwe::query` would
//! produce — Lemma 4.1's statement quantifies over every `qu ∈ Z_q^ρ`),
//! for both a Frodo-shaped layout (`ℓ=1`) and a SimplePIR-shaped one
//! with a partial last row (`ℓ>1`, `N̂` not a multiple of `ℓ`).

mod common;

use proptest::prelude::*;
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, LweScheme, setup};
use rrpir_uipir::{Server, Staleness, TranscriptBounds, Update, rewind, rewind_restricted};

const PLAINTEXT_BITS: u32 = 3; // p = 8, small so proptest covers the space well
const NUM_RECORDS: u32 = 7;
const RECORD_CELLS: u32 = 3;

/// `ans[x] = Σ_r qu[r]·cells[r·cols+x] mod 2^32` — an independent
/// reference for `qu·D`, written without reusing any of this crate's
/// production matvec code.
fn qu_dot_d(qu: &[u32], cells: &[u32], cols: usize) -> Vec<u32> {
    let mut ans = vec![0u32; cols];
    for (r, &qr) in qu.iter().enumerate() {
        let row = &cells[r * cols..(r + 1) * cols];
        for (a, &c) in ans.iter_mut().zip(row) {
            *a = a.wrapping_add(qr.wrapping_mul(c));
        }
    }
    ans
}

/// Build a layout+database+server, apply `batch`, and return
/// `(layout, staleness, original_cells)` — everything needed to check
/// the Rewind identity against an arbitrary `qu`.
fn setup_and_mutate<S: LweScheme>(
    records_per_row: u32,
    initial: &[u32],
    batch: &[(u32, Vec<u32>)],
) -> (Layout, Staleness, Vec<u32>, Vec<u32>) {
    let layout = Layout::new(NUM_RECORDS, RECORD_CELLS, records_per_row).unwrap();
    let config = LweConfig::new(8, PLAINTEXT_BITS).unwrap();
    let db = Database::from_records(layout, initial, PLAINTEXT_BITS).unwrap();
    let original_cells = db.cells().to_vec();
    let built = setup::<S>(config, db, [0x11; 32]).unwrap();
    let (mut server, _public) = Server::new(built, 0);

    let updates: Vec<Update> = batch
        .iter()
        .cloned()
        .map(|(index, value)| Update { index, value })
        .collect();
    let trans = server.apply_batch(&updates).unwrap();

    let mut staleness = Staleness::new();
    let bounds = TranscriptBounds {
        num_records: layout.num_records(),
        record_cells: layout.record_cells(),
        plaintext_bits: PLAINTEXT_BITS,
    };
    staleness.apply(&trans, &bounds).unwrap();

    (
        layout,
        staleness,
        original_cells,
        server.db().cells().to_vec(),
    )
}

proptest! {
    /// Lemma 4.1, at both `ℓ=1` (Frodo shape) and `ℓ=3` with `N̂=7`
    /// (SimplePIR shape, partial last row: `⌈7/3⌉=3` rows, the last
    /// holding only one record).
    #[test]
    fn rewind_identity_any_query(
        initial in prop::collection::vec(0u32..8, (NUM_RECORDS * RECORD_CELLS) as usize),
        batch in prop::collection::vec(
            (0u32..NUM_RECORDS, prop::collection::vec(0u32..8, RECORD_CELLS as usize)),
            0..5,
        ),
        qu in prop::collection::vec(any::<u32>(), NUM_RECORDS as usize),
    ) {
        for records_per_row in [1u32, 3u32] {
            let (layout, staleness, original_cells, current_cells) =
                setup_and_mutate::<Frodo>(records_per_row, &initial, &batch);
            let cols = layout.cols() as usize;
            let rows = layout.rows() as usize;
            let qu_here = &qu[..rows];

            let ans_at_current = qu_dot_d(qu_here, &current_cells, cols);
            let expected_at_original = qu_dot_d(qu_here, &original_cells, cols);

            let mut ans = ans_at_current.clone();
            rewind(&layout, qu_here, &staleness, &mut ans).unwrap();
            prop_assert_eq!(ans, expected_at_original, "records_per_row={}", records_per_row);
        }
    }

    /// `rewind_restricted` on `cols(i)` matches full `rewind` restricted
    /// to those same columns, for every record `i`, at the same
    /// partial-last-row shape.
    #[test]
    fn restricted_equals_full_on_record_cols(
        initial in prop::collection::vec(0u32..8, (NUM_RECORDS * RECORD_CELLS) as usize),
        batch in prop::collection::vec(
            (0u32..NUM_RECORDS, prop::collection::vec(0u32..8, RECORD_CELLS as usize)),
            1..6,
        ),
        qu in prop::collection::vec(any::<u32>(), 3),
        target in 0u32..NUM_RECORDS,
    ) {
        let (layout, staleness, _original, current_cells) =
            setup_and_mutate::<Frodo>(3, &initial, &batch);
        let cols = layout.cols() as usize;
        let rows = layout.rows() as usize;
        let qu = &qu[..rows];

        let mut full = qu_dot_d(qu, &current_cells, cols);
        rewind(&layout, qu, &staleness, &mut full).unwrap();

        let mut restricted = qu_dot_d(qu, &current_cells, cols);
        rewind_restricted(&layout, qu, &staleness, &mut restricted, target).unwrap();

        let record_cols = layout.record_cols(target);
        let range = record_cols.start as usize..record_cols.end as usize;
        prop_assert_eq!(&full[range.clone()], &restricted[range], "target={}", target);
    }
}
