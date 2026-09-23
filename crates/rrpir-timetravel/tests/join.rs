//! `join_with_archive`: a client that joins partway through the update
//! stream — a fresh hint pinned at `k0` plus the server's archive
//! transcripts `base+1..=k0` — reaches exactly `[base, k0]` and answers
//! as-of queries correctly throughout, exactly as a client that had been
//! there from the start would (paper §6.3, "joining client").

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, setup};
use rrpir_timetravel::{TimeTravelClient, VersionArchive};
use rrpir_uipir::{Client, SetupPublic, Update};

const NUM_RECORDS: u32 = 4;
const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 8;
const SEED: [u8; 32] = [61u8; 32];

#[test]
fn join_with_archive() {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x8888);
    let (mut server, _public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        SEED,
    );
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let mut archive = VersionArchive::new(0);

    // The server (and the update stream) runs ahead to k0 = 3 before the
    // join.
    for (index, value) in [(0u32, vec![1u32, 1]), (1, vec![2, 2]), (2, vec![3, 3])] {
        let batch = vec![Update { index, value }];
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        archive.push(trans).unwrap();
    }
    let k0 = server.version();
    assert_eq!(k0, 3);
    let base = 1u32; // the join reaches back only to version 1, not all the way to 0

    // The joining client downloads a hint pinned at k0 (built here from
    // the real database at k0, standing in for "the server's current
    // hint at the moment of the join") plus the archive slice base+1..=k0.
    let mut flat = Vec::with_capacity((NUM_RECORDS * RECORD_CELLS) as usize);
    for i in 0..NUM_RECORDS {
        flat.extend_from_slice(oracle.at(k0, i));
    }
    let layout = Layout::new(NUM_RECORDS, RECORD_CELLS, 1).unwrap();
    let config = LweConfig::new(32, PLAINTEXT_BITS).unwrap();
    let joined_db = Database::from_records(layout, &flat, PLAINTEXT_BITS).unwrap();
    let joined_setup = setup::<Frodo>(config, joined_db, SEED).unwrap();
    let joined_public = SetupPublic {
        params: joined_setup.params,
        hint: joined_setup.hint,
    };
    let joiner = Client::<Frodo>::new(&joined_public, k0);

    let slice = archive.since(base).unwrap();
    let mut tt = TimeTravelClient::join(joiner, base, slice).unwrap();
    assert_eq!(tt.reach(), base..=k0);

    // Extend past the join point with an ordinary batch, then verify
    // as-of queries throughout the whole reach, for every record.
    let batch = vec![Update {
        index: 1,
        value: vec![9, 9],
    }];
    oracle.apply(&batch);
    let trans = server.apply_batch(&batch).unwrap();
    tt.apply_transcript(&trans).unwrap();
    assert_eq!(tt.reach(), base..=oracle.version());

    let mut rng = ChaCha20Rng::from_seed([62u8; 32]);
    for record in 0..NUM_RECORDS {
        let pending = tt.inner_mut().query(record, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        for t in base..=oracle.version() {
            let got = tt.finish_as_of(&pending, &ans, t).unwrap();
            assert_eq!(got, oracle.at(t, record), "record={record} t={t}");
        }
    }
}
