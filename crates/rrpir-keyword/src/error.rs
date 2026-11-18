//! [`KeywordError`] — the crate's single error type.
//!
//! # Purpose
//!
//! Every fallible entry point in `rrpir-keyword` returns `Result<_,
//! KeywordError>` instead of panicking, because its inputs cross real trust
//! boundaries (ONR-005 "trust nothing across a boundary"): a keyword op
//! batch from an application, a query/answer/transcript bundle received
//! from a network peer, and a configuration an operator supplies. A
//! hand-rolled enum, matching `rrpir-lwe`/`rrpir-uipir`/`rrpir-timetravel`'s
//! house style (no `thiserror`/`anyhow`).
//!
//! # Design / architecture
//!
//! Only `Debug` is derived, not `Clone`/`PartialEq` — `segmented_cuckoo`'s
//! own [`CuckooError`] derives only `Debug` too (its `InvalidParams(String)`
//! variant is not `Clone`), so wrapping it caps what this enum can derive.
//! Tests match on variants (or read `Display`) rather than compare equality,
//! matching how `segmented-cuckoo`'s own tests use `CuckooError`.
//!
//! Errors from the three crates this one composes
//! ([`rrpir_lwe::LweError`], [`rrpir_uipir::UipirError`],
//! [`rrpir_timetravel::TtError`]) and from the KV-SCF ([`CuckooError`]) are
//! wrapped via [`From`] rather than re-declared, exactly as `rrpir-uipir`
//! wraps `rrpir_lwe::LweError` and `rrpir-timetravel` wraps
//! `rrpir_uipir::UipirError`.
//!
//! # Related files
//!
//! Every other module in this crate.

use segmented_cuckoo::CuckooError;
use std::fmt;

