//! `history_matches_reference`: one keyword query yields a key's whole
//! retained history (paper §7's footnote on Theorem 7.1) -- its value at
//! the floor of `reach()` and at every later version where it actually
//! changed, constant in between, matching a plain step-by-step reference.

mod common;

use common::{deploy, small_config};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordOp};
use rrpir_lwe::Frodo;
use segmented_cuckoo::Segmented2aryScheme;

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
