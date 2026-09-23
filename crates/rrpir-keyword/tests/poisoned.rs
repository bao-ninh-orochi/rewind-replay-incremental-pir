//! K1 (lead review, PR #11): a rebuild that still cannot hold the
//! post-block live map after every doubling attempt must poison the
//! server -- there is no consistent pre-block state left to serve from,
//! since `apply_block`'s pass 2 already partially mutated the old store
//! before the rebuild was ever attempted -- and every later call must
//! return a typed error, never panic.

mod common;

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordConfig, KeywordError, KeywordOp, KeywordQuery, KeywordServer};
use rrpir_lwe::Frodo;
use segmented_cuckoo::Segmented2aryScheme;

#[test]
fn rebuild_exhausts_retries_and_poisons_the_server() {
    // Degenerate 2-slot table (bucket_size=1, num_buckets=2): every key's
    // candidate pair is fixed at (0, 1) (segmented-cuckoo's own documented
    // degenerate mode), so the store's capacity is exactly 2 items,
    // deterministically -- no dependence on hash luck or the kicking
    // loop's internal randomness.
    let config = KeywordConfig {
        num_buckets: 2,
        bucket_size: 1,
        fingerprint_bits: 8,
        value_bits: 8,
        lwe_dim: 64,
        kappa: 4,
    };
    let mut rng = ChaCha20Rng::from_seed([51u8; 32]);
    let initial = vec![(b"k0".to_vec(), vec![0u8]), (b"k1".to_vec(), vec![1u8])];
    let (mut server, _public) =
        KeywordServer::<Segmented2aryScheme, Frodo>::new(config, initial, &mut rng).unwrap();
    assert_eq!(server.len(), 2);
    assert!(!server.is_poisoned());

    // One block inserting 50 more distinct keys: the post-block live map
    // has 52 keys, more than even 4 doublings of a 2-slot table can ever
    // hold (2 -> 4 -> 8 -> 16 -> 32 slots, bucket_size=1) -- every rebuild
    // attempt fails by pigeonhole, not by chance.
    let ops: Vec<KeywordOp> = (0..50u32)
        .map(|i| KeywordOp::Insert {
            key: format!("new{i}").into_bytes(),
            value: vec![(i % 256) as u8],
        })
        .collect();

    let err = server.apply_block(&ops, &mut rng).unwrap_err();
    assert!(
        matches!(err, KeywordError::RebuildStillFull),
        "expected RebuildStillFull, got {err:?}"
    );
    assert!(
        server.is_poisoned(),
        "server must be poisoned after exhausting every attempt"
    );

    // Every later call returns a typed error -- never panics, never
    // silently serves the tainted old store.
    let err_block = server.apply_block(&[], &mut rng).unwrap_err();
    assert!(matches!(err_block, KeywordError::ServerPoisoned));

    let err_answer = server
        .answer(&KeywordQuery { queries: vec![] })
        .unwrap_err();
    assert!(matches!(err_answer, KeywordError::ServerPoisoned));

    // Poisoning takes priority over an otherwise-detectable input error
    // (an empty `queries` would normally be an ArityMismatch) -- confirms
    // the poisoned check runs first, not merely happens to also apply.
    assert!(!matches!(err_answer, KeywordError::ArityMismatch { .. }));
}
