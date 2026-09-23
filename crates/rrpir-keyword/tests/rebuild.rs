//! `rebuild_resets_reach`: an insert that overflows the filter triggers a
//! rebuild at twice the buckets (paper §7); as-of queries below the
//! rebuild's version error afterward, and queries at or above it work,
//! returning the correct (rebuilt) value.

mod common;

use common::deploy;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordConfig, KeywordItem, KeywordOp};
use rrpir_lwe::Frodo;
use segmented_cuckoo::Segmented2aryScheme;

fn item_version<S>(item: &KeywordItem<S>) -> u32 {
    match item {
        KeywordItem::Block { version, .. } | KeywordItem::Rebuild { version, .. } => *version,
    }
}

#[test]
fn rebuild_resets_reach() {
    // Degenerate 2-bucket, 1-slot-per-bucket shape: every key's candidate
    // pair is fixed at (0, 1) (segmented-cuckoo's own documented
    // degenerate mode), so a 3rd distinct key deterministically cannot be
    // placed or kicked anywhere -- `TableFull` is forced, not merely
    // likely, regardless of the kicking loop's internal randomness.
    let config = KeywordConfig {
        num_buckets: 2,
        bucket_size: 1,
        fingerprint_bits: 8,
        value_bits: 8,
        lwe_dim: 64,
        kappa: 4,
    };
    let mut rng = ChaCha20Rng::from_seed([13u8; 32]);
    let (mut server, public, _oracle) =
        deploy::<Segmented2aryScheme, Frodo, _>(config, Vec::new(), &mut rng);
    let mut client = KeywordClient::<Frodo>::new(&public);

    let k1 = b"k1".to_vec();
    let k2 = b"k2".to_vec();
    let k3 = b"k3".to_vec();

    let item1 = server
        .apply_block(
            &[KeywordOp::Insert {
                key: k1.clone(),
                value: vec![1],
            }],
            &mut rng,
        )
        .unwrap();
    assert!(matches!(item1, KeywordItem::Block { .. }));
    client.apply(&item1).unwrap();

    let item2 = server
        .apply_block(
            &[KeywordOp::Insert {
                key: k2.clone(),
                value: vec![2],
            }],
            &mut rng,
        )
        .unwrap();
    assert!(matches!(item2, KeywordItem::Block { .. }));
    client.apply(&item2).unwrap();

    assert_eq!(client.reach(), 0..=2);
    assert_eq!(server.epoch(), 0);

    // The 3rd insert cannot fit: triggers a rebuild instead of an error.
    let item3 = server
        .apply_block(
            &[KeywordOp::Insert {
                key: k3.clone(),
                value: vec![3],
            }],
            &mut rng,
        )
        .unwrap();
    assert!(
        matches!(item3, KeywordItem::Rebuild { .. }),
        "the 3rd key must force a rebuild in this degenerate 2-slot table"
    );
    assert_eq!(server.epoch(), 1);
    let rebuild_version = item_version(&item3);
    client.apply(&item3).unwrap();

    // Reach resets to start exactly at the rebuild's version.
    assert_eq!(client.reach(), rebuild_version..=rebuild_version);

    // As-of *before* the rebuild now errors -- that history is gone.
    let pending = client.query(&k1, &mut rng).unwrap();
    let answer = server.answer(&pending.to_query()).unwrap();
    assert!(
        client.finish_as_of(&pending, &answer, 0).is_err(),
        "as-of before the rebuild must error"
    );

    // As-of *at* the rebuild's version works and returns the right value
    // for every key that survived the rebuild.
    let at_rebuild = client
        .finish_as_of(&pending, &answer, rebuild_version)
        .unwrap();
    assert_eq!(at_rebuild, Some(vec![1u8]));

    let pending3 = client.query(&k3, &mut rng).unwrap();
    let answer3 = server.answer(&pending3.to_query()).unwrap();
    let k3_value = client
        .finish_as_of(&pending3, &answer3, rebuild_version)
        .unwrap();
    assert_eq!(
        k3_value,
        Some(vec![3u8]),
        "the key that triggered the rebuild must itself be present after it"
    );
}
