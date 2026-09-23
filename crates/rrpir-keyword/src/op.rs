//! [`KeywordOp`] — one keyword-level mutation (paper §7: "a keyword
//! `insert`, `update`, or `delete` rewrites `O(1)` buckets").
//!
//! # Purpose
//!
//! A block handed to [`crate::KeywordServer::apply_block`] is an ordered
//! list of `KeywordOp`s, validated in order against the server's live
//! key-value map before any of them touches the KV-SCF store (§7's
//! construction never separately validates a "batch" the way `rrpir-uipir`
//! does for index positions — here validity is a property of the *key*,
//! checked against the authoritative map the store's fingerprints alone
//! cannot answer, since a fingerprint collision could otherwise be
//! mistaken for "key already present").
//!
//! # Related files
//!
//! - [`crate::server::KeywordServer::apply_block`] — the sole consumer.
//! - [`crate::workload`] — generates sequences of these from block counts.

/// One keyword mutation: `Insert` a new key, `Update` an existing one's
/// value, or `Delete` an existing one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeywordOp {
    /// Insert `key` with `value`. Rejected if `key` is already live.
    Insert {
        /// The key, arbitrary bytes (hashed by the KV-SCF's own fingerprint
        /// function; never stored verbatim by the filter).
        key: Vec<u8>,
        /// The value, must have length
        /// [`segmented_cuckoo::CuckooKVStore::value_size_in_bytes`].
        value: Vec<u8>,
    },
    /// Replace `key`'s value with `value`. Rejected if `key` is not live.
    Update {
        /// The key to update.
        key: Vec<u8>,
        /// The replacement value, same length constraint as `Insert`.
        value: Vec<u8>,
    },
    /// Remove `key`. Rejected if `key` is not live.
    Delete {
        /// The key to remove.
        key: Vec<u8>,
    },
}

impl KeywordOp {
    /// The key this operation names, common to all three variants.
    pub fn key(&self) -> &[u8] {
        match self {
            Self::Insert { key, .. } | Self::Update { key, .. } | Self::Delete { key } => key,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_reads_every_variant() {
        assert_eq!(
            KeywordOp::Insert {
                key: vec![1],
                value: vec![2]
            }
            .key(),
            &[1]
        );
        assert_eq!(
            KeywordOp::Update {
                key: vec![3],
                value: vec![4]
            }
            .key(),
            &[3]
        );
        assert_eq!(KeywordOp::Delete { key: vec![5] }.key(), &[5]);
    }
}
