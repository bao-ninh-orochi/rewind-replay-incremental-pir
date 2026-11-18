//! ONR-005 (untrusted input) at the `TimeTravelClient` level:
//! `version_errors` — a target version outside the current reach is
//! rejected with a typed error through the full query/answer/finish_as_of
//! path (`t > k` and `t < floor`), not just at the `ArchiveIndex` unit
//! level. (`ingest_rejects_out_of_order_transcripts` lives as a unit test
//! next to `ArchiveIndex::ingest` itself — see `src/index.rs`.)

mod common;

use common::random_records;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::Frodo;
use rrpir_timetravel::{TimeTravelClient, TtError};
use rrpir_uipir::{Client, TranscriptBounds, Update};

const NUM_RECORDS: u32 = 3;
const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 8;

/// `t > k` (the future) and `t < floor` (already pruned) are both
/// rejected with `VersionOutOfReach`, and the client remains fully usable
/// afterward — the error is about the requested version, not the
/// client's own state.
#[test]
fn version_errors() {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x9999);
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        [71u8; 32],
    );
    let client = Client::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);

    let trans = server
        .apply_batch(&[Update {
            index: 0,
            value: vec![1, 1],
        }])
        .unwrap();
    tt.apply_transcript(&trans).unwrap();
    tt.prune_before(1).unwrap();

    let mut rng = ChaCha20Rng::from_seed([72u8; 32]);
    let pending = tt.inner_mut().query(0, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();

    assert_eq!(
        tt.finish_as_of(&pending, &ans, 5).unwrap_err(),
        TtError::VersionOutOfReach {
            requested: 5,
            floor: 1,
            latest: 1
        },
        "t > k must be rejected"
    );
    assert_eq!(
        tt.finish_as_of(&pending, &ans, 0).unwrap_err(),
        TtError::VersionOutOfReach {
            requested: 0,
            floor: 1,
            latest: 1
        },
        "t < floor must be rejected"
    );
    // The valid boundary (t == floor == latest here) still works, and so
    // does everything else -- rejecting one bad `t` does not poison the
    // client.
    assert!(tt.finish_as_of(&pending, &ans, 1).is_ok());
    assert!(tt.finish_current(&pending, &ans).is_ok());
    assert!(tt.history(&pending, &ans).is_ok());
}

/// Audit C1 5(d): after a pin move the client's `F` restarts from zero but
/// the archive index's running sums do not, so a *canonical* transcript can
/// pass `Staleness::apply` (sum relative to the pin) and fail
/// `ArchiveIndex::ingest` (sum relative to the archive base). That used to
/// panic in an `.expect` with `inner` already advanced. It must instead be
/// a typed error that leaves the whole client unchanged.
#[test]
fn malformed_transcript_after_a_pin_move_is_a_typed_error_and_changes_nothing() {
    let initial = [1u32, 2, 3, 4, 5, 6];
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS, // p = 2^8
        &initial,
        [73u8; 32],
    );
    let mut tt = TimeTravelClient::new(Client::<Frodo>::new(&public, 0));

    // v1: cell (0,0) 1 -> 200, i.e. gamma = +199.
    let t1 = server
        .apply_batch(&[Update {
            index: 0,
            value: vec![200, 2],
        }])
        .unwrap();
    tt.apply_transcript(&t1).unwrap();
    // Move the pin to v1: F = empty, but the archive's running sum at
    // (0,0) stays +199 relative to its base (version 0).
    tt.inner_mut().move_pin_by_patch().unwrap();

    // Canonical wire bytes for v2 = { +100 @ (0,0) }: RRT1, version 2,
    // one group, record 0, one cell, cell 0, zigzag(+100) = 0xC8 0x01.
    // Alone it is fine against the new pin (100 < p); on top of the
    // archive's +199 it is 299 >= p = 256, which no honest history gives.
    let bytes = [
        0x52, 0x52, 0x54, 0x31, 0x02, 0x01, 0x00, 0x01, 0x00, 0xC8, 0x01,
    ];
    let bounds = TranscriptBounds {
        num_records: NUM_RECORDS,
        record_cells: RECORD_CELLS,
        plaintext_bits: PLAINTEXT_BITS,
    };
    let bad = rrpir_uipir::decode(&bytes, &bounds).unwrap();

    let err = tt.apply_transcript(&bad).unwrap_err();
    assert_eq!(err, TtError::RunningSumOutOfRange { record: 0, cell: 0 });

    // Nothing moved: not the inner client, not the index, not the reach.
    assert_eq!(tt.inner().version(), 1);
    assert_eq!(tt.inner().pin(), 1);
    assert_eq!(tt.reach(), 0..=1);

    // And the client is still usable: the server's real v2 applies.
    let t2 = server
        .apply_batch(&[Update {
            index: 1,
            value: vec![9, 9],
        }])
        .unwrap();
    tt.apply_transcript(&t2).unwrap();
    assert_eq!(tt.reach(), 0..=2);
}
