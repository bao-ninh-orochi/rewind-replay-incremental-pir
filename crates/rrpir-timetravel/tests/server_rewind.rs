//! The as-of path for *server-side* `Rewind` (§4.5): when the client sends
//! its pin and the server answers with `Server::answer_rewound`, the answer
//! is already at the pin, so the time-travel client must run `Recover` and
//! its bounded `Replay` only -- rewinding again client-side, or reading the
//! answer as if it were still at `cur`, silently decodes a wrong record
//! (audit C1 5(b): `finish_current` returned `[91, 92]` for a true
//! `[90, 91]`, `finish_as_of(0)` returned `[4, 5]` for `[3, 4]`).
//!
//! `*_rewound` methods read the server-rewound answer at every retained
//! version and agree with the client-rewind methods and the oracle, with
//! the pin never moved and moved (by patch); and using the wrong kind of
//! method for an answer is a typed error, never a wrong value.

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::Frodo;
use rrpir_timetravel::{TimeTravelClient, TtError};
use rrpir_uipir::{Client, UipirError, Update};

const NUM_RECORDS: u32 = 4;
const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 8;

type Tt = TimeTravelClient<Client<Frodo>>;

/// Deploy, run three batches on record 1 (server tracking the client's pin
/// throughout), optionally moving the pin by patch after batch 2, and
/// return everything a test needs.
fn scenario(move_pin: bool) -> (rrpir_uipir::Server<Frodo>, Tt, Oracle, ChaCha20Rng) {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x5151);
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        [81u8; 32],
    );
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let mut tt = TimeTravelClient::new(Client::<Frodo>::new(&public, 0));
    server.track_pin(0).unwrap();

    for (n, value) in [vec![5u32, 6], vec![7, 8], vec![9, 10]]
        .into_iter()
        .enumerate()
    {
        let batch = vec![Update { index: 1, value }];
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        tt.apply_transcript(&trans).unwrap();
        if move_pin && n == 1 {
            // Pin 0 -> 2: the client patches its hint; the server starts
            // tracking the new pin (it can only start at its own version).
            tt.move_pin_by_patch().unwrap();
            server.track_pin(2).unwrap();
        }
    }
    let rng = ChaCha20Rng::from_seed([82u8; 32]);
    (server, tt, oracle, rng)
}

#[test]
fn server_rewound_answer_reads_correctly_at_every_version() {
    for move_pin in [false, true] {
        let (server, mut tt, oracle, mut rng) = scenario(move_pin);
        let pin = tt.inner().pin().unwrap();
        assert_eq!(pin, if move_pin { 2 } else { 0 });

        let pending = tt.query(1, &mut rng).unwrap();
        let rewound = server.answer_rewound(pending.query(), pin).unwrap();
        let plain = server.answer(pending.query()).unwrap();

        for t in tt.reach() {
            let server_side = tt.finish_as_of_rewound(&pending, &rewound, t).unwrap();
            assert_eq!(server_side, oracle.at(t, 1), "move_pin={move_pin} t={t}");
            // Exactly what the client-rewind path computes from a plain answer.
            assert_eq!(
                server_side,
                tt.finish_as_of(&pending, &plain, t).unwrap(),
                "move_pin={move_pin} t={t}"
            );
        }
        assert_eq!(
            tt.finish_current_rewound(&pending, &rewound).unwrap(),
            oracle.get(1),
            "move_pin={move_pin}"
        );
        assert_eq!(
            tt.history_rewound(&pending, &rewound).unwrap(),
            tt.history(&pending, &plain).unwrap(),
            "move_pin={move_pin}"
        );
    }
}

/// The audit's reproduction: a server-rewound answer fed to the
/// client-rewind methods (a double Rewind) and a plain answer fed to the
/// `*_rewound` methods must both be rejected, as must an answer the server
/// rewound to a pin other than the client's.
#[test]
fn rewind_placement_misuse_is_a_typed_error() {
    let (server, mut tt, _oracle, mut rng) = scenario(true); // client pin = 2
    let pending = tt.query(1, &mut rng).unwrap();
    let rewound = server.answer_rewound(pending.query(), 2).unwrap();
    let plain = server.answer(pending.query()).unwrap();

    let double = TtError::Uipir(UipirError::RewindPlacementMismatch {
        expected: None,
        got: Some(2),
    });
    assert_eq!(tt.finish_current(&pending, &rewound).unwrap_err(), double);
    assert_eq!(tt.finish_as_of(&pending, &rewound, 0).unwrap_err(), double);
    assert_eq!(tt.history(&pending, &rewound).unwrap_err(), double);

    let missing = TtError::Uipir(UipirError::RewindPlacementMismatch {
        expected: Some(2),
        got: None,
    });
    assert_eq!(
        tt.finish_current_rewound(&pending, &plain).unwrap_err(),
        missing
    );
    assert_eq!(
        tt.finish_as_of_rewound(&pending, &plain, 0).unwrap_err(),
        missing
    );
    assert_eq!(tt.history_rewound(&pending, &plain).unwrap_err(), missing);

    // The server also tracks pin 0 (from `scenario`); an answer rewound to
    // it is not at the client's pin 2.
    let wrong_pin = server.answer_rewound(pending.query(), 0).unwrap();
    assert_eq!(
        tt.finish_as_of_rewound(&pending, &wrong_pin, 0)
            .unwrap_err(),
        TtError::Uipir(UipirError::RewindPlacementMismatch {
            expected: Some(2),
            got: Some(0),
        })
    );
}

/// The batch bounds still apply: a target outside the reach is
/// `VersionOutOfReach` for the server-rewound path too.
#[test]
fn server_rewound_as_of_respects_reach() {
    let (server, mut tt, _oracle, mut rng) = scenario(false);
    let pending = tt.query(1, &mut rng).unwrap();
    let rewound = server.answer_rewound(pending.query(), 0).unwrap();
    assert_eq!(
        tt.finish_as_of_rewound(&pending, &rewound, 9).unwrap_err(),
        TtError::VersionOutOfReach {
            requested: 9,
            floor: 0,
            latest: 3
        }
    );
}
