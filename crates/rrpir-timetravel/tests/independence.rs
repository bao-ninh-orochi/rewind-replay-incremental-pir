//! `as_of_at_current_equals_finish`: finishing as-of at the current
//! version equals the base construction's own `Client::finish` (to
//! `cur`), bit for bit — `finish_as_of` and `finish_current` are not a
//! second, divergent code path. `query_independent_of_target_version`:
//! the query bytes sent to the server never depend on which version the
//! caller will later ask for (paper §3.3/§6: `t` is a parameter only of
//! the local finishing step).

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::Frodo;
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{Client, Server, SetupPublic, Update};

const NUM_RECORDS: u32 = 5;
const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 8;

fn deployment(
    seed_records: u64,
    seed_lwe: [u8; 32],
) -> (Server<Frodo>, SetupPublic<Frodo>, Vec<u32>) {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, seed_records);
    let (server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        seed_lwe,
    );
    (server, public, initial)
}

#[test]
fn as_of_at_current_equals_finish() {
    let (mut server, public, _initial) = deployment(0x4444, [21u8; 32]);
    let client = Client::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([22u8; 32]);

    let trans = server
        .apply_batch(&[Update {
            index: 2,
            value: vec![7, 8],
        }])
        .unwrap();
    tt.apply_transcript(&trans).unwrap();

    let pending = tt.inner_mut().query(2, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();

    let via_finish = tt.inner().finish(&pending, &ans).unwrap();
    let via_as_of = tt
        .finish_as_of(&pending, &ans, tt.inner().version())
        .unwrap();
    let via_current = tt.finish_current(&pending, &ans).unwrap();
    assert_eq!(via_as_of, via_finish);
    assert_eq!(via_current, via_finish);
}

/// The query bytes sent to the server are bit-for-bit identical under the
/// same RNG regardless of which target version the caller will later
/// pass to `finish_as_of` — nothing about `t` is available until after
/// the server has already answered, so it cannot leak into `qu`.
#[test]
fn query_independent_of_target_version() {
    let (mut server, public, initial) = deployment(0x4445, [23u8; 32]);
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let batch = vec![Update {
        index: 1,
        value: vec![3, 4],
    }];
    oracle.apply(&batch);
    let trans = server.apply_batch(&batch).unwrap();

    // Two independently constructed clients, seeded identically -- only
    // the *later* choice of target version will ever differ between them.
    let client_a = Client::<Frodo>::new(&public, 0);
    let mut tt_a = TimeTravelClient::new(client_a);
    tt_a.apply_transcript(&trans).unwrap();
    let mut rng_a = ChaCha20Rng::from_seed([24u8; 32]);
    let pending_a = tt_a.inner_mut().query(1, &mut rng_a).unwrap();

    let client_b = Client::<Frodo>::new(&public, 0);
    let mut tt_b = TimeTravelClient::new(client_b);
    tt_b.apply_transcript(&trans).unwrap();
    let mut rng_b = ChaCha20Rng::from_seed([24u8; 32]);
    let pending_b = tt_b.inner_mut().query(1, &mut rng_b).unwrap();

    assert_eq!(
        pending_a.query().as_slice(),
        pending_b.query().as_slice(),
        "the query is drawn before t is ever chosen, so it cannot depend on it"
    );

    // Finishing the very same query/answer at two different targets
    // still gives the two distinct, correct values -- t only ever
    // affects the local finishing step, never the query itself.
    let ans = server.answer(pending_a.query()).unwrap();
    let at_0 = tt_a.finish_as_of(&pending_a, &ans, 0).unwrap();
    let at_1 = tt_a.finish_as_of(&pending_a, &ans, 1).unwrap();
    assert_eq!(at_0, oracle.at(0, 1));
    assert_eq!(at_1, oracle.at(1, 1));
}
