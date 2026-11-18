//! Time travel with the storage guard active (N1 R2 "Remarks", R3): the
//! guard settles the oldest stale cells inside `apply_transcript`, which
//! moves cells from `F` into the hint but never touches the archive, so
//! `D_t[i] = D̄[i] + F[i] − F_{t→k}[i]` must keep holding at every version of
//! the window, for fresh and precomputed queries, and `history` agrees.

mod common;

use common::Oracle;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, LweScheme, Simple, setup};
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{Client, Server, StorageGuard, Update};

const PLAINTEXT_BITS: u32 = 8;
const RECORD_CELLS: u32 = 2;

fn value(round: u32, record: u32) -> Vec<u32> {
    (0..RECORD_CELLS)
        .map(|cell| {
            (round.wrapping_mul(37) + record.wrapping_mul(11) + cell)
                .wrapping_mul(13)
                .wrapping_add(5)
                % (1 << PLAINTEXT_BITS)
        })
        .collect()
}

fn run<S: LweScheme>(num_records: u32, seed: u64, cap: usize) {
    let layout = Layout::for_scheme::<S>(num_records, RECORD_CELLS).unwrap();
    let config = LweConfig::new(40, PLAINTEXT_BITS).unwrap();
    let initial: Vec<u32> = (0..num_records).flat_map(|r| value(100 + r, r)).collect();
    let db = Database::from_records(layout, &initial, PLAINTEXT_BITS).unwrap();
    let (mut server, public) = Server::new(setup::<S>(config, db, [seed as u8; 32]).unwrap(), 0);
    let mut oracle = Oracle::new(&initial, num_records, RECORD_CELLS);
    let mut client = Client::<S>::new(&public, 0);
    client.set_storage_guard(Some(StorageGuard::new(cap)));
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([seed as u8 ^ 0x2B; 32]);
    let mut runs = 0;

    for round in 1..=8u32 {
        let batch: Vec<Update> = (0..num_records)
            .filter(|r| (r + round) % 3 != 0)
            .map(|index| Update {
                index,
                value: value(round, index),
            })
            .collect();
        oracle.apply(&batch);
        tt.apply_transcript(&server.apply_batch(&batch).unwrap())
            .unwrap();
        assert!(tt.inner().staleness().support() <= cap);
        runs = tt.inner().guard_totals().runs;
        let cur = tt.inner().version();
        for record in 0..num_records {
            if record % 2 == 1 {
                tt.prepare(1, &mut rng);
            }
            let pending = tt.query(record, &mut rng).unwrap();
            let ans = server.answer(pending.query()).unwrap();
            for t in *tt.reach().start()..=*tt.reach().end() {
                assert_eq!(
                    tt.finish_as_of(&pending, &ans, t).unwrap(),
                    oracle.at(t, record),
                    "record={record} t={t} cur={cur}"
                );
            }
            for (t, v) in tt.history(&pending, &ans).unwrap() {
                assert_eq!(v, oracle.at(t, record), "history record={record} t={t}");
            }
        }
    }
    assert!(runs >= 3, "non-vacuity: guard ran {runs} times");
}

#[test]
fn as_of_stays_correct_while_the_guard_settles() {
    run::<Frodo>(8, 1, 5);
    run::<Simple>(18, 2, 9);
}
