//! Retention (paper §6.3): pruning the archive advances the reach's
//! floor and forgets what came before it; an as-of query below the floor
//! is rejected; server-side pruning bounds what a joining client can
//! download. `deleted_value_readable_inside_window`: a "deleted" record
//! (overwritten to a sentinel — the base construction has no dedicated
//! erase primitive of its own) is still readable as of a version before
//! the delete, because a delete is public like any other mutation.

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::Frodo;
use rrpir_timetravel::{TimeTravelClient, TtError, VersionArchive};
use rrpir_uipir::{Client, Server, Update};

const NUM_RECORDS: u32 = 4;
const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 8;

fn setup_with_batches() -> (Server<Frodo>, TimeTravelClient<Client<Frodo>>, Oracle) {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x7777);
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        [51u8; 32],
    );
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let client = Client::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    for (index, value) in [
        (0u32, vec![1u32, 1]),
        (1, vec![2, 2]),
        (0, vec![3, 3]),
        (2, vec![4, 4]),
    ] {
        let batch = vec![Update { index, value }];
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        tt.apply_transcript(&trans).unwrap();
    }
    (server, tt, oracle)
}

#[test]
fn retention_floor_shrinks_reach_and_keeps_values_correct_inside_it() {
    let (server, mut tt, oracle) = setup_with_batches();
    assert_eq!(tt.reach(), 0..=4);

    tt.prune_before(2).unwrap();
    assert_eq!(tt.reach(), 2..=4, "the floor advances, the top does not");

    let mut rng = ChaCha20Rng::from_seed([52u8; 32]);
    let pending = tt.inner_mut().query(0, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();
    for t in 2..=4u32 {
        let got = tt.finish_as_of(&pending, &ans, t).unwrap();
        assert_eq!(got, oracle.at(t, 0), "t={t}");
    }
}

#[test]
fn retention_floor_errors_below_floor() {
    let (server, mut tt, _oracle) = setup_with_batches();
    tt.prune_before(2).unwrap();

    let mut rng = ChaCha20Rng::from_seed([53u8; 32]);
    let pending = tt.inner_mut().query(0, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();

    assert_eq!(
        tt.finish_as_of(&pending, &ans, 0).unwrap_err(),
        TtError::VersionOutOfReach {
            requested: 0,
            floor: 2,
            latest: 4
        }
    );
    assert_eq!(
        tt.finish_as_of(&pending, &ans, 5).unwrap_err(),
        TtError::VersionOutOfReach {
            requested: 5,
            floor: 2,
            latest: 4
        }
    );
}

/// A retention floor can only move forward, and never past what the
/// client has actually reached.
#[test]
fn retention_floor_is_monotonic_and_bounded_by_the_current_version() {
    let (_server, mut tt, _oracle) = setup_with_batches();
    tt.prune_before(3).unwrap();
    tt.prune_before(1).unwrap(); // backward: a no-op, not an error
    assert_eq!(*tt.reach().start(), 3);

    assert_eq!(
        tt.prune_before(9).unwrap_err(),
        TtError::VersionOutOfReach {
            requested: 9,
            floor: 3,
            latest: 4
        }
    );
}

/// Server-side retention bounds what a *joining* client can download: an
/// archive pruned before `v` can no longer serve `since` for a version
/// that already fell below the new floor.
#[test]
fn retention_floor_bounds_a_joining_client() {
    let mut archive = VersionArchive::new(0);
    let (mut server, _public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x7778),
        [54u8; 32],
    );
    for (index, value) in [(0u32, vec![1u32, 1]), (1, vec![2, 2]), (2, vec![3, 3])] {
        let trans = server.apply_batch(&[Update { index, value }]).unwrap();
        archive.push(trans).unwrap();
    }
    archive.prune_before(2);

    assert_eq!(
        archive.since(0).unwrap_err(),
        TtError::VersionOutOfReach {
            requested: 0,
            floor: 2,
            latest: 3
        },
        "a client that only reached version 0 can no longer catch up through this archive"
    );
    assert_eq!(
        archive.since(2).unwrap().len(),
        1,
        "still serves everything from the new floor onward"
    );
}

/// §6.3: a "delete" is just a public mutation like any other, so its
/// transcript entry carries the old value — an as-of query strictly
/// before the delete still returns it.
#[test]
fn deleted_value_readable_inside_window() {
    let (mut server, mut tt, oracle) = setup_with_batches();
    let target = 0u32;
    let value_before_delete = oracle.get(target).to_vec();
    let delete_version = oracle.version();

    // "Delete" record 0 by overwriting it to the agreed all-zero
    // sentinel -- the base construction has no separate delete op.
    let trans = server
        .apply_batch(&[Update {
            index: target,
            value: vec![0, 0],
        }])
        .unwrap();
    tt.apply_transcript(&trans).unwrap();

    let mut rng = ChaCha20Rng::from_seed([55u8; 32]);
    let pending = tt.inner_mut().query(target, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();

    let at_cur = tt
        .finish_as_of(&pending, &ans, tt.inner().version())
        .unwrap();
    assert_eq!(at_cur, vec![0, 0], "the record now reads as deleted at cur");

    let at_before = tt.finish_as_of(&pending, &ans, delete_version).unwrap();
    assert_eq!(
        at_before, value_before_delete,
        "an as-of query from before the delete still returns the old value: no erasure"
    );
}
