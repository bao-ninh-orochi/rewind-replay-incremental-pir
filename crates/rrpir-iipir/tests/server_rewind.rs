//! Server-side `Rewind` through the IIPIR: `IncServer` forwards
//! `track_pin`/`untrack_pin`/`answer_rewound`, `IncClient::finish_rewound`
//! decodes the result (with the `⊥` decode), and the pin bookkeeping across
//! the two resize modes is as documented -- a `Rebuild` replaces the inner
//! server and so drops every tracked pin, an `AppendRows` growth keeps them.

mod common;

use common::random_value;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_iipir::{IipirError, IncClient, IncOp, ResizeMode};
use rrpir_lwe::Frodo;
use rrpir_uipir::UipirError;

const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 4; // p = 16
const LWE_DIM: u32 = 16;

fn deploy(mode: ResizeMode) -> (rrpir_iipir::IncServer<Frodo>, IncClient<Frodo>, ChaCha20Rng) {
    let initial = vec![None, Some(vec![3, 4]), None, Some(vec![7, 8])];
    let (server, public) = common::setup_iipir::<Frodo>(
        LWE_DIM,
        4,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        mode,
        None,
        [41u8; 32],
    );
    let client = IncClient::<Frodo>::new(&public, 0);
    (server, client, ChaCha20Rng::from_seed([42u8; 32]))
}

#[test]
fn answer_rewound_decodes_like_the_client_side_path_including_bottom() {
    let (mut server, mut client, mut rng) = deploy(ResizeMode::Rebuild);
    server.track_pin(0).unwrap();
    let outcome = server
        .apply(
            &[
                IncOp::Update {
                    slot: 1,
                    value: vec![9, 9],
                },
                IncOp::Delete { slot: 3 },
            ],
            &mut rng,
        )
        .unwrap();
    for item in &outcome.items {
        client.apply(item).unwrap();
    }

    for (slot, want) in [(0u32, None), (1, Some(vec![9, 9])), (2, None), (3, None)] {
        let pending = client.query(slot, &mut rng).unwrap();
        let rewound = server.answer_rewound(pending.query(), 0).unwrap();
        let plain = server.answer(pending.query()).unwrap();
        assert_eq!(client.finish_rewound(&pending, &rewound).unwrap(), want);
        assert_eq!(client.finish(&pending, &plain).unwrap(), want);
    }

    // Untracking makes the server refuse, with a typed error.
    server.untrack_pin(0);
    let pending = client.query(1, &mut rng).unwrap();
    assert_eq!(
        server.answer_rewound(pending.query(), 0).unwrap_err(),
        IipirError::Uipir(UipirError::PinNotTracked { pin: 0 })
    );
}

/// A `Rebuild` resize replaces the inner server, so the tracked pin is
/// gone and must be re-tracked at the resize's version.
#[test]
fn rebuild_drops_tracked_pins_and_append_rows_keeps_them() {
    for mode in [ResizeMode::Rebuild, ResizeMode::AppendRows { max_rows: 16 }] {
        let (mut server, mut client, mut rng) = deploy(mode);
        server.track_pin(0).unwrap();
        // Five inserts into a 4-slot deployment force a resize.
        let batch: Vec<IncOp> = (0..5)
            .map(|i| IncOp::Insert {
                value: random_value(RECORD_CELLS, PLAINTEXT_BITS, i),
            })
            .collect();
        let outcome = server.apply(&batch, &mut rng).unwrap();
        for item in &outcome.items {
            client.apply(item).unwrap();
        }
        assert!(server.capacity() > 4);

        let pending = client.query(1, &mut rng).unwrap();
        let answer = server.answer_rewound(pending.query(), 0);
        match mode {
            ResizeMode::Rebuild => {
                assert_eq!(
                    answer.unwrap_err(),
                    IipirError::Uipir(UipirError::PinNotTracked { pin: 0 }),
                    "a rebuild drops every tracked pin"
                );
                // To use server-side Rewind again the client moves its pin
                // to the server's current version (it can only start
                // tracking a pin at its own version) and the server tracks
                // that new pin.
                client.inner_mut().move_pin_by_patch().unwrap();
                let pin = client.inner().pin().unwrap();
                assert_eq!(pin, server.version());
                server.track_pin(pin).unwrap();
                let pending = client.query(1, &mut rng).unwrap();
                let answer = server.answer_rewound(pending.query(), pin).unwrap();
                assert!(client.finish_rewound(&pending, &answer).is_ok());
            }
            ResizeMode::AppendRows { .. } => {
                let answer = answer.unwrap();
                assert!(client.finish_rewound(&pending, &answer).is_ok());
            }
        }
    }
}
