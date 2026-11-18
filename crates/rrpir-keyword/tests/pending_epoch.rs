//! A keyword query in flight across a `Rebuild` is rejected (audit C1
//! 5(a), keyword layer).
//!
//! `KeywordItem::Rebuild` carries an `epoch`. The per-segment hint-epoch
//! check already rejects a pending from an *older deployment* (a rebuild
//! draws fresh seeds), but a keyword pending also bakes in the pre-rebuild
//! KV-SCF geometry (its fingerprint and its candidate buckets), so it must
//! not outlive its epoch even when a `Rebuild` reuses seeds and shape. This
//! test hand-builds such a `Rebuild` -- the deployment's own public bundle,
//! re-announced at epoch 1 -- which no per-segment check can tell apart
//! from the original.

mod common;

use common::{deploy, small_config};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordError, KeywordItem, KeywordOp};
use rrpir_lwe::Frodo;
use segmented_cuckoo::Segmented2aryScheme;

#[test]
fn keyword_query_in_flight_across_a_rebuild_is_rejected() {
    let config = small_config(8, 4, 64);
    let mut rng = ChaCha20Rng::from_seed([71u8; 32]);
    let (mut server, public, _oracle) =
        deploy::<Segmented2aryScheme, Frodo, _>(config, Vec::new(), &mut rng);
    let mut client = KeywordClient::<Frodo>::new(&public);
    assert_eq!(client.epoch(), 0);

    let key = b"alice".to_vec();
    let item = server
        .apply_block(
            &[KeywordOp::Insert {
                key: key.clone(),
                value: vec![1, 2, 3, 4],
            }],
            &mut rng,
        )
        .unwrap();
    client.apply(&item).unwrap();

    let pending = client.query(&key, &mut rng).unwrap();
    let answer = server.answer(&pending.to_query()).unwrap();

    // Sanity: without the rebuild the query finishes.
    assert_eq!(
        client.finish_current(&pending, &answer).unwrap(),
        Some(vec![1, 2, 3, 4])
    );

    // A rebuild re-announces the same deployment (same seeds, same shape)
    // as epoch 1, at the version the client already has.
    client
        .apply(&KeywordItem::Rebuild {
            version: client.version(),
            epoch: 1,
            public: public.clone(),
        })
        .unwrap();
    assert_eq!(client.epoch(), 1);

    let stale = |r: Result<_, KeywordError>| {
        matches!(
            r,
            Err(KeywordError::StaleKeywordQuery {
                issued_epoch: 0,
                current_epoch: 1
            })
        )
    };
    assert!(stale(client.finish_current(&pending, &answer).map(|_| ())));
    assert!(stale(client.finish_as_of(&pending, &answer, 1).map(|_| ())));
    assert!(stale(client.history(&pending, &answer).map(|_| ())));
}
