//! `theorem_7_1_as_of_matches_reference_every_version`: random keyword op
//! sequences on a small, high-load table (so relocations happen) match a
//! plain reference model at every version since the last rebuild, for
//! every key ever seen (present or absent) -- both backends, a toy `n`
//! run for breadth plus one deployed-`n` run.
//!
//! `query_independent_of_target_version`: the keyword query sent to the
//! server never depends on which version the caller will later ask for
//! (paper §3.3/§6, restated for the keyword layer in §7: `t` is a
//! parameter only of the local finishing step, in every segment).

mod common;

use common::{RandomOps, apply_item, deploy, small_config};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordItem, KeywordOp, KeywordScheme};
use rrpir_lwe::{Frodo, LweScheme, Simple};
use segmented_cuckoo::{Segmented2aryScheme, Segmented4aryScheme};

/// Run `num_blocks` random, validity-preserving blocks against a fresh
/// deployment, then check every key ever seen against the reference model
/// at every version the client can currently reach.
fn run_and_check<C: KeywordScheme, S: LweScheme>(
    num_buckets: u32,
    bucket_size: u32,
    lwe_dim: u32,
    num_blocks: usize,
    max_ops_per_block: usize,
    seed: [u8; 32],
) {
    let config = small_config(num_buckets, bucket_size, lwe_dim);
    let mut rng = ChaCha20Rng::from_seed(seed);
    let (mut server, public, mut oracle) = deploy::<C, S, _>(config, Vec::new(), &mut rng);
    let mut client = KeywordClient::<S>::new(&public);
    let value_len = server.cuckoo_params().value_size_in_bytes();
    let mut generator = RandomOps::new(value_len);

    for step in 0..num_blocks {
        let ops = generator.random_block(&mut rng, max_ops_per_block);
        let item = server
            .apply_block(&ops, &mut rng)
            .unwrap_or_else(|e| panic!("block {step} rejected: {e}"));
        if matches!(item, KeywordItem::Rebuild { .. }) {
            oracle.mark_rebuild();
        }
        oracle.apply_block(&ops);
        apply_item(&mut client, &item, step);
    }

    // Every key ever seen, at every version the client can currently
    // reach, must match the reference model -- present or absent. Also
    // track non-vacuity: a workload that never actually varies a key's
    // value across versions (or never has anything present at all) would
    // let a broken as-of implementation pass by accident.
    let reach = client.reach();
    let mut present_count = 0usize;
    let mut distinct_values: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
    for key in generator.all_ever() {
        let pending = client.query(key, &mut rng).unwrap();
        let query = pending.to_query();
        let answer = server.answer(&query).unwrap();
        for t in reach.clone() {
            let got = client
                .finish_as_of(&pending, &answer, t)
                .unwrap_or_else(|e| panic!("finish_as_of({t}) for {key:?} failed: {e}"));
            let want = oracle.value_at(t, key);
            assert_eq!(got, want, "key {key:?} at version {t}");
            if let Some(v) = got {
                present_count += 1;
                distinct_values.insert(v);
            }
        }
    }
    assert_eq!(oracle.floor(), *reach.start());
    assert_eq!(oracle.current_version(), *reach.end());
    assert!(
        present_count > 0,
        "non-vacuity: expected at least one present (key, version) pair"
    );
    assert!(
        distinct_values.len() > 1,
        "non-vacuity: expected more than one distinct value across all keys/versions"
    );
}

/// Toy `n`, 2-ary, Frodo: a small, high-load table so relocations are
/// common (see `relocation.rs` for a focused check that they stay within
/// the candidate set).
#[test]
fn theorem_7_1_as_of_matches_reference_every_version() {
    run_and_check::<Segmented2aryScheme, Frodo>(8, 4, 64, 25, 3, [1u8; 32]);
}

