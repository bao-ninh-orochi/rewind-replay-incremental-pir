//! Eq. (4): the archive index's running-sum lookups
//! (`ArchiveIndex::suffix`) agree with the ground truth obtained by
//! storing every `DB_t` directly and differencing — for random sequences
//! of transcripts, every retained record and every retained version.

mod common;

use common::{Oracle, random_records};
use proptest::prelude::*;
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, setup};
use rrpir_timetravel::ArchiveIndex;
use rrpir_uipir::{Server, TranscriptBounds, Update};

const NUM_RECORDS: u32 = 5;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 6;

/// One random batch: 0-2 updates, each to a random record with a random
/// full-width value (an `Update` always overwrites the whole record).
fn arb_batch() -> impl Strategy<Value = Vec<Update>> {
    let p = 1u32 << PLAINTEXT_BITS;
    prop::collection::vec(
        (
            0..NUM_RECORDS,
            prop::collection::vec(0..p, RECORD_CELLS as usize),
        ),
        0..3,
    )
    .prop_map(|ops| {
        ops.into_iter()
            .map(|(index, value)| Update { index, value })
            .collect()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// For every random sequence of batches, `suffix(record, t)` always
    /// equals the brute-force difference `DB_latest[record] -
    /// DB_t[record]`, for every record and every retained `t`.
    #[test]
    fn eq_4_running_sums_match_brute_force(batches in prop::collection::vec(arb_batch(), 0..10)) {
        let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0xABCD);
        let layout = Layout::new(NUM_RECORDS, RECORD_CELLS, 1).unwrap();
        let config = LweConfig::new(8, PLAINTEXT_BITS).unwrap();
        let db = Database::from_records(layout, &initial, PLAINTEXT_BITS).unwrap();
        let built = setup::<Frodo>(config, db, [1u8; 32]).unwrap();
        let (mut server, _public) = Server::new(built, 0);
        let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
        let mut index = ArchiveIndex::new(0);
        let bounds = TranscriptBounds {
            num_records: NUM_RECORDS,
            record_cells: RECORD_CELLS,
            plaintext_bits: PLAINTEXT_BITS,
        };

        for batch in &batches {
            oracle.apply(batch);
            let trans = server.apply_batch(batch).unwrap();
            index.ingest(&trans, &bounds).unwrap();
        }

        let latest = oracle.version();
        prop_assert_eq!(index.latest(), latest);
        for record in 0..NUM_RECORDS {
            for t in 0..=latest {
                let expected: Vec<(u32, i32)> = (0..RECORD_CELLS)
                    .filter_map(|cell| {
                        let at_t = i64::from(oracle.at(t, record)[cell as usize]);
                        let at_latest = i64::from(oracle.at(latest, record)[cell as usize]);
                        let diff = at_latest - at_t;
                        (diff != 0).then_some((cell, diff as i32))
                    })
                    .collect();
                let got = index.suffix(record, t).unwrap();
                prop_assert_eq!(got, expected, "record={} t={}", record, t);
            }
        }
    }
}
