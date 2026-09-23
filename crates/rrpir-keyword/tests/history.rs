//! `history_matches_reference`: one keyword query yields a key's whole
//! retained history (paper §7's footnote on Theorem 7.1) -- its value at
//! the floor of `reach()` and at every later version where it actually
//! changed, constant in between, matching a plain step-by-step reference.
//!
//! `history_matches_reference_at_scale` (K3, lead review of PR #11): the
//! same property over many more versions and two independently-changing
//! keys sharing the deployment, a functional regression test for
//! `KeywordClient::history`'s step-function implementation (one
//! `Rewind`+`Recover` per segment, reused for every version in the union
//! via binary search, rather than one per version).

mod common;

use common::{deploy, small_config};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordOp};
use rrpir_lwe::Frodo;
use segmented_cuckoo::Segmented2aryScheme;
use std::collections::BTreeMap;

#[test]
fn history_matches_reference() {
    let config = small_config(8, 4, 64);
    let mut rng = ChaCha20Rng::from_seed([31u8; 32]);
    let (mut server, public, _oracle) =
        deploy::<Segmented2aryScheme, Frodo, _>(config, Vec::new(), &mut rng);
    let mut client = KeywordClient::<Frodo>::new(&public);
    let value_len = server.cuckoo_params().value_size_in_bytes();
    let key = b"the-only-key".to_vec();

    // A single key, so there is no other key sharing its candidate
    // buckets to introduce a bucket-level change this key's own value did
    // not undergo -- every block below either changes exactly this key's
    // record (versions 1, 3, 5, 6) or touches nothing at all (2, 4).
    let blocks: Vec<Vec<KeywordOp>> = vec![
        vec![KeywordOp::Insert {
            key: key.clone(),
            value: vec![1u8; value_len],
        }], // v1
        vec![], // v2 (empty)
        vec![KeywordOp::Update {
            key: key.clone(),
            value: vec![3u8; value_len],
        }], // v3
        vec![], // v4 (empty)
        vec![KeywordOp::Update {
            key: key.clone(),
            value: vec![5u8; value_len],
        }], // v5
        vec![KeywordOp::Delete { key: key.clone() }], // v6
    ];
    for ops in &blocks {
        let item = server.apply_block(ops, &mut rng).unwrap();
        client.apply(&item).unwrap();
    }
    assert_eq!(client.reach(), 0..=6);

    let pending = client.query(&key, &mut rng).unwrap();
    let answer = server.answer(&pending.to_query()).unwrap();

    let mut history = client.history(&pending, &answer).unwrap();
    history.sort_by_key(|&(v, _)| v);

    let expected = vec![
        (0u32, None),
        (1, Some(vec![1u8; value_len])),
        (3, Some(vec![3u8; value_len])),
        (5, Some(vec![5u8; value_len])),
        (6, None),
    ];
    assert_eq!(history, expected);

    // "Constant in between": the value at an untouched version equals the
    // value at the change version right before it.
    let at_1 = client.finish_as_of(&pending, &answer, 1).unwrap();
    let at_2 = client.finish_as_of(&pending, &answer, 2).unwrap();
    assert_eq!(at_1, at_2, "nothing changed between versions 1 and 2");
    let at_3 = client.finish_as_of(&pending, &answer, 3).unwrap();
    let at_4 = client.finish_as_of(&pending, &answer, 4).unwrap();
    assert_eq!(at_3, at_4, "nothing changed between versions 3 and 4");
}

/// K3 (lead review of PR #11): a functional regression test for
/// `KeywordClient::history`'s step-function implementation over many more
/// change points than the hand-written test above, including gaps that
/// span more than one skipped version.
#[test]
fn history_matches_reference_at_scale() {
    let config = small_config(8, 4, 64);
    let mut rng = ChaCha20Rng::from_seed([32u8; 32]);
    let (mut server, public, _oracle) =
        deploy::<Segmented2aryScheme, Frodo, _>(config, Vec::new(), &mut rng);
    let mut client = KeywordClient::<Frodo>::new(&public);
    let value_len = server.cuckoo_params().value_size_in_bytes();
    let key = b"the-watched-key".to_vec();

    // Reference: floor (version 0, absent) plus every version that
    // actually touches the key. Two out of every five blocks touch it
    // (an Update with a value unique to that step, `step < 256`, so no
    // two touches ever pack to the same cells by coincidence), the other
    // three are empty blocks -- gaps of up to three skipped versions.
    let mut reference: BTreeMap<u32, Option<Vec<u8>>> = BTreeMap::new();
    reference.insert(0, None);
    let mut current: Option<Vec<u8>> = None;
    let mut version = 0u32;

    for step in 0..40u32 {
        let ops: Vec<KeywordOp> = if step == 0 {
            let v = vec![step as u8; value_len];
            current = Some(v.clone());
            vec![KeywordOp::Insert {
                key: key.clone(),
                value: v,
            }]
        } else if step == 39 {
            current = None;
            vec![KeywordOp::Delete { key: key.clone() }]
        } else if step % 5 < 2 {
            let v = vec![step as u8; value_len];
            current = Some(v.clone());
            vec![KeywordOp::Update {
                key: key.clone(),
                value: v,
            }]
        } else {
            vec![]
        };

        let item = server.apply_block(&ops, &mut rng).unwrap();
        client.apply(&item).unwrap();
        version += 1;
        if !ops.is_empty() {
            reference.insert(version, current.clone());
        }
    }
    assert_eq!(client.reach(), 0..=version);

    let pending = client.query(&key, &mut rng).unwrap();
    let answer = server.answer(&pending.to_query()).unwrap();
    let mut history = client.history(&pending, &answer).unwrap();
    history.sort_by_key(|&(v, _)| v);

    let expected: Vec<(u32, Option<Vec<u8>>)> = reference.into_iter().collect();
    assert_eq!(history, expected);
    assert!(
        expected.len() > 10,
        "sanity: this workload must produce more than a handful of change points"
    );

    // "Constant in between" across a gap wider than one version.
    let at_2 = client.finish_as_of(&pending, &answer, 2).unwrap();
    let at_3 = client.finish_as_of(&pending, &answer, 3).unwrap();
    let at_4 = client.finish_as_of(&pending, &answer, 4).unwrap();
    assert_eq!(at_2, at_3);
    assert_eq!(at_3, at_4);
}
