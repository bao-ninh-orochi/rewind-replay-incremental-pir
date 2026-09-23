//! [`KeywordScheme`] — bridges `segmented-cuckoo`'s per-arity store
//! constructors so [`crate::KeywordServer`] can build a `CuckooKVStore<C>`
//! generically.
//!
//! # Purpose
//!
//! `segmented_cuckoo::CuckooKVStore<S>`'s read/write/mutation-log methods
//! are generic over any `S: IndexScheme (+ SchemeMeta)`, but its
//! constructors (`new`, `from_num_items`, `from_cells`) are three separate
//! inherent impls, one per concrete arity type
//! (`Segmented2aryScheme`/`Segmented3aryScheme`/`Segmented4aryScheme`) —
//! Rust has no generic constructor to call instead. `KeywordServer::new`
//! and its rebuild path both need to build a fresh store from a
//! `KeywordConfig` for whichever arity `C` the caller chose, so this trait
//! supplies exactly the one constructor call they need, plus the arity as
//! a compile-time constant (so `KeywordConfig::validate` never needs a live
//! scheme instance just to learn `d`).
//!
//! This is the *only* per-arity code in the crate — every algorithm in
//! [`crate::server`]/[`crate::client`] is written once, generic over
//! `C: KeywordScheme`, never matching on which arity it is.
//!
//! # Related files
//!
//! - [`crate::server::KeywordServer`] — the sole consumer.

use segmented_cuckoo::{
    CuckooError, CuckooKVStore, IndexScheme, SchemeMeta, Segmented2aryScheme, Segmented3aryScheme,
    Segmented4aryScheme,
};

/// A `segmented-cuckoo` scheme this crate can build a keyword deployment
/// over: adds the one constructor `segmented_cuckoo` does not expose
/// generically, plus the arity as a compile-time constant.
pub trait KeywordScheme: IndexScheme + SchemeMeta + Sized {
    /// Candidate buckets per key: `2`, `3`, or `4`. Equal to
    /// `IndexScheme::arity()`, restated as a constant so it is available
    /// without constructing a scheme instance first.
    const ARITY: u32;

    /// Build a fresh, empty store at this arity with the given geometry.
    /// Delegates to the one matching upstream inherent `new`.
    fn new_store(
        num_buckets: u32,
        bucket_size: u32,
        fingerprint_bits: u32,
        value_bits: u32,
        plaintext_bits: u32,
    ) -> Result<CuckooKVStore<Self>, CuckooError>;
}

impl KeywordScheme for Segmented2aryScheme {
    const ARITY: u32 = 2;

    fn new_store(
        num_buckets: u32,
        bucket_size: u32,
        fingerprint_bits: u32,
        value_bits: u32,
        plaintext_bits: u32,
    ) -> Result<CuckooKVStore<Self>, CuckooError> {
        CuckooKVStore::<Self>::new(
            num_buckets,
            bucket_size,
            fingerprint_bits,
            value_bits,
            plaintext_bits,
        )
    }
}

impl KeywordScheme for Segmented3aryScheme {
    const ARITY: u32 = 3;

    fn new_store(
        num_buckets: u32,
        bucket_size: u32,
        fingerprint_bits: u32,
        value_bits: u32,
        plaintext_bits: u32,
    ) -> Result<CuckooKVStore<Self>, CuckooError> {
        CuckooKVStore::<Self>::new(
            num_buckets,
            bucket_size,
            fingerprint_bits,
            value_bits,
            plaintext_bits,
        )
    }
}

impl KeywordScheme for Segmented4aryScheme {
    const ARITY: u32 = 4;

    fn new_store(
        num_buckets: u32,
        bucket_size: u32,
        fingerprint_bits: u32,
        value_bits: u32,
        plaintext_bits: u32,
    ) -> Result<CuckooKVStore<Self>, CuckooError> {
        CuckooKVStore::<Self>::new(
            num_buckets,
            bucket_size,
            fingerprint_bits,
            value_bits,
            plaintext_bits,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ARITY` must agree with the upstream `IndexScheme::arity()` for
    /// every scheme this crate supports — the whole point of restating it
    /// as a constant is that it never drifts from the value a live
    /// instance would report.
    #[test]
    fn arity_matches_index_scheme() {
        assert_eq!(
            Segmented2aryScheme::ARITY as usize,
            (Segmented2aryScheme { segment_size: 1 }).arity()
        );
        assert_eq!(
            Segmented3aryScheme::ARITY as usize,
            (Segmented3aryScheme { segment_size: 1 }).arity()
        );
        assert_eq!(
            Segmented4aryScheme::ARITY as usize,
            (Segmented4aryScheme { segment_size: 1 }).arity()
        );
    }

    #[test]
    fn new_store_builds_the_requested_arity() {
        let s2 = Segmented2aryScheme::new_store(4, 2, 4, 8, 8).unwrap();
        assert_eq!(s2.params().arity(), 2);
        let s3 = Segmented3aryScheme::new_store(6, 2, 4, 8, 8).unwrap();
        assert_eq!(s3.params().arity(), 3);
        let s4 = Segmented4aryScheme::new_store(8, 2, 4, 8, 8).unwrap();
        assert_eq!(s4.params().arity(), 4);
    }
}
