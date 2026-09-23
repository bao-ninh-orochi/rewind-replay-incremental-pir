//! Proposition 4.6 (updatability costs): a batch of `τ` operations
//! yields `|trans| <= τw`; `F` never exceeds the number of distinct
//! cells changed since the pin; `Rewind` costs exactly `|supp F|` (hence
//! at most `c`) multiply-adds; `Replay` always touches exactly `w`
//! cells.

mod common;

use common::random_records;
use proptest::prelude::*;
use rrpir_lwe::Frodo;
use rrpir_uipir::{Staleness, TranscriptBounds, Update, replay, rewind, rewind_restricted};

const NUM_RECORDS: u32 = 10;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 3; // p = 8

fn bounds() -> TranscriptBounds {
    TranscriptBounds {
        num_records: NUM_RECORDS,
        record_cells: RECORD_CELLS,
        plaintext_bits: PLAINTEXT_BITS,
    }
}

proptest! {
    /// `DBMutation` never publishes more than `τw` entries for a batch
    /// of `τ` operations, whatever they overlap on.
    #[test]
    fn transcript_at_most_tau_w_entries(
        batch in prop::collection::vec(
            (0u32..NUM_RECORDS, prop::collection::vec(0u32..8, RECORD_CELLS as usize)),
            0..15,
        ),
    ) {
        let (mut server, _public) = common::deploy::<Frodo>(
            NUM_RECORDS, RECORD_CELLS, 16, PLAINTEXT_BITS,
            &random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0xAAAA),
            [1u8; 32],
        );
        let tau = batch.len();
        let updates: Vec<Update> = batch.into_iter().map(|(index, value)| Update { index, value }).collect();
        let trans = server.apply_batch(&updates).unwrap();
        prop_assert!(trans.len() <= tau * RECORD_CELLS as usize);
    }

    /// `F` never holds more entries than the number of distinct cells
    /// any batch since the pin has actually touched (it can only shrink
    /// that count further, when a cell returns to its pinned value).
    #[test]
    fn staleness_at_most_c_entries(
        batches in prop::collection::vec(
            prop::collection::vec(
                (0u32..NUM_RECORDS, prop::collection::vec(0u32..8, RECORD_CELLS as usize)),
                0..5,
            ),
            1..8,
        ),
    ) {
        let (mut server, _public) = common::deploy::<Frodo>(
            NUM_RECORDS, RECORD_CELLS, 16, PLAINTEXT_BITS,
            &random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0xBBBB),
            [2u8; 32],
        );
        let mut staleness = Staleness::new();
        let mut distinct_cells = std::collections::HashSet::new();
        for batch in batches {
            let updates: Vec<Update> = batch.into_iter().map(|(index, value)| Update { index, value }).collect();
            let trans = server.apply_batch(&updates).unwrap();
            for e in trans.entries() {
                distinct_cells.insert((e.record, e.cell));
            }
            staleness.apply(&trans, &bounds()).unwrap();
            prop_assert!(staleness.support() <= distinct_cells.len());
        }
    }

    /// `Rewind` costs exactly `|supp F|` multiply-adds (hence at most
    /// the Proposition's bound `c`), and the restricted variant costs no
    /// more than the full one.
    #[test]
    fn rewind_at_most_c_multiply_adds(
        batch in prop::collection::vec(
            (0u32..NUM_RECORDS, prop::collection::vec(0u32..8, RECORD_CELLS as usize)),
            1..10,
        ),
        target in 0u32..NUM_RECORDS,
    ) {
        let (mut server, _public) = common::deploy::<Frodo>(
            NUM_RECORDS, RECORD_CELLS, 16, PLAINTEXT_BITS,
            &random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0xCCCC),
            [3u8; 32],
        );
        let updates: Vec<Update> = batch.into_iter().map(|(index, value)| Update { index, value }).collect();
        let trans = server.apply_batch(&updates).unwrap();
        let mut staleness = Staleness::new();
        staleness.apply(&trans, &bounds()).unwrap();

        let layout = rrpir_lwe::Layout::new(NUM_RECORDS, RECORD_CELLS, 1).unwrap();
        let qu = vec![1u32; layout.rows() as usize];
        let mut ans = vec![0u32; layout.cols() as usize];
        let ops = rewind(&layout, &qu, &staleness, &mut ans).unwrap();
        prop_assert_eq!(ops, staleness.support());

        let mut ans_restricted = vec![0u32; layout.cols() as usize];
        let restricted_ops =
            rewind_restricted(&layout, &qu, &staleness, &mut ans_restricted, target).unwrap();
        prop_assert!(restricted_ops <= ops);
    }

    /// `Replay` always produces exactly `w` cells, whatever `F[i]` is
    /// (absent, empty, partial, or full).
    #[test]
    fn replay_touches_w_cells(
        v in prop::collection::vec(0u32..8, RECORD_CELLS as usize),
        entries in prop::collection::vec((0u32..RECORD_CELLS, -7i32..7), 0..RECORD_CELLS as usize),
    ) {
        let mut by_cell = std::collections::BTreeMap::new();
        for (cell, delta) in entries {
            if delta != 0 {
                by_cell.insert(cell, delta % 8);
            }
        }
        let f_i: Vec<(u32, i32)> = by_cell.into_iter().filter(|&(_, d)| d != 0).collect();

        let out_none = replay(&v, None, PLAINTEXT_BITS);
        prop_assert_eq!(out_none.len(), RECORD_CELLS as usize);

        let out_some = replay(&v, Some(&f_i), PLAINTEXT_BITS);
        prop_assert_eq!(out_some.len(), RECORD_CELLS as usize);
    }
}

/// `DBMutation`'s entry count reflects only cells that actually change:
/// an update that rewrites `w` cells but changes only 1 of them yields
/// exactly 1 transcript entry, for the 1 changed cell.
#[test]
fn update_changing_one_of_w_cells_yields_one_entry() {
    let (mut server, _public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        16,
        PLAINTEXT_BITS,
        &vec![5u32; (NUM_RECORDS * RECORD_CELLS) as usize],
        [42u8; 32],
    );
    // Same value everywhere except cell 1, which changes 5 -> 2.
    let value = vec![5u32, 2, 5];
    let trans = server.apply_batch(&[Update { index: 3, value }]).unwrap();
    assert_eq!(trans.len(), 1);
    assert_eq!(trans.entries()[0].record, 3);
    assert_eq!(trans.entries()[0].cell, 1);
    assert_eq!(trans.entries()[0].delta, -3);
}
