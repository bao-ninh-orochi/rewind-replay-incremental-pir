//! `relocation_stays_in_candidate_buckets`: a cuckoo relocation moves an
//! entry only between its own key's candidate buckets (paper §7's
//! construction), never anywhere else -- checked directly against the
//! KV-SCF store, independent of `rrpir-keyword`'s own client/server (which
//! could not observe an out-of-candidate-set placement at all, since it
//! only ever scans the candidate buckets in the first place -- this test
//! checks the *store's* own invariant, which the keyword layer's
//! correctness relies on).
//!
//! `segmented_cuckoo::CuckooKVStore::insert`'s kicking loop draws its own
//! randomness from `rand::rng()` internally (not a caller-supplied seed).
//! *Whether* some insert in a fixed key sequence needs a kick at all is
//! deterministic (it depends only on which buckets the keys hash to); only
//! the resolution *path* is random. At the load below (100 keys into 128
//! slots spread over only 32 buckets per segment), the average bucket
//! receives more direct-placement attempts than it has slots for, so a
//! kick is forced for a good number of insertions, while 32 buckets per
//! segment leaves enough slack elsewhere that the kick is reliably
//! resolvable (this crate's own manual re-run confirmed zero `TableFull`
//! across many trials at this shape).

use segmented_cuckoo::{Segmented2aryCuckooKVStore, unpack_slot_cells};

#[test]
fn relocation_stays_in_candidate_buckets() {
    let num_buckets = 64; // segment_size = 32 per segment
    let bucket_size = 2;
    let fingerprint_bits = 16;
    let value_bits = 8;
    let plaintext_bits = 8;
    let num_keys = 100; // ~78% of the 128-slot capacity

    let mut store = Segmented2aryCuckooKVStore::new(
        num_buckets,
        bucket_size,
        fingerprint_bits,
        value_bits,
        plaintext_bits,
    )
    .unwrap();
    store.enable_mutation_log();
    let params = store.params();

    let keys: Vec<Vec<u8>> = (0u32..num_keys).map(|i| i.to_be_bytes().to_vec()).collect();
    let mut mutation_counts = Vec::with_capacity(keys.len());
    for (i, key) in keys.iter().enumerate() {
        let value = [(i % 256) as u8];
        store
            .insert(key, &value)
            .unwrap_or_else(|e| panic!("insert {i} failed at 78% load: {e}"));
        let mutations = store.drain_mutations();
        assert!(
            !mutations.is_empty(),
            "insert must log at least its own placement"
        );
        for m in &mutations {
            assert!(m.bucket < num_buckets, "mutation bucket out of range");
        }
        mutation_counts.push(mutations.len());
    }
    assert!(
        mutation_counts.iter().any(|&c| c > 1),
        "expected at least one multi-step (kicking) insert at 78% load over only 32 \
         buckets/segment: counts = {mutation_counts:?}"
    );

    // Independently (not via the store's own `get`, which uses the exact
    // same candidate-scan logic this test means to check) recompute each
    // key's candidate buckets and confirm its fingerprint is in one of
    // them, scanning every slot of every candidate bucket by hand -- this
    // is what proves every relocation stayed within the candidate set,
    // wherever its kick chain actually moved it.
    for (i, key) in keys.iter().enumerate() {
        let expected_value = [(i % 256) as u8];
        let (fingerprint, indices) = params.candidate_buckets(key);
        let mut found = None;
        for &bucket in &indices[..params.arity()] {
            for slot in 0..bucket_size {
                let range = params.slot_cell_range(bucket, slot);
                let (fp, value) = unpack_slot_cells(&params, &store.as_cells()[range]);
                if fp == fingerprint {
                    found = Some(value);
                }
            }
        }
        assert_eq!(
            found.as_deref(),
            Some(expected_value.as_slice()),
            "key {i}'s fingerprint must be in one of its own candidate buckets, with its value"
        );
    }
}
