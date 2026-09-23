//! [`LweError`] — the crate's single error type.
//!
//! # Purpose
//!
//! Every fallible entry point in `rrpir-lwe` returns `Result<_, LweError>`
//! rather than panicking, because a `PublicParams`/`Query`/`Database` may
//! cross a trust boundary (a query length chosen by a network peer, a
//! record supplied by an untrusted loader) before it reaches this crate —
//! ONR-005 "trust nothing across a boundary". Internal invariants that a
//! caller cannot violate through the public API (e.g. an index this crate
//! itself already validated) may still `expect`/`assert` with a message;
//! see the module docs of [`crate::pir::Database::record`] for the one
//! place that applies.
//!
//! # Design / architecture
//!
//! A flat, hand-rolled enum (house style: no `thiserror`/`anyhow`, per
//! `CONTRIBUTING.md`). Every variant's fields are `Copy`, so the whole type
//! is `Copy` — cheap to construct, match, and propagate. The variant set is
//! exactly what the validated call sites in this crate need (see each
//! variant's doc comment for its origin); it is intentionally not a
//! generic "anything can go wrong" bag.
//!
//! # Related files
//!
//! Every other module in this crate; this is the leaf dependency.

use std::fmt;

/// Errors returned by `rrpir-lwe`'s fallible entry points.
///
/// All variants are recoverable in the sense that they leave no partial
/// state: every function that can return an `LweError` validates its
/// inputs *before* mutating anything (e.g. [`crate::patch_hint`] checks
/// every delta before applying any of them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LweError {
    /// [`crate::LweConfig::new`]: `lwe_dim` (the LWE dimension `n`) must be
    /// positive.
    ZeroLweDim,
    /// [`crate::LweConfig::new`]: `plaintext_bits` must be in
    /// `1..=`[`crate::noise::MAX_PLAINTEXT_BITS`].
    PlaintextBitsOutOfRange {
        /// The value that was rejected.
        got: u32,
        /// The largest value that would have been accepted
        /// ([`crate::noise::MAX_PLAINTEXT_BITS`]).
        max: u32,
    },
    /// [`crate::Layout::new`] / [`crate::Layout::for_scheme`]: `record_cells`
    /// (`w`, cells per record) must be positive.
    ZeroRecordCells,
    /// [`crate::Layout::new`] / [`crate::Layout::for_scheme`]:
    /// `records_per_row` (`ℓ`) must be positive.
    ZeroRecordsPerRow,
    /// A layout's derived shape (`ω = ℓ·w`, or `ρ·ω` cells) does not fit in
    /// `u32`/`usize` on this platform. Only reachable at pathological
    /// (multi-billion-cell) shapes.
    ShapeOverflow,
    /// [`crate::Database::from_records`]: the supplied slice's length does
    /// not equal `layout.num_records() * layout.record_cells()`.
    RecordsLengthMismatch {
        /// Expected length (`N̂·w`).
        expected: usize,
        /// Length actually supplied.
        got: usize,
    },
    /// [`crate::Database::from_records`]: a cell value is `>= p =
    /// 2^plaintext_bits` — the "every cell's high bits are zero"
    /// convention this crate relies on throughout.
    CellOutOfRange {
        /// The out-of-range value.
        value: u32,
        /// The plaintext modulus `p` the value must be below.
        modulus: u32,
    },
    /// An index-like value (a record index, a cell-within-record index)
    /// exceeded its bound: [`crate::query`]'s record index `>=
    /// layout.num_records()`, or a [`crate::patch::CellDelta`]'s `record`
    /// or `cell` field out of range.
    IndexOutOfRange {
        /// What kind of index this was (e.g. `"record index"`,
        /// `"cell offset"`), for a readable message.
        what: &'static str,
        /// The rejected index.
        index: u32,
        /// The exclusive upper bound the index must stay below.
        bound: u32,
    },
    /// A query/answer/hint vector has the wrong length for the
    /// `PublicParams`/`Database` it was matched against — e.g.
    /// [`crate::answer`] called with a [`crate::Query`] sized for a
    /// different [`crate::Layout`], or [`crate::recover`] called with an
    /// [`crate::Answer`] sized for a different [`crate::Hint`].
    VectorLengthMismatch {
        /// Which vector this was (e.g. `"query"`, `"answer"`, `"hint"`).
        what: &'static str,
        /// Expected length.
        expected: usize,
        /// Length actually supplied.
        got: usize,
    },
    /// [`crate::noise::index_pir_params`]: no `plaintext_bits` in
    /// `1..=MAX_PLAINTEXT_BITS` meets the requested correctness budget at
    /// this database shape (astronomically large `rows` or `kappa`).
    NoFeasiblePlaintextBits,
    /// [`crate::Database::grow_rows`] / [`crate::Layout::with_rows`] with a
    /// `rows` value that would drop existing rows.
    RowsMustNotShrink {
        /// The layout's current row count `ρ`.
        current: u32,
        /// The row count that was requested.
        requested: u32,
    },
}

impl fmt::Display for LweError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroLweDim => write!(f, "LWE dimension n must be positive"),
            Self::PlaintextBitsOutOfRange { got, max } => {
                write!(f, "plaintext_bits must be in 1..={max}, got {got}")
            }
            Self::ZeroRecordCells => write!(f, "record_cells (w) must be positive"),
            Self::ZeroRecordsPerRow => write!(f, "records_per_row (\u{2113}) must be positive"),
            Self::ShapeOverflow => write!(f, "layout shape overflowed u32/usize"),
            Self::RecordsLengthMismatch { expected, got } => write!(
                f,
                "records length mismatch: expected {expected} cells, got {got}"
            ),
            Self::CellOutOfRange { value, modulus } => write!(
                f,
                "cell value {value} is out of range: must be < p = {modulus}"
            ),
            Self::IndexOutOfRange { what, index, bound } => {
                write!(f, "{what} {index} out of range: must be < {bound}")
            }
            Self::VectorLengthMismatch {
                what,
                expected,
                got,
            } => write!(
                f,
                "{what} has the wrong length: expected {expected}, got {got}"
            ),
            Self::NoFeasiblePlaintextBits => {
                write!(
                    f,
                    "no plaintext_bits meets the requested correctness budget"
                )
            }
            Self::RowsMustNotShrink { current, requested } => write!(
                f,
                "rows must not shrink: current {current} rows, requested {requested}"
            ),
        }
    }
}

impl std::error::Error for LweError {}

#[cfg(test)]
mod tests {
    //! `LweError` is a plain data type; the only behaviour worth pinning is
    //! that every variant has a non-empty, variant-specific `Display`
    //! message (a future refactor that collapses two variants into the
    //! same wording would be a real regression in error clarity).

    use super::*;

    #[test]
    fn every_variant_displays_something_specific() {
        let variants = [
            LweError::ZeroLweDim,
            LweError::PlaintextBitsOutOfRange { got: 99, max: 16 },
            LweError::ZeroRecordCells,
            LweError::ZeroRecordsPerRow,
            LweError::ShapeOverflow,
            LweError::RecordsLengthMismatch {
                expected: 4,
                got: 3,
            },
            LweError::CellOutOfRange {
                value: 300,
                modulus: 256,
            },
            LweError::IndexOutOfRange {
                what: "record index",
                index: 9,
                bound: 4,
            },
            LweError::VectorLengthMismatch {
                what: "query",
                expected: 4,
                got: 3,
            },
            LweError::NoFeasiblePlaintextBits,
            LweError::RowsMustNotShrink {
                current: 8,
                requested: 4,
            },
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
        assert_error::<LweError>();
    }
}
