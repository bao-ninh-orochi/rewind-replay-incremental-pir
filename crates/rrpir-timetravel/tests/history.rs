//! `history_matches_reference` / `one_query_reads_every_version`: from a
//! single query, `TimeTravelClient::history` recovers a record's value at
//! the reach's floor and at every version where it changed (paper
//! §6.1's footnote, "one query yields the whole retained history").

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::Frodo;
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{Client, Server, Update};

const NUM_RECORDS: u32 = 4;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 8;

fn history_setup() -> (Server<Frodo>, TimeTravelClient<Client<Frodo>>, Oracle) {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x5555);
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        [31u8; 32],
    );
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let client = Client::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);

    for (index, value) in [
        (2u32, vec![1u32, 1, 1]),
        (0, vec![9, 9, 9]),
        (2, vec![2, 2, 2]),
        (2, vec![2, 2, 2]), // repeats the previous value: no real change
        (2, vec![3, 3, 3]),
    ] {
        let batch = vec![Update { index, value }];
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        tt.apply_transcript(&trans).unwrap();
    }
    (server, tt, oracle)
}

#[test]
fn history_matches_reference() {
    let (server, mut tt, oracle) = history_setup();
    let mut rng = ChaCha20Rng::from_seed([32u8; 32]);
    let record = 2u32;
    let pending = tt.inner_mut().query(record, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();
    let history = tt.history(&pending, &ans).unwrap();

    // Expected: the floor's value, plus every version where record 2's
    // value actually differs from the one before it (a batch that
    // repeats the same value contributes no entry — its transcript has
    // no entries for this record at all, so the index never sees it).
    let floor = *tt.reach().start();
    let mut expected = vec![(floor, oracle.at(floor, record).to_vec())];
    for v in (floor + 1)..=oracle.version() {
        if oracle.at(v, record) != oracle.at(v - 1, record) {
            expected.push((v, oracle.at(v, record).to_vec()));
        }
    }
    assert_eq!(history, expected);
}

/// From exactly one query/answer pair, every retained version of the
/// record can be read via `finish_as_of` — no second query needed.
#[test]
fn one_query_reads_every_version() {
    let (server, mut tt, oracle) = history_setup();
    let mut rng = ChaCha20Rng::from_seed([33u8; 32]);
    let record = 0u32;
    let pending = tt.inner_mut().query(record, &mut rng).unwrap(); // the one query
    let ans = server.answer(pending.query()).unwrap(); // the one answer

    for t in *tt.reach().start()..=*tt.reach().end() {
        let got = tt.finish_as_of(&pending, &ans, t).unwrap();
        assert_eq!(got, oracle.at(t, record), "t={t}");
    }
}

/// `replay_to` is exactly step 4 of `finish_as_of`: given the record's
/// value at the pin (`read_at_pin`), it lands on the same value as
/// `finish_as_of` at every retained version, and rejects a malformed
/// caller-supplied input with a typed error instead of panicking.
#[test]
fn replay_to_matches_finish_as_of_and_rejects_bad_input() {
    let (server, mut tt, oracle) = history_setup();
    let mut rng = ChaCha20Rng::from_seed([34u8; 32]);
    let record = 2u32;
    let pending = tt.inner_mut().query(record, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();
    let v_pin = tt.inner().read_at_pin(&pending, &ans).unwrap();

    for t in tt.reach() {
        let stepped = tt.replay_to(record, &v_pin, t).unwrap();
        assert_eq!(
            stepped,
            tt.finish_as_of(&pending, &ans, t).unwrap(),
            "t={t}"
        );
        assert_eq!(stepped, oracle.at(t, record).to_vec(), "t={t}");
    }

    let short = &v_pin[..v_pin.len() - 1];
    assert!(tt.replay_to(record, short, oracle.version()).is_err());
    assert!(tt.replay_to(NUM_RECORDS, &v_pin, oracle.version()).is_err());
    assert!(tt.replay_to(record, &v_pin, oracle.version() + 1).is_err());
}
