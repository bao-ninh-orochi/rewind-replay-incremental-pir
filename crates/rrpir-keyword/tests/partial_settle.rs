//! Partial settles through the keyword client (N1 R1/R3): a segment's
//! hint may be settled cell by cell between blocks; every segment keeps
//! decoding, and every key ever seen reads back correctly at every version
//! of the window (`finish_as_of`, and `history` from one query), because an
//! as-of read uses each segment's `F` and the archive suffix, never a pin.
//!
//! The settles are real: each one picks about half of a segment's stale
//! cells, the test asserts that the keyword client's pin disappeared at
//! least once (no single version), and that a whole-state move is not
//! needed to restore decoding.

mod common;

use common::{RandomOps, apply_item, deploy, small_config};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordError, KeywordItem, KeywordScheme};
use rrpir_lwe::{Frodo, LweScheme, Simple};
use rrpir_uipir::CellId;
use segmented_cuckoo::Segmented2aryScheme;

fn run<C: KeywordScheme, S: LweScheme>(lwe_dim: u32, seed: u8) {
    let config = small_config(8, 4, lwe_dim);
    let mut rng = ChaCha20Rng::from_seed([seed; 32]);
    let (mut server, public, mut oracle) = deploy::<C, S, _>(config, Vec::new(), &mut rng);
    let mut client = KeywordClient::<S>::new(&public);
    let value_len = server.cuckoo_params().value_size_in_bytes();
    let mut generator = RandomOps::new(value_len);
    let mut dice = seed as u64 | 1;
    let mut roll = move || {
        dice ^= dice << 13;
        dice ^= dice >> 7;
        dice ^= dice << 17;
        dice
    };
    let mut no_pin_events = 0;
    let mut settled_cells = 0usize;

    for step in 0..20usize {
        let ops = generator.random_block(&mut rng, 3);
        let item = server.apply_block(&ops, &mut rng).unwrap();
        let rebuilt = matches!(item, KeywordItem::Rebuild { .. });
        if rebuilt {
            oracle.mark_rebuild();
        }
        oracle.apply_block(&ops);
        apply_item(&mut client, &item, step);

        // Settle about half of each segment's stale cells.
        for segment in 0..server.cuckoo_params().arity() {
            let cells: Vec<CellId> = client
                .segment_staleness(segment)
                .unwrap()
                .to_cell_deltas()
                .into_iter()
                .filter(|_| roll() % 2 == 0)
                .map(|d| CellId {
                    record: d.record,
                    cell: d.cell,
                })
                .collect();
            settled_cells += cells.len();
            client.settle_cells(segment, &cells).unwrap();
        }
        if client.pin().is_none() {
            no_pin_events += 1;
        }

        if step % 4 == 3 {
            check_everything(&mut client, &server, &oracle, &generator, &mut rng);
        }
    }
    check_everything(&mut client, &server, &oracle, &generator, &mut rng);
    assert!(
        settled_cells > 0,
        "non-vacuity: some cells must have been settled"
    );
    assert!(
        no_pin_events > 0,
        "non-vacuity: a partial settle must have left no single pin"
    );
    let arity = server.cuckoo_params().arity();
    assert!(matches!(
        client.settle_cells(arity, &[]),
        Err(KeywordError::SegmentOutOfRange { .. })
    ));
}

fn check_everything<S: LweScheme, C: KeywordScheme>(
    client: &mut KeywordClient<S>,
    server: &rrpir_keyword::KeywordServer<C, S>,
    oracle: &common::Oracle,
    generator: &RandomOps,
    rng: &mut ChaCha20Rng,
) {
    let reach = client.reach();
    let mut present = 0usize;
    for key in generator.all_ever() {
        let pending = client.query(key, rng).unwrap();
        let answer = server.answer(&pending.to_query()).unwrap();
        for t in reach.clone() {
            let got = client.finish_as_of(&pending, &answer, t).unwrap();
            assert_eq!(got, oracle.value_at(t, key), "key {key:?} at version {t}");
            present += usize::from(got.is_some());
        }
        for (t, value) in client.history(&pending, &answer).unwrap() {
            assert_eq!(
                value,
                oracle.value_at(t, key),
                "history: key {key:?} at version {t}"
            );
        }
    }
    assert!(
        present > 0,
        "non-vacuity: some key must be present at some version"
    );
}

#[test]
fn keyword_as_of_and_history_survive_partial_settles_frodo() {
    run::<Segmented2aryScheme, Frodo>(64, 51);
}

#[test]
fn keyword_as_of_and_history_survive_partial_settles_simple() {
    run::<Segmented2aryScheme, Simple>(64, 52);
}