/// Errors returned by `rrpir-keyword`'s fallible entry points.
#[derive(Debug)]
pub enum KeywordError {
    /// [`crate::KeywordConfig::validate`]: the filter false-positive term
    /// of Theorem 7.1 exceeds the `2^-(kappa+1)` budget this layer holds it
    /// to.
    FilterTermExceedsBudget {
        /// `log2` of the computed filter term (a negative number; larger
        /// — closer to zero — is worse).
        log2_term: f64,
        /// The budget's exponent: the term must be `<= 2^-kappa_budget`.
        kappa_budget: u32,
    },
    /// No `plaintext_bits` in `1..=16` meets the index-decode noise budget
    /// at this deployment's geometry (mirrors
    /// [`rrpir_lwe::LweError::NoFeasiblePlaintextBits`], surfaced directly
    /// since it can arise before any per-scheme `LweError` exists to wrap).
    NoFeasiblePlaintextBits,
    /// A batch names the same key more than once (as live at the same
    /// time) — either two `Insert`s of it with no `Delete` between them,
    /// or the initial `(key, value)` list handed to
    /// [`crate::KeywordServer::new`] repeats a key.
    DuplicateKey,
    /// A block's `Insert` names a key already live at the point in the
    /// batch it is validated.
    KeyAlreadyExists,
    /// A block's `Update`/`Delete` names a key that is not live at the
    /// point in the batch it is validated.
    KeyNotFound,
    /// A `KeywordOp`'s value has the wrong length for this deployment's
    /// configured `value_bits`.
    ValueLengthMismatch {
        /// Expected length in bytes.
        expected: usize,
        /// Length actually supplied.
        got: usize,
    },
    /// A rebuild still could not hold the post-block live map after
    /// [`crate::server::MAX_REBUILD_ATTEMPTS`] successive doublings. The
    /// server that returned this is now [`KeywordError::ServerPoisoned`]
    /// for every later call — see that variant.
    RebuildStillFull,
    /// A [`crate::KeywordServer`] hit an unrecoverable error partway
    /// through a rebuild (after already discarding part of its old store
    /// in `apply_block`'s pass 2, so there is no consistent state left to
    /// serve from) and is refusing every further call. The only way
    /// forward is a fresh deployment.
    ServerPoisoned,
    /// A [`crate::KeywordClient`] rejected a `Block`'s transcript for one
    /// segment after one or more *other* segments in the same call had
    /// already accepted theirs — the segments can no longer be trusted to
    /// share one version, so this client refuses every further call until
    /// it is replaced by a fresh [`crate::KeywordItem::Rebuild`] (the only
    /// item that does not require the segments to already agree).
    ClientDesynchronized,
    /// A [`crate::KeywordClient`] finishing method was given a
    /// [`crate::KeywordPending`] issued before a [`crate::KeywordItem::Rebuild`]
    /// the client has since applied. The pending bakes in the old KV-SCF
    /// geometry (fingerprint, candidate buckets) and the old deployment's
    /// secrets, so it is rejected instead of decoded against the new one;
    /// draw a fresh query.
    StaleKeywordQuery {
        /// The rebuild epoch the query was issued under.
        issued_epoch: u32,
        /// The client's epoch now.
        current_epoch: u32,
    },
    /// [`crate::KeywordClient::settle_cells`] (or `segment_staleness`) named
    /// a segment this deployment does not have.
    SegmentOutOfRange {
        /// The segment that was named.
        segment: usize,
        /// This deployment's arity `d` (valid segments are `0..d`).
        arity: usize,
    },
    /// A [`crate::KeywordQuery`]/[`crate::KeywordAnswer`]/
    /// [`crate::KeywordItem::Block`]'s per-segment vector length does not
    /// match this deployment's arity `d`.
    ArityMismatch {
        /// Expected length (`d`).
        expected: usize,
        /// Length actually supplied.
        got: usize,
    },
    /// [`crate::workload::parse_block_counts`]: the supplied trace text is
    /// malformed — empty, missing an `inserts`/`updates`/`deletes` column
    /// in its header, or a row missing a needed field or holding a
    /// non-numeric value in one. This crate carries no trace data of its
    /// own, so the text is always something a caller loaded and passed in
    /// — a real trust boundary (ONR-005), never a compile-time asset.
    TraceParseError(String),
    /// [`crate::workload::value::encode_value`]: a balance does not fit in
    /// the workload's 96-bit field.
    BalanceOutOfRange {
        /// The largest representable balance.
        max: u128,
    },
    /// [`crate::workload::value::decode_value`]: the stored checksum does
    /// not match the balance bytes — a corrupted value decodes as this
    /// error, never as a (silently wrong) balance.
    ChecksumMismatch,
    /// Wraps a time-travel-level error from one segment's
    /// `TimeTravelClient` (as-of/history/join).
    TimeTravel(rrpir_timetravel::TtError),
    /// Wraps a UIPIR-level error from one segment's `Server`/`Client`
    /// (batch validation, version bookkeeping) that this crate did not
    /// already reduce to a more specific variant above.
    Uipir(rrpir_uipir::UipirError),
    /// Wraps a KV-SCF-level error (shape/capacity) from the underlying
    /// store construction.
    Cuckoo(CuckooError),
    /// Wraps an LWE-level error surfaced directly (e.g. from `Setup` or
    /// layout construction).
    Lwe(rrpir_lwe::LweError),
}

impl From<rrpir_timetravel::TtError> for KeywordError {
    fn from(e: rrpir_timetravel::TtError) -> Self {
        Self::TimeTravel(e)
    }
}

impl From<rrpir_uipir::UipirError> for KeywordError {
    fn from(e: rrpir_uipir::UipirError) -> Self {
        Self::Uipir(e)
    }
}

impl From<CuckooError> for KeywordError {
    fn from(e: CuckooError) -> Self {
        Self::Cuckoo(e)
    }
}

impl From<rrpir_lwe::LweError> for KeywordError {
    fn from(e: rrpir_lwe::LweError) -> Self {
        Self::Lwe(e)
    }
}

