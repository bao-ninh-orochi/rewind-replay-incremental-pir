//! `segments_share_version_and_pin`: every segment advances by exactly one
//! version per block regardless of which segments a block actually
//! touched, and the client's every segment accepts the same shared
//! transcript sequence without ever desynchronizing (paper §7: "all
//! segments share one version counter and one pin").
//!
//! `empty_block_advances_every_segment`: a block with no ops still
//! produces one (empty) transcript per segment and advances the version by
//! one, so every client stays in lockstep even when nothing changed.

mod common;

use common::{deploy, small_config};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordItem, KeywordOp};
use rrpir_lwe::Frodo;
use segmented_cuckoo::Segmented2aryScheme;

#[test]
fn empty_block_advances_every_segment() {
    let config = small_config(8, 4, 64);
    let mut rng = ChaCha20Rng::from_seed([21u8; 32]);
    let (mut server, public, _oracle) =
        deploy::<Segmented2aryScheme, Frodo, _>(config, Vec::new(), &mut rng);
    let mut client = KeywordClient::<Frodo>::new(&public);

    for expected_version in 1..=3u32 {
        let item = server.apply_block(&[], &mut rng).unwrap();
        match &item {
            KeywordItem::Block {
                version,
                transcripts,
            } => {
                assert_eq!(*version, expected_version);
                assert_eq!(transcripts.len(), 2, "arity-2 deployment: 2 segments");
                for t in transcripts {
                    assert_eq!(t.version(), expected_version);
                    assert!(
                        t.is_empty(),
                        "an untouched segment's transcript must be empty"
                    );
                }
            }
            KeywordItem::Rebuild { .. } => panic!("an empty block can never overflow the table"),
        }
        client.apply(&item).unwrap();
        assert_eq!(client.version(), expected_version);
        assert_eq!(server.version(), expected_version);
    }
}

#[test]
fn segments_share_version_and_pin() {
    let config = small_config(8, 4, 64);
    let mut rng = ChaCha20Rng::from_seed([22u8; 32]);
    let (mut server, public, _oracle) =
        deploy::<Segmented2aryScheme, Frodo, _>(config, Vec::new(), &mut rng);
    let mut client = KeywordClient::<Frodo>::new(&public);
    assert_eq!(
        client.pin(),
        Some(0),
        "every segment starts pinned at version 0"
    );

    let value_len = server.cuckoo_params().value_size_in_bytes();
    // A mix of ops that (almost certainly) touch only one segment each
    // (a fresh insert's direct placement lands in whichever single bucket
    // its hash picks) and an empty block, so the version counter is
    // exercised under asymmetric *and* symmetric segment activity.
    let blocks: Vec<Vec<KeywordOp>> = vec![
        vec![KeywordOp::Insert {
            key: b"k0".to_vec(),
            value: vec![0u8; value_len],
        }],
        vec![],
        vec![KeywordOp::Insert {
            key: b"k1".to_vec(),
            value: vec![1u8; value_len],
        }],
        vec![KeywordOp::Update {
            key: b"k0".to_vec(),
            value: vec![9u8; value_len],
        }],
    ];

    for (step, ops) in blocks.iter().enumerate() {
        let item = server.apply_block(ops, &mut rng).unwrap();
        if let KeywordItem::Block {
            version,
            transcripts,
        } = &item
        {
            // Every segment's transcript names the *same* version,
            // whether or not that segment had anything to report -- the
            // one shared counter the paper's construction relies on.
            assert!(
                transcripts.iter().all(|t| t.version() == *version),
                "step {step}: every segment must report the block's shared version"
            );
        }
        // `KeywordClient::apply`'s Block case pre-checks every segment's
        // expected next version before applying any of them (see
        // client.rs); this call succeeding across a run that mixes
        // single-segment and empty blocks is itself evidence no segment
        // ever drifted from the others.
        client
            .apply(&item)
            .unwrap_or_else(|e| panic!("step {step}: segments desynchronized: {e}"));
        assert_eq!(client.version(), server.version());
        // No pin-moving operation is exposed at the keyword layer, so the
        // pin stays put at 0 for every segment through every block.
        assert_eq!(client.pin(), Some(0));
    }
}
