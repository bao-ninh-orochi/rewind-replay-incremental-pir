//! `invalid_block_is_rejected_atomically`: a block with one invalid op
//! anywhere in it is rejected in full -- nothing before or after that op
//! lands, the version does not advance, and the live count is unchanged
//! (ONR-005: validate the whole batch before touching anything).

mod common;

use common::{deploy, small_config};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordError, KeywordOp};
use rrpir_lwe::Frodo;
use segmented_cuckoo::Segmented2aryScheme;

#[test]
fn invalid_block_is_rejected_atomically() {
    let config = small_config(8, 4, 64);
    let mut rng = ChaCha20Rng::from_seed([41u8; 32]);
    let existing = b"existing".to_vec();
    let missing = b"missing".to_vec(); // never inserted
    let value_len = 4usize;

    let (mut server, public, _oracle) = deploy::<Segmented2aryScheme, Frodo, _>(
        config,
        vec![(existing.clone(), vec![7u8; value_len])],
        &mut rng,
    );
    let mut client = KeywordClient::<Frodo>::new(&public);

    // Case 1: a valid-looking op followed by an invalid one (Update of a
    // never-live key). Neither op may land.
    let before_version = server.version();
    let before_len = server.len();
    let bad_batch = vec![
        KeywordOp::Insert {
            key: b"newcomer".to_vec(),
            value: vec![9u8; value_len],
        },
        KeywordOp::Update {
            key: missing.clone(),
            value: vec![1u8; value_len],
        },
    ];
    let err = server.apply_block(&bad_batch, &mut rng).unwrap_err();
    assert!(matches!(err, KeywordError::KeyNotFound));
    assert_eq!(server.version(), before_version, "version must not advance");
    assert_eq!(server.len(), before_len, "live count must be unchanged");

    // Retrying just the first op alone must succeed cleanly -- if it had
    // already landed above, this would fail with `KeyAlreadyExists`.
    let item = server
        .apply_block(
            &[KeywordOp::Insert {
                key: b"newcomer".to_vec(),
                value: vec![9u8; value_len],
            }],
            &mut rng,
        )
        .unwrap();
    client.apply(&item).unwrap();

    // Case 2: an invalid op (Insert of an already-live key) as the FIRST
    // op, with a valid-looking op after it. The op after it must not land
    // either.
    let before_len_2 = server.len();
    let bad_batch_2 = vec![
        KeywordOp::Insert {
            key: existing.clone(),
            value: vec![0u8; value_len],
        },
        KeywordOp::Insert {
            key: b"never-lands".to_vec(),
            value: vec![2u8; value_len],
        },
    ];
    let err2 = server.apply_block(&bad_batch_2, &mut rng).unwrap_err();
    assert!(matches!(err2, KeywordError::KeyAlreadyExists));
    assert_eq!(server.len(), before_len_2);

    let item2 = server
        .apply_block(
            &[KeywordOp::Insert {
                key: b"never-lands".to_vec(),
                value: vec![2u8; value_len],
            }],
            &mut rng,
        )
        .unwrap();
    client.apply(&item2).unwrap();

    // The originally-live key is unaffected by any of the rejected
    // attempts above.
    let pending = client.query(&existing, &mut rng).unwrap();
    let answer = server.answer(&pending.to_query()).unwrap();
    assert_eq!(
        client.finish_current(&pending, &answer).unwrap(),
        Some(vec![7u8; value_len])
    );

    // A batch with a bad value length is likewise rejected wholesale.
    let before_len_3 = server.len();
    let bad_value_len = vec![KeywordOp::Insert {
        key: b"bad-length".to_vec(),
        value: vec![0u8; value_len + 1],
    }];
    let err3 = server.apply_block(&bad_value_len, &mut rng).unwrap_err();
    assert!(matches!(err3, KeywordError::ValueLengthMismatch { .. }));
    assert_eq!(server.len(), before_len_3);
}
