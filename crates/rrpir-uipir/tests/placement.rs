//! §4.5 (where `Rewind` runs): server-side and client-side `Rewind` agree
//! bit for bit on the final decoded record, and the plain query path
//! structurally never carries the pin — only `Server::answer_rewound`'s
//! explicit `pin` argument does.

mod common;

use common::random_records;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::Frodo;
use rrpir_uipir::{Client, UipirError, Update};

const NUM_RECORDS: u32 = 8;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 8;

#[test]
fn server_side_rewind_equals_client_side() {
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        48,
        PLAINTEXT_BITS,
        &random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0xD00D),
        [8u8; 32],
    );
    let mut client = Client::<Frodo>::new(&public, 0);
    // Track pin 0 from the very start, matching the client's own pin —
    // the server can only track a pin from the moment it is current.
    server.track_pin(0).unwrap();

    for (index, value) in [
        (1u32, vec![11u32, 12, 13]),
        (4, vec![44, 45, 46]),
        (1, vec![100, 101, 102]),
    ] {
        let trans = server.apply_batch(&[Update { index, value }]).unwrap();
        client.apply_transcript(&trans).unwrap();
    }

    let mut rng = ChaCha20Rng::from_seed([21u8; 32]);
    for target in 0..NUM_RECORDS {
        let pending = client.query(target, &mut rng).unwrap();

        let plain_answer = server.answer(pending.query()).unwrap();
        let client_side = client.finish(&pending, &plain_answer).unwrap();

        let rewound_answer = server.answer_rewound(pending.query(), 0).unwrap();
        let server_side = client.finish_rewound(&pending, &rewound_answer).unwrap();

        assert_eq!(
            client_side, server_side,
            "target={target}: client-side and server-side Rewind must decode identically"
        );
    }
}

/// The plain query path (`Client::query` / `Server::answer` /
/// `Client::finish`) never carries the pin: two clients that differ only
/// in their pin produce byte-identical queries under the same
/// randomness. The pin reaches the server only through
/// `Server::answer_rewound`'s explicit `pin` argument.
#[test]
fn pin_leaks_only_via_server_side() {
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        48,
        PLAINTEXT_BITS,
        &random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0xFACE),
        [9u8; 32],
    );
    let mut client_fixed_pin = Client::<Frodo>::new(&public, 0);
    let mut client_moved_pin = Client::<Frodo>::new(&public, 0);

    let trans = server
        .apply_batch(&[Update {
            index: 2,
            value: vec![7u32, 8, 9],
        }])
        .unwrap();
    client_fixed_pin.apply_transcript(&trans).unwrap();
    client_moved_pin.apply_transcript(&trans).unwrap();
    client_moved_pin.move_pin_by_patch().unwrap();

    assert_ne!(
        client_fixed_pin.pin(),
        client_moved_pin.pin(),
        "sanity: the two clients must actually have different pins"
    );

    for target in 0..NUM_RECORDS {
        let mut rng_a = ChaCha20Rng::from_seed([55u8; 32]);
        let mut rng_b = ChaCha20Rng::from_seed([55u8; 32]);
        let pending_a = client_fixed_pin.query(target, &mut rng_a).unwrap();
        let pending_b = client_moved_pin.query(target, &mut rng_b).unwrap();
        assert_eq!(
            pending_a.query().as_slice(),
            pending_b.query().as_slice(),
            "target={target}: the query must not depend on the client's pin"
        );
    }
}

/// `read_at_pin_rewound` is `read_at_pin`'s server-side twin: both return
/// `D_{t̄}[i]`, and `finish_rewound` is exactly that plus `Replay`. Mixing
/// the placements -- rewinding twice, not at all, or to the wrong pin -- is
/// a typed error in every method, never a wrong record.
#[test]
fn read_at_pin_rewound_matches_read_at_pin_and_misuse_is_rejected() {
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        48,
        PLAINTEXT_BITS,
        &random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0xBEEF),
        [10u8; 32],
    );
    let mut client = Client::<Frodo>::new(&public, 0);
    server.track_pin(0).unwrap();
    for (index, value) in [(2u32, vec![1u32, 2, 3]), (2, vec![4, 5, 6])] {
        let trans = server.apply_batch(&[Update { index, value }]).unwrap();
        client.apply_transcript(&trans).unwrap();
    }

    let mut rng = ChaCha20Rng::from_seed([22u8; 32]);
    let pending = client.query(2, &mut rng).unwrap();
    let plain = server.answer(pending.query()).unwrap();
    let rewound = server.answer_rewound(pending.query(), 0).unwrap();
    assert_eq!(plain.rewound_to, None);
    assert_eq!(rewound.rewound_to, Some(0));

    assert_eq!(
        client.read_at_pin_rewound(&pending, &rewound).unwrap(),
        client.read_at_pin(&pending, &plain).unwrap(),
        "both placements recover D_pin[i]"
    );

    let double = UipirError::RewindPlacementMismatch {
        expected: None,
        got: Some(0),
    };
    assert_eq!(client.read_at_pin(&pending, &rewound).unwrap_err(), double);
    assert_eq!(client.finish(&pending, &rewound).unwrap_err(), double);
    let missing = UipirError::RewindPlacementMismatch {
        expected: Some(0),
        got: None,
    };
    assert_eq!(
        client.read_at_pin_rewound(&pending, &plain).unwrap_err(),
        missing
    );
    assert_eq!(
        client.finish_rewound(&pending, &plain).unwrap_err(),
        missing
    );

    // After a pin move, an answer the server rewound to the *old* pin is
    // not at the client's pin.
    client.move_pin_by_patch().unwrap();
    let pending = client.query(2, &mut rng).unwrap();
    let stale_pin = server.answer_rewound(pending.query(), 0).unwrap();
    assert_eq!(
        client.finish_rewound(&pending, &stale_pin).unwrap_err(),
        UipirError::RewindPlacementMismatch {
            expected: Some(2),
            got: Some(0),
        }
    );
}
