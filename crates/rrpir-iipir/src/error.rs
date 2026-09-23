//! [`IipirError`] — the crate's single error type.
//!
//! # Purpose
//!
//! Every fallible entry point in `rrpir-iipir` returns `Result<_,
//! IipirError>` instead of panicking, because its inputs cross real trust
//! boundaries (ONR-005): a batch of `IncOp`s from an application, a
//! [`crate::server::StreamItem`] a client folds in, an initial record set
//! at setup. A hand-rolled `Copy` enum, matching `rrpir-uipir`/`rrpir-lwe`'s
//! house style (no `thiserror`/`anyhow`).
//!
//! # Design / architecture
//!
//! One flat enum covers [`crate::server::IncServer::setup`]'s input
//! validation, [`crate::server::IncServer::apply`]'s in-order dry run, and
//! [`crate::client::IncClient::apply`]'s stream-item bookkeeping.
//! [`rrpir_uipir::UipirError`] and [`rrpir_lwe::LweError`] from the calls
//! this crate delegates to (`apply_batch`, `grow_rows`, building a new
//! `Setup` at resize) are wrapped via [`From`] rather than re-declared.
//!
//! # Related files
//!
//! Every other module in this crate; this is the leaf dependency.

use std::fmt;

/// Errors returned by `rrpir-iipir`'s fallible entry points.
///
/// Every variant is recoverable: [`crate::server::IncServer::setup`] and
/// [`crate::server::IncServer::apply`] validate their input in full before
/// changing any state (see each call's own doc comment for the exact
/// atomicity guarantee).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IipirError {
    /// [`crate::server::IncServer::setup`]: `capacity` (`N̂`) must be
    /// positive.
    ZeroCapacity,
    /// [`crate::server::IncServer::setup`]: `records.len()` must equal
    /// `capacity`.
    RecordsLengthMismatch {
        /// Expected length (`N̂`).
        expected: usize,
        /// Length actually supplied.
        got: usize,
    },
    /// A batch op's value (or `setup`'s per-slot value) has a length other
    /// than `w`, the record width.
    RecordValueLengthMismatch {
        /// Expected length (`w`).
        expected: usize,
        /// Length actually supplied.
        got: usize,
    },
    /// A batch op's value (or `setup`'s per-slot value) has a cell `>= p`.
    CellValueOutOfRange {
        /// The out-of-range value.
        value: u32,
        /// The plaintext modulus `p` the value must be below.
        modulus: u32,
    },
    /// An `Insert`/`InsertAt`/`Update` would write the all-zero record,
    /// which stands for `⊥` (paper §3.2: "no insert or update writes the
    /// all-zero record").
    WouldWriteAllZero {
        /// The slot the offending op targets.
        slot: u32,
    },
    /// [`crate::server::IncServer::setup`]: a live (`Some`) initial record
    /// is the all-zero record (paper §5: "we also require that `DB_0`
    /// hold none").
    SetupAllZeroRecord {
        /// The offending slot.
        slot: u32,
    },
    /// `InsertAt`'s slot is `>=` the deployment's capacity at the start of
    /// this batch (never the capacity a same-batch resize would reach).
    SlotOutOfRange {
        /// The rejected slot.
        slot: u32,
        /// The exclusive upper bound (the batch's starting capacity).
        capacity: u32,
    },
    /// `InsertAt` targets a slot that is currently filled.
    SlotOccupied {
        /// The occupied slot.
        slot: u32,
    },
    /// `Update`/`Delete` targets a slot that is currently empty.
    SlotEmpty {
        /// The empty slot.
        slot: u32,
    },
    /// A resize ([`crate::server::ResizeMode::Rebuild`]) or growth
    /// ([`crate::server::ResizeMode::AppendRows`]) would leave the
    /// deployment's fixed `plaintext_bits` without enough noise margin at
    /// the new geometry ([`rrpir_lwe::meets_budget`]) — the designed limit
    /// of unbounded resizing (the admissible `plaintext_bits` is
    /// non-increasing in the row count), not a bug.
    CapacityExceedsParameters {
        /// The capacity the resize/growth was attempting to reach.
        capacity: u32,
    },
    /// [`crate::server::ResizeMode::AppendRows`]: this batch would need
    /// more rows than `max_rows` allows.
    GrowthExceedsMaxRows {
        /// The row count this batch's inserts need.
        needed_rows: u32,
        /// The deployment's fixed row ceiling.
        max_rows: u32,
    },
    /// [`crate::client::IncClient::apply`] on a
    /// [`crate::server::StreamItem::Resize`] whose version does not equal
    /// the client's current tracked version (a resize can only be adopted
    /// at the version it was computed at).
    VersionMismatch {
        /// The version the client expected.
        expected: u32,
        /// The version actually supplied.
        got: u32,
    },
    /// Wraps an error from the underlying `rrpir-uipir` call this crate
    /// delegated to.
    Uipir(rrpir_uipir::UipirError),
    /// Wraps an error from the underlying `rrpir-lwe` call this crate
    /// delegated to (building a new `Setup`/`Layout` at resize).
    Lwe(rrpir_lwe::LweError),
}

