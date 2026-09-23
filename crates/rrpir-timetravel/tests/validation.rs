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
use rrpir_uipir::{Client, Update};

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
