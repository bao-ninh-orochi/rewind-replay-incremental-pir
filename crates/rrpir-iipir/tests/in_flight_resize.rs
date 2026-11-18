//! A query in flight across a resize must never decode silently wrong.
//!
//! A `Rebuild` resize replaces the client's whole deployment (seed, hint,
//! layout). A `Fresh` query's secret `s` was drawn against the *old* matrix
//! `A`; decoding the new deployment's answer with it yields garbage. When
//! the new layout happens to have the same `ρ` (and so the same query and
//! answer lengths) no length check fires, so only an explicit hint-epoch
//! check can reject it (audit C1 §5(a)).

mod common;

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_iipir::{IipirError, IncClient, ResizeMode, StreamItem};
use rrpir_lwe::Frodo;
use rrpir_uipir::UipirError;

const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 4; // p = 16
const LWE_DIM: u32 = 16;

fn records() -> Vec<Option<Vec<u32>>> {
    vec![None, Some(vec![3, 4]), None, Some(vec![7, 8])]
}

/// Two deployments with the identical layout and contents but different
/// seeds -- exactly the case where only the epoch can tell them apart.
#[test]
fn fresh_query_in_flight_across_a_same_shape_resize_is_rejected() {
    let (server_a, public_a) = common::setup_iipir::<Frodo>(
        LWE_DIM,
        4,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &records(),
        ResizeMode::Rebuild,
        None,
        [1u8; 32],
    );
    let (server_b, public_b) = common::setup_iipir::<Frodo>(
        LWE_DIM,
        4,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &records(),
        ResizeMode::Rebuild,
        None,
        [2u8; 32],
    );
    let mut client = IncClient::<Frodo>::new(&public_a, 0);
    let mut rng = ChaCha20Rng::from_seed([3u8; 32]);

    let pending = client.query(1, &mut rng).unwrap();
    // A resize arrives before the answer does: the client moves to
    // deployment B (same version, same ρ, new seed and hint).
    client
        .apply(&StreamItem::Resize {
            version: 0,
            public: public_b.clone(),
        })
        .unwrap();

    // B answers the (A-matrix) query; same lengths, so nothing but the
    // epoch can notice. Pre-fix this returned Ok(Some(garbage)).
    let answer = server_b.answer(pending.query()).unwrap();
    let got = client.finish(&pending, &answer);
    assert!(
        matches!(
            got,
            Err(IipirError::Uipir(UipirError::HintEpochChanged { .. }))
        ),
        "a query issued before the resize must be rejected, got {got:?}"
    );

    // Sanity: a query issued after the resize decodes correctly, and the
    // original deployment A was never involved.
    let pending = client.query(1, &mut rng).unwrap();
    let answer = server_b.answer(pending.query()).unwrap();
    assert_eq!(client.finish(&pending, &answer).unwrap(), Some(vec![3, 4]));
    drop(server_a);
}