impl fmt::Display for KeywordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FilterTermExceedsBudget {
                log2_term,
                kappa_budget,
            } => write!(
                f,
                "filter term 2^{log2_term:.3} exceeds the budget 2^-{kappa_budget}"
            ),
            Self::NoFeasiblePlaintextBits => {
                write!(f, "no plaintext width in 1..=16 meets the noise budget")
            }
            Self::DuplicateKey => write!(f, "a key is named live more than once"),
            Self::KeyAlreadyExists => write!(f, "insert names a key that is already live"),
            Self::KeyNotFound => write!(f, "update/delete names a key that is not live"),
            Self::ValueLengthMismatch { expected, got } => write!(
                f,
                "value has the wrong length: expected {expected} bytes, got {got}"
            ),
            Self::RebuildStillFull => {
                write!(f, "a rebuild is still full after every doubling attempt")
            }
            Self::ServerPoisoned => write!(
                f,
                "this server hit an unrecoverable rebuild error and is refusing further calls"
            ),
            Self::ClientDesynchronized => write!(
                f,
                "this client's segments desynchronized and are refusing further calls until rejoined"
            ),
            Self::StaleKeywordQuery {
                issued_epoch,
                current_epoch,
            } => write!(
                f,
                "query issued at rebuild epoch {issued_epoch} is stale: client is at epoch {current_epoch}"
            ),
            Self::SegmentOutOfRange { segment, arity } => write!(
                f,
                "segment {segment} does not exist: this deployment has {arity} segments"
            ),
            Self::ArityMismatch { expected, got } => write!(
                f,
                "expected {expected} segments (this deployment's arity), got {got}"
            ),
            Self::TraceParseError(reason) => write!(f, "malformed trace input: {reason}"),
            Self::BalanceOutOfRange { max } => {
                write!(f, "balance exceeds the workload's 96-bit field (max {max})")
            }
            Self::ChecksumMismatch => write!(f, "value checksum does not match its balance"),
            Self::TimeTravel(e) => write!(f, "{e}"),
            Self::Uipir(e) => write!(f, "{e}"),
            Self::Cuckoo(e) => write!(f, "{e}"),
            Self::Lwe(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for KeywordError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_variant_displays_something_specific() {
        let variants: Vec<KeywordError> = vec![
            KeywordError::FilterTermExceedsBudget {
                log2_term: -10.0,
                kappa_budget: 41,
            },
            KeywordError::NoFeasiblePlaintextBits,
            KeywordError::DuplicateKey,
            KeywordError::KeyAlreadyExists,
            KeywordError::KeyNotFound,
            KeywordError::ValueLengthMismatch {
                expected: 14,
                got: 10,
            },
            KeywordError::RebuildStillFull,
            KeywordError::ServerPoisoned,
            KeywordError::ClientDesynchronized,
            KeywordError::StaleKeywordQuery {
                issued_epoch: 0,
                current_epoch: 1,
            },
            KeywordError::ArityMismatch {
                expected: 2,
                got: 3,
            },
            KeywordError::TraceParseError("empty input".to_string()),
            KeywordError::BalanceOutOfRange {
                max: (1u128 << 96) - 1,
            },
            KeywordError::ChecksumMismatch,
            KeywordError::TimeTravel(rrpir_timetravel::TtError::VersionMismatch {
                expected: 1,
                got: 2,
            }),
            KeywordError::Uipir(rrpir_uipir::UipirError::BadMagic),
            KeywordError::Cuckoo(CuckooError::NotFound),
            KeywordError::Lwe(rrpir_lwe::LweError::ZeroLweDim),
        ];
        let mut seen = std::collections::HashSet::new();
        for v in variants {
            let msg = v.to_string();
            assert!(!msg.is_empty());
            assert!(seen.insert(msg), "duplicate Display message for {v:?}");
        }
    }

    #[test]
    fn implements_std_error() {
        fn assert_error<E: std::error::Error>() {}
        assert_error::<KeywordError>();
    }
}