/// The other backend, same toy shape.
#[test]
fn theorem_7_1_as_of_matches_reference_every_version_simple_backend() {
    run_and_check::<Segmented2aryScheme, Simple>(8, 4, 64, 25, 3, [2u8; 32]);
}

/// Arity 4, toy n, one backend -- both supported arities get a run.
#[test]
fn theorem_7_1_as_of_matches_reference_every_version_arity_4() {
    run_and_check::<Segmented4aryScheme, Frodo>(16, 4, 64, 25, 3, [3u8; 32]);
}

/// One deployed-n run (SimplePIR's own n=1275): small database, real LWE
/// dimension -- correctness should be established at a deployed dimension,
/// not only at a toy one, even though the *database* stays small enough
/// for a fast test.
#[test]
fn theorem_7_1_as_of_matches_reference_every_version_deployed_n() {
    run_and_check::<Segmented2aryScheme, Simple>(8, 4, 1275, 12, 3, [4u8; 32]);
}

/// The keyword query sent to the server is bit-for-bit identical under the
/// same RNG regardless of which target version the caller will later pass
/// to `finish_as_of` -- nothing about `t` exists until after the server
/// has already answered.
#[test]
fn query_independent_of_target_version() {
    let config = small_config(8, 4, 64);
    let key = b"same-key-in-both-deployments".to_vec();

    let mut rng_a = ChaCha20Rng::from_seed([5u8; 32]);
    let (mut server_a, public_a, _) =
        deploy::<Segmented2aryScheme, Frodo, _>(config, Vec::new(), &mut rng_a);
    let mut client_a = KeywordClient::<Frodo>::new(&public_a);

    let mut rng_b = ChaCha20Rng::from_seed([5u8; 32]);
    let (mut server_b, public_b, _) =
        deploy::<Segmented2aryScheme, Frodo, _>(config, Vec::new(), &mut rng_b);
    let mut client_b = KeywordClient::<Frodo>::new(&public_b);

    let value_len = server_a.cuckoo_params().value_size_in_bytes();
    // Identical block sequences (insert the key, then a value change) on
    // both deployments, driven by identically-seeded RNGs throughout.
    let blocks: Vec<Vec<KeywordOp>> = vec![
        vec![KeywordOp::Insert {
            key: key.clone(),
            value: vec![1u8; value_len],
        }],
        vec![KeywordOp::Update {
            key: key.clone(),
            value: vec![2u8; value_len],
        }],
    ];
    for ops in &blocks {
        let item_a = server_a.apply_block(ops, &mut rng_a).unwrap();
        let item_b = server_b.apply_block(ops, &mut rng_b).unwrap();
        client_a.apply(&item_a).unwrap();
        client_b.apply(&item_b).unwrap();
    }

    // Only from here on could the two paths differ: "a" will ask for the
    // current version, "b" for an earlier one -- but that choice is made
    // only after the query below has already been drawn and sent.
    let pending_a = client_a.query(&key, &mut rng_a).unwrap();
    let pending_b = client_b.query(&key, &mut rng_b).unwrap();
    let query_a = pending_a.to_query();
    let query_b = pending_b.to_query();
    assert_eq!(query_a.queries.len(), query_b.queries.len());
    for (qa, qb) in query_a.queries.iter().zip(&query_b.queries) {
        assert_eq!(
            qa.as_slice(),
            qb.as_slice(),
            "the query is drawn before t is ever chosen, so it cannot depend on it"
        );
    }

    // Finishing the very same query/answer at two different targets still
    // gives the two distinct, correct values -- t only ever affects the
    // local finishing step, never the query itself.
    let answer_a = server_a.answer(&query_a).unwrap();
    let at_1 = client_a.finish_as_of(&pending_a, &answer_a, 1).unwrap();
    let at_2 = client_a.finish_as_of(&pending_a, &answer_a, 2).unwrap();
    assert_eq!(at_1, Some(vec![1u8; value_len]));
    assert_eq!(at_2, Some(vec![2u8; value_len]));
}
