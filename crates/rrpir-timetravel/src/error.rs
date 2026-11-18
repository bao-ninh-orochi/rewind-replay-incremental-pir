//! [`TtError`] — the crate's single error type.
//!
//! # Purpose
//!
//! Every fallible entry point in `rrpir-timetravel` returns `Result<_,
//! TtError>` instead of panicking, because its inputs cross real trust
//! boundaries (ONR-005 "trust nothing across a boundary"): an archive
//! handed to [`crate::TimeTravelClient::join`] or folded in via
//! [`crate::index::ArchiveIndex::ingest`]/[`crate::archive::VersionArchive::push`]
//! is exactly the kind of untrusted transcript sequence `rrpir-uipir`
//! itself already treats this way, and a target version handed to an
//! as-of query can simply name something the client no longer (or does
//! not yet) retain. A hand-rolled `Copy` enum, matching
//! `rrpir-lwe`/`rrpir-uipir`'s house style (no `thiserror`/`anyhow`).
//!
//! # Design / architecture
//!
//! [`rrpir_uipir::UipirError`] from the underlying calls this crate makes
//! (`Transcript::validate`, `IndexReader::apply_transcript`,
//! `IndexReader::read_at_pin`) is wrapped via [`From`] rather than
//! re-declared, exactly as `rrpir-uipir` itself wraps `rrpir_lwe::LweError`.
//!
//! # Related files
//!
//! Every other module in this crate; this is the leaf dependency.

use std::fmt;

/// Errors returned by `rrpir-timetravel`'s fallible entry points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TtError {
    /// A transcript's version is not exactly the next one expected:
    /// [`crate::index::ArchiveIndex::ingest`] and
    /// [`crate::archive::VersionArchive::push`] both require versions in
    /// strictly increasing, gap-free order, one at a time.
    VersionMismatch {
        /// The version required next.
        expected: u32,
        /// The version actually supplied.
        got: u32,
    },
    /// A requested version lies outside what is currently retained:
    /// below the retention floor (already pruned away) or above the
    /// latest ingested/applied version (has not happened yet). Returned
    /// by [`crate::index::ArchiveIndex::suffix`],
    /// [`crate::archive::VersionArchive::since`], and
    /// [`crate::TimeTravelClient`]'s `finish_as_of`/`history`/`prune_before`.
    VersionOutOfReach {
        /// The version asked for.
        requested: u32,
        /// The lowest version currently retained.
        floor: u32,
        /// The highest version currently retained.
        latest: u32,
    },
    /// An internal running-sum computation for `(record, cell)` left the
    /// valid range — either it would overflow `i32` outright, or (at
    /// [`crate::index::ArchiveIndex::ingest`]) it landed within `i32` but
    /// outside `(−p,p)`, the same bound
    /// [`rrpir_uipir::Staleness::apply`] enforces on `F`. For any
    /// transcript sequence that is an honest history of net changes to
    /// one real database, every running sum is exactly a difference of
    /// two in-range cell values and so always stays within `(−p,p)` (see
    /// [`crate::index`]'s module docs); this is reachable only from an
    /// archive whose transcripts do not form such a history — e.g. one a
    /// caller assembled by hand for [`crate::TimeTravelClient::join`] —
    /// so it is a typed error, rejected atomically, rather than a panic
    /// or a silently wrong answer (ONR-005).
    RunningSumOutOfRange {
        /// The offending record.
        record: u32,
        /// The offending cell.
        cell: u32,
    },
    /// [`crate::TimeTravelClient::join`]: the supplied archive slice,
    /// ingested from `base`, does not reach exactly the inner client's
    /// current version (too few transcripts or too many; a version gap
    /// partway through is reported more precisely as
    /// [`TtError::VersionMismatch`]).
    JoinIncomplete {
        /// The join's requested base version.
        base: u32,
        /// The version the supplied archive actually reached.
        reached: u32,
        /// The inner client's current version, which the archive must reach.
        target: u32,
    },
    /// The archive index's `latest()` no longer equals the inner client's
    /// `version()`. [`crate::TimeTravelClient`] maintains that invariant
    /// itself and exposes no mutable access to the inner client, so
    /// reaching this error requires an [`rrpir_uipir::IndexClient`]
    /// implementation that breaks its contract (changes its version from a
    /// pin move, a query or a layout event). Returned by every method that
    /// relies on the invariant (`apply_transcript`, `finish_*`, `history`,
    /// `replay_to`, the pin and layout operations): a typed error instead
    /// of a silently wrong as-of value or a panic.
    Desynchronized {
        /// The archive index's `latest()` at the time of the call.
        index_latest: u32,
        /// The inner client's `version()` at the time of the call.
        inner_version: u32,
    },
    /// Wraps an error from the underlying `rrpir-uipir` operation this
    /// crate delegated to (transcript validation, `apply_transcript`,
    /// `read_at_pin`).
    Uipir(rrpir_uipir::UipirError),
}

impl From<rrpir_uipir::UipirError> for TtError {
    fn from(e: rrpir_uipir::UipirError) -> Self {
        Self::Uipir(e)
    }
}

impl fmt::Display for TtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VersionMismatch { expected, got } => {
                write!(f, "version mismatch: expected {expected}, got {got}")
            }
            Self::VersionOutOfReach {
                requested,
                floor,
                latest,
            } => write!(
                f,
                "version {requested} is out of reach: retained range is [{floor}, {latest}]"
            ),
            Self::RunningSumOutOfRange { record, cell } => write!(
                f,
                "running sum at ({record},{cell}) is out of range: the archive is not a consistent history"
            ),
            Self::JoinIncomplete {
                base,
                reached,
                target,
            } => write!(
                f,
                "join from base {base} reached version {reached}, expected {target}"
            ),
            Self::Desynchronized {
                index_latest,
                inner_version,
            } => write!(
                f,
                "archive index (at {index_latest}) and inner client (at {inner_version}) have desynchronized"
            ),
            Self::Uipir(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for TtError {}

#[cfg(test)]
mod tests {
    //! `TtError` is a plain data type; the only behaviour worth pinning is
    //! that every variant has a non-empty, variant-specific `Display`
    //! message and that `UipirError` wraps through cleanly.

    use super::*;

    #[test]
    fn every_variant_displays_something_specific() {
        let variants = [
            TtError::VersionMismatch {
                expected: 2,
                got: 5,
            },
            TtError::VersionOutOfReach {
                requested: 1,
                floor: 2,
                latest: 9,
            },
            TtError::RunningSumOutOfRange { record: 1, cell: 2 },
            TtError::JoinIncomplete {
                base: 0,
                reached: 3,
                target: 5,
            },
            TtError::Desynchronized {
                index_latest: 1,
                inner_version: 3,
            },
            TtError::Uipir(rrpir_uipir::UipirError::BadMagic),
        ];
        let mut seen = std::collections::HashSet::new();
        for v in variants {
            let msg = v.to_string();
            assert!(!msg.is_empty());
            assert!(seen.insert(msg), "duplicate Display message for {v:?}");
        }
    }

    #[test]
    fn uipir_error_wraps_via_from() {
        let e: TtError = rrpir_uipir::UipirError::BadMagic.into();
        assert_eq!(e, TtError::Uipir(rrpir_uipir::UipirError::BadMagic));
    }

    #[test]
    fn implements_std_error() {
        fn assert_error<E: std::error::Error>() {}
        assert_error::<TtError>();
    }
}
