//! `absent_keys_return_bottom`: a key never inserted, and a key inserted
//! then deleted, both scan the recovered `d*z` slots and find no matching
//! fingerprint -- `finish_current`/`finish_as_of` return `None` (`⊥`),
//! never an error and never some other key's value.

mod common;

use common::{deploy, small_config};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordOp};
use rrpir_lwe::Frodo;
use segmented_cuckoo::Segmented2aryScheme;

#[test]
fn absent_keys_return_bottom() {
    let config = small_config(8, 4, 64);
    let mut rng = ChaCha20Rng::from_seed([11u8; 32]);
    let value_len = usize::try_from(config.value_bits.div_ceil(8)).unwrap();

    let present_key = b"alice".to_vec();
    let doomed_key = b"bob".to_vec();
    let never_key = b"carol-was-never-here".to_vec();

    let (mut server, public, _oracle) = deploy::<Segmented2aryScheme, Frodo, _>(
        config,
        vec![
            (present_key.clone(), vec![1u8; value_len]),
            (doomed_key.clone(), vec![2u8; value_len]),
        ],
        &mut rng,
    );
    let mut client = KeywordClient::<Frodo>::new(&public);

    // Delete `bob` in the first block, so it is a key that *was* present
    // and is now absent (distinct from `carol`, who never existed).
    let item = server
        .apply_block(
            &[KeywordOp::Delete {
                key: doomed_key.clone(),
            }],
            &mut rng,
        )
        .unwrap();
    client.apply(&item).unwrap();

    for key in [&doomed_key, &never_key] {
        let pending = client.query(key, &mut rng).unwrap();
        let answer = server.answer(&pending.to_query()).unwrap();
        let current = client.finish_current(&pending, &answer).unwrap();
        assert_eq!(current, None, "absent key {key:?} must decode to bottom");
        for t in client.reach() {
            let at_t = client.finish_as_of(&pending, &answer, t).unwrap();
            // `bob` was present at version 0 (before the delete), so only
            // check absence from the delete's version onward; `carol` is
            // absent at every version.
            if key == &never_key || t >= item_version(&item) {
                assert_eq!(
                    at_t, None,
                    "absent key {key:?} at version {t} must be bottom"
                );
            }
        }
    }

    // The still-present key must not be affected by looking up an absent
    // one first (no cross-contamination between scans).
    let pending = client.query(&present_key, &mut rng).unwrap();
    let answer = server.answer(&pending.to_query()).unwrap();
    assert_eq!(
        client.finish_current(&pending, &answer).unwrap(),
        Some(vec![1u8; value_len])
    );
}

fn item_version<S>(item: &rrpir_keyword::KeywordItem<S>) -> u32 {
    match item {
        rrpir_keyword::KeywordItem::Block { version, .. }
        | rrpir_keyword::KeywordItem::Rebuild { version, .. } => *version,
    }
}