impl From<rrpir_uipir::UipirError> for IipirError {
    fn from(e: rrpir_uipir::UipirError) -> Self {
        Self::Uipir(e)
    }
}

impl From<rrpir_lwe::LweError> for IipirError {
    fn from(e: rrpir_lwe::LweError) -> Self {
        Self::Lwe(e)
    }
}

impl fmt::Display for IipirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroCapacity => write!(f, "capacity must be positive"),
            Self::RecordsLengthMismatch { expected, got } => write!(
                f,
                "records length mismatch: expected {expected} slots, got {got}"
            ),
            Self::RecordValueLengthMismatch { expected, got } => write!(
                f,
                "record value has the wrong length: expected {expected} cells, got {got}"
            ),
            Self::CellValueOutOfRange { value, modulus } => write!(
                f,
                "cell value {value} is out of range: must be < p = {modulus}"
            ),
            Self::WouldWriteAllZero { slot } => write!(
                f,
                "slot {slot}: insert/update would write the all-zero record (reserved for bottom)"
            ),
            Self::SetupAllZeroRecord { slot } => write!(
                f,
                "slot {slot}: initial live record is all-zero (reserved for bottom)"
            ),
            Self::SlotOutOfRange { slot, capacity } => {
                write!(f, "slot {slot} out of range: must be < {capacity}")
            }
            Self::SlotOccupied { slot } => write!(f, "slot {slot} is already occupied"),
            Self::SlotEmpty { slot } => write!(f, "slot {slot} is empty"),
            Self::CapacityExceedsParameters { capacity } => write!(
                f,
                "capacity {capacity} exceeds the noise budget for the fixed plaintext width"
            ),
            Self::GrowthExceedsMaxRows {
                needed_rows,
                max_rows,
            } => write!(
                f,
                "growth needs {needed_rows} rows, more than the fixed max_rows = {max_rows}"
            ),
            Self::VersionMismatch { expected, got } => {
                write!(f, "version mismatch: expected {expected}, got {got}")
            }
            Self::Uipir(e) => write!(f, "{e}"),
            Self::Lwe(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for IipirError {}

#[cfg(test)]
mod tests {
    //! `IipirError` is a plain data type; the only behaviour worth pinning
    //! is that every variant has a non-empty, variant-specific `Display`
    //! message and that both wrapped error types convert through cleanly.

    use super::*;

    #[test]
    fn every_variant_displays_something_specific() {
        let variants = [
            IipirError::ZeroCapacity,
            IipirError::RecordsLengthMismatch {
                expected: 4,
                got: 3,
            },
            IipirError::RecordValueLengthMismatch {
                expected: 4,
                got: 3,
            },
            IipirError::CellValueOutOfRange {
                value: 300,
                modulus: 256,
            },
            IipirError::WouldWriteAllZero { slot: 2 },
            IipirError::SetupAllZeroRecord { slot: 3 },
            IipirError::SlotOutOfRange {
                slot: 9,
                capacity: 4,
            },
            IipirError::SlotOccupied { slot: 1 },
            IipirError::SlotEmpty { slot: 5 },
            IipirError::CapacityExceedsParameters { capacity: 1024 },
            IipirError::GrowthExceedsMaxRows {
                needed_rows: 10,
                max_rows: 8,
            },
            IipirError::VersionMismatch {
                expected: 2,
                got: 5,
            },
            IipirError::Uipir(rrpir_uipir::UipirError::PinNotTracked { pin: 1 }),
            IipirError::Lwe(rrpir_lwe::LweError::ZeroLweDim),
        ];
        let mut seen = std::collections::HashSet::new();
        for v in variants {
            let msg = v.to_string();
            assert!(!msg.is_empty());
            assert!(seen.insert(msg), "duplicate Display message for {v:?}");
        }
    }

    #[test]
    fn wraps_uipir_and_lwe_errors_via_from() {
        let e: IipirError = rrpir_uipir::UipirError::PinNotTracked { pin: 7 }.into();
        assert_eq!(
            e,
            IipirError::Uipir(rrpir_uipir::UipirError::PinNotTracked { pin: 7 })
        );
        let e: IipirError = rrpir_lwe::LweError::ZeroLweDim.into();
        assert_eq!(e, IipirError::Lwe(rrpir_lwe::LweError::ZeroLweDim));
    }

    #[test]
    fn implements_std_error() {
        fn assert_error<E: std::error::Error>() {}
        assert_error::<IipirError>();
    }
}
