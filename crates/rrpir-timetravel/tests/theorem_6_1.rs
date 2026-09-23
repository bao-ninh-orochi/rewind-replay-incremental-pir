//! Theorem 6.1 (as-of correctness): `TimeTravelClient::finish_as_of(p, a,
//! t)` outputs `DB_t[i]` exactly, for every record and every retained
//! version `t` — checked against a reference model that stores every
//! `DB_t` directly. Run once at a toy LWE dimension (many batches, many
//! records) and once at the deployed dimension (`n = 1566`, Frodo).

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::Frodo;
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{Client, Update};

const NUM_RECORDS: u32 = 6;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 8;

#[test]
fn theorem_6_1_as_of_correct_for_every_version() {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x1111);
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        [11u8; 32],
    );
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let client = Client::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([12u8; 32]);

    // A handful of batches of varying shape: single updates, an empty
    // batch, and a multi-record batch.
    let plans: [&[(u32, &[u32])]; 5] = [
        &[(1, &[9, 9, 9])],
        &[],
        &[(0, &[1, 2, 3]), (4, &[5, 6, 7])],
        &[(1, &[0, 0, 0])],
        &[(5, &[8, 8, 8]), (1, &[3, 3, 3])],
    ];
    for plan in plans {
        let batch: Vec<Update> = plan
            .iter()
            .map(|&(index, value)| Update {
                index,
                value: value.to_vec(),
            })
            .collect();
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        tt.apply_transcript(&trans).unwrap();
    }

    // One query per record; from it alone, check every retained version.
    for record in 0..NUM_RECORDS {
        let pending = tt.inner_mut().query(record, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        for t in 0..=oracle.version() {
            let got = tt.finish_as_of(&pending, &ans, t).unwrap();
            assert_eq!(got, oracle.at(t, record), "record={record} t={t}");
        }
    }
}

/// The deployed-`n` gate (S4's rules): the same correctness claim, once
/// at `n = 1566` (Frodo), not just at toy dimensions.
#[test]
fn theorem_6_1_as_of_correct_for_every_version_deployed_n() {
    use rrpir_lwe::{DEFAULT_KAPPA, Database, index_pir_params, setup};
    use rrpir_uipir::Server;

    let num_records = 6u32;
    let record_bits = 24u32;
    let (config, layout) =
        index_pir_params::<Frodo>(1566, num_records, record_bits, DEFAULT_KAPPA).unwrap();
    let pb = config.plaintext_bits();
    let w = layout.record_cells();

    let initial = random_records(num_records * w, pb, 0x2222_3333);
    let db = Database::from_records(layout, &initial, pb).unwrap();
    let built = setup::<Frodo>(config, db, [13u8; 32]).unwrap();
    let (mut server, public) = Server::new(built, 0);
    let mut oracle = Oracle::new(&initial, num_records, w);
    let client = Client::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([14u8; 32]);

    for round in 0..6u32 {
        let index = round % num_records;
        let value: Vec<u32> = (0..w).map(|k| (round * 7 + k) % (1 << pb)).collect();
        let batch = vec![Update { index, value }];
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        tt.apply_transcript(&trans).unwrap();
    }

    for record in 0..num_records {
        let pending = tt.inner_mut().query(record, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        for t in 0..=oracle.version() {
            let got = tt.finish_as_of(&pending, &ans, t).unwrap();
            assert_eq!(got, oracle.at(t, record), "record={record} t={t}");
        }
    }
}
