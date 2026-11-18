//! [`UipirError`] — the crate's single error type.
//!
//! # Purpose
//!
//! Every fallible entry point in `rrpir-uipir` returns `Result<_,
//! UipirError>` instead of panicking, because its inputs cross real trust
//! boundaries (ONR-005 "trust nothing across a boundary"): a batch from an
//! application, a transcript decoded off the wire or received from a
//! server, a query answer received from a server. A hand-rolled `Copy`
//! enum, matching `rrpir-lwe`'s house style (no `thiserror`/`anyhow`).
//!
//! # Design / architecture
//!
//! One flat enum serves every module: `DBMutation`'s batch validation,
//! `Transcript::validate`/the wire codec (which share the same
//! record/cell/delta range checks — a malformed byte stream and a
//! hand-built out-of-range `Transcript` are the same failure at different
//! call sites), `Staleness::apply`'s integer-overflow guard, and the
//! `Server`/`Client` version and pin bookkeeping. [`rrpir_lwe::LweError`] from the
//! underlying `rrpir-lwe` calls this crate makes (`patch_hint`,
//! `recover`, `answer`, …) is wrapped via [`From`] rather than
//! re-declared.
//!
//! # Related files
//!
//! Every other module in this crate; this is the leaf dependency.

use std::fmt;

/// Errors returned by `rrpir-uipir`'s fallible entry points.
///
/// Every variant is recoverable: every function that can return a
/// `UipirError` validates its input *before* mutating any state (batches
/// are checked in full before any cell is written; transcripts are
/// checked in full before any staleness entry is updated) — see each call
/// site's doc comment for the atomicity guarantee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UipirError {
    /// A record index (a batch [`crate::batch::Update::index`], or a
    /// transcript/codec entry's record field) is `>=` the database's
    /// `N̂`.
    RecordIndexOutOfRange {
        /// The rejected index.
        index: u32,
        /// The exclusive upper bound (`N̂`).
        bound: u32,
    },
    /// A transcript/codec entry's cell field `κ` is `>= w`.
    CellIndexOutOfRange {
        /// The rejected cell offset.
        index: u32,
        /// The exclusive upper bound (`w`).
        bound: u32,
    },
    /// A batch [`crate::batch::Update::value`] has a length other than
    /// `w` (the record width).
    RecordValueLengthMismatch {
        /// Expected length (`w`).
        expected: usize,
        /// Length actually supplied.
        got: usize,
    },
    /// A batch update's cell value is `>= p = 2^plaintext_bits`.
    CellValueOutOfRange {
        /// The out-of-range value.
        value: u32,
        /// The plaintext modulus `p` the value must be below.
        modulus: u32,
    },
    /// A transcript/codec entry's signed difference `γ` is `0`. Valid
    /// transcripts list only cells whose net change is nonzero (paper
    /// §4: "the list of `(j,κ,γ)` with net change `γ≠0`").
    ZeroDelta {
        /// The entry's record.
        record: u32,
        /// The entry's cell.
        cell: u32,
    },
    /// A transcript/codec entry's `|γ|` is `>= p` — outside the
    /// `(−p,p)` range Proposition 4.6 and Remark 4.2 require.
    DeltaOutOfRange {
        /// The entry's record.
        record: u32,
        /// The entry's cell.
        cell: u32,
        /// The out-of-range signed delta.
        delta: i32,
    },
    /// [`crate::Transcript::validate`]: entries are not in strict
    /// `(record, cell)` order, or a `(record, cell)` pair repeats. A
    /// canonical transcript (paper §4: "entries name records and
    /// cells", `rrpir-uipir`'s own `DBMutation`/codec output) never
    /// triggers this; it exists for a transcript reconstructed by a
    /// caller outside this crate.
    EntriesNotCanonical {
        /// Index into the entry slice where the ordering broke.
        at: usize,
    },
    /// [`crate::Staleness::apply`]: folding a transcript entry into `F`
    /// would push that cell's staleness outside `(−p,p)` — a violation
    /// of the invariant `F = D_k − D_{t̄}` (Remark 4.2), so the whole
    /// transcript is rejected and `F` is left unchanged.
    StalenessOutOfRange {
        /// The offending record.
        record: u32,
        /// The offending cell.
        cell: u32,
    },
    /// A [`crate::Transcript`]/answer's version does not match what the
    /// caller expected: [`crate::Client::apply_transcript`] requires
    /// `t.version() == self.version() + 1`;
    /// [`crate::Client::finish`]/`finish_rewound`/`read_at_pin` require
    /// the answer's version to equal the client's version;
    /// [`crate::Server::track_pin`] requires `pin == self.version()`;
    /// [`crate::Client::move_pin_by_download`] requires the offered
    /// hint's version to equal the client's version.
    VersionMismatch {
        /// The version the caller required.
        expected: u32,
        /// The version actually supplied.
        got: u32,
    },
    /// [`crate::Server::answer_rewound`]: the query's claimed pin is not
    /// currently tracked ([`crate::Server::track_pin`] was never called
    /// for it, or [`crate::Server::untrack_pin`] already removed it).
    PinNotTracked {
        /// The untracked pin.
        pin: u32,
    },
    /// A query/answer vector has the wrong length for the layout it was
    /// matched against (e.g. an [`crate::ServerAnswer`] built for a
    /// different deployment fed to [`crate::Client::finish`]).
    LengthMismatch {
        /// Which vector this was (e.g. `"query"`, `"answer"`).
        what: &'static str,
        /// Expected length.
        expected: usize,
        /// Length actually supplied.
        got: usize,
    },
    /// A wire-decoded transcript's magic bytes do not match `"RRT1"`.
    BadMagic,
    /// A varint in a wire-decoded transcript uses more than 5 bytes (the
    /// maximum for a `u32`) or its continuation bit never terminates
    /// before the byte slice ends.
    VarintTooLong,
    /// A wire-decoded transcript's byte slice ended before a field
    /// (magic, a varint, a delta) was fully read.
    UnexpectedEof,
    /// A wire-decoded transcript has bytes left over after its last
    /// field — the codec has no framing, so a conforming encoding
    /// consumes the whole slice.
    TrailingBytes,
    /// A wire-decoded transcript has a record group whose `cell_count`
    /// field is `0`. The codec spec requires every emitted group to
    /// have at least one cell; grouping records with no cells is not
    /// canonical (the empty transcript has zero *groups*, not a group
    /// with zero cells).
    ZeroCellCount,
    /// [`crate::Client::finish`]/`read_at_pin`/`finish_rewound`: `p` is a
    /// precomputed-query [`crate::Pending`] that was issued at a pin the
    /// client has since moved away from (`move_pin_by_patch` or
    /// `move_pin_by_download`, or a partial settle, which leaves no single
    /// pin: `None`). Its cached decode material (`c = s·H`) was computed
    /// against the *old* hint; finishing it against the current one would
    /// silently decode garbage rather than error. A fresh
    /// (non-precomputed) `Pending` is never affected by this and always
    /// decodes correctly across a pin move or a settle.
    PreparedQueryStale {
        /// The pin the client had when `p` was issued (`None`: its hint
        /// described no single version).
        issued_at_pin: Option<u32>,
        /// The client's pin now (`None`: no single version).
        current_pin: Option<u32>,
    },
    /// [`crate::Client::finish_rewound`]/`read_at_pin_rewound`: the client
    /// has settled some cells individually, so its hint describes no single
    /// version and [`crate::Client::pin`] is `None`. Server-side `Rewind`
    /// ([`crate::Server::answer_rewound`]) rewinds to a *version* the server
    /// tracks and cannot know the client's per-cell `F`; such an answer
    /// cannot be decoded here. Use a client-side `Rewind`, or move the pin
    /// by patching/downloading first.
    NoSingleVersionPin,
    /// [`crate::Client::finish`]/`read_at_pin`/`finish_rewound`: `p` was
    /// issued under a different [`crate::HintEpoch`] than the client's
    /// current one -- the client's hint or whole deployment was replaced
    /// (a rebuild resize, a pin move for a precomputed query) while the
    /// query was in flight. Decoding it would silently yield a wrong
    /// record whenever the new deployment has the same shape, so it is
    /// rejected; draw a fresh query.
    HintEpochChanged {
        /// The epoch the query was issued under.
        issued: crate::HintEpoch,
        /// The client's epoch now.
        current: crate::HintEpoch,
    },
    /// A finishing method was given an answer rewound (or not) in the
    /// wrong place: [`crate::Client::finish`]/`read_at_pin` need an answer
    /// the *client* still has to rewind (`rewound_to == None`);
    /// [`crate::Client::finish_rewound`]/`read_at_pin_rewound` need one the
    /// *server* already rewound to the client's own pin
    /// (`rewound_to == Some(pin)`). Mixing them rewinds twice or not at
    /// all and silently decodes a wrong record, so it is rejected. Also
    /// raised if the server rewound to a different pin than the client's.
    RewindPlacementMismatch {
        /// What the finishing method required of
        /// [`crate::ServerAnswer::rewound_to`].
        expected: Option<u32>,
        /// What the answer carried.
        got: Option<u32>,
    },
    /// Wraps an error from the underlying `rrpir-lwe` operation this
    /// crate delegated to (e.g. [`crate::Server::apply_batch`]'s
    /// hint-service patch, [`crate::Client::move_pin_by_patch`]'s
    /// `patch_hint`/`repair_prepared`, or `answer`/`recover` inside
    /// [`crate::Server::answer`]/[`crate::Client::finish`]).
    Lwe(rrpir_lwe::LweError),
}

impl From<rrpir_lwe::LweError> for UipirError {
    fn from(e: rrpir_lwe::LweError) -> Self {
        Self::Lwe(e)
    }
}

impl fmt::Display for UipirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RecordIndexOutOfRange { index, bound } => {
                write!(f, "record index {index} out of range: must be < {bound}")
            }
            Self::CellIndexOutOfRange { index, bound } => {
                write!(f, "cell index {index} out of range: must be < {bound}")
            }
            Self::RecordValueLengthMismatch { expected, got } => write!(
                f,
                "record value has the wrong length: expected {expected} cells, got {got}"
            ),
            Self::CellValueOutOfRange { value, modulus } => write!(
                f,
                "cell value {value} is out of range: must be < p = {modulus}"
            ),
            Self::ZeroDelta { record, cell } => {
                write!(f, "entry ({record},{cell}) has a zero delta")
            }
            Self::DeltaOutOfRange {
                record,
                cell,
                delta,
            } => write!(f, "entry ({record},{cell}) delta {delta} is out of range"),
            Self::EntriesNotCanonical { at } => {
                write!(f, "transcript entries are not canonical at index {at}")
            }
            Self::StalenessOutOfRange { record, cell } => write!(
                f,
                "staleness at ({record},{cell}) would leave (-p,p) over Z"
            ),
            Self::VersionMismatch { expected, got } => {
                write!(f, "version mismatch: expected {expected}, got {got}")
            }
            Self::PinNotTracked { pin } => write!(f, "pin {pin} is not tracked"),
            Self::LengthMismatch {
                what,
                expected,
                got,
            } => write!(
                f,
                "{what} has the wrong length: expected {expected}, got {got}"
            ),
            Self::BadMagic => write!(f, "bad transcript magic bytes"),
            Self::VarintTooLong => write!(f, "varint exceeds 5 bytes"),
            Self::UnexpectedEof => write!(f, "unexpected end of transcript bytes"),
            Self::TrailingBytes => write!(f, "trailing bytes after transcript"),
            Self::ZeroCellCount => write!(f, "record group has a zero cell_count"),
            Self::PreparedQueryStale {
                issued_at_pin,
                current_pin,
            } => {
                let show = |v: &Option<u32>| match v {
                    Some(pin) => format!("pin {pin}"),
                    None => "no single-version pin".to_string(),
                };
                write!(
                    f,
                    "prepared query issued at {} is stale: the client is now at {}",
                    show(issued_at_pin),
                    show(current_pin)
                )
            }
            Self::NoSingleVersionPin => write!(
                f,
                "the client's hint describes no single version (cells were settled \
                 individually): a server-rewound answer cannot be decoded"
            ),
            Self::HintEpochChanged { issued, current } => write!(
                f,
                "query issued under hint epoch (generation {}) is stale: client is at \
                 generation {}{}",
                issued.generation(),
                current.generation(),
                if issued.seed() == current.seed() {
                    ""
                } else {
                    " of a different deployment (seed changed)"
                }
            ),
            Self::RewindPlacementMismatch { expected, got } => {
                let show = |v: &Option<u32>| match v {
                    Some(pin) => format!("rewound by the server to pin {pin}"),
                    None => "not rewound (the client must rewind it)".to_string(),
                };
                write!(
                    f,
                    "answer placement mismatch: expected an answer {}, got one {}",
                    show(expected),
                    show(got)
                )
            }
            Self::Lwe(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for UipirError {}

#[cfg(test)]
mod tests {
    //! `UipirError` is a plain data type; the only behaviour worth
    //! pinning is that every variant has a non-empty, variant-specific
    //! `Display` message and that `LweError` wraps through cleanly.

    use super::*;

    /// A `HintEpoch` with the given seed byte and generation, built the
    /// public way: a client's epoch bumped `generation` times.
    fn epoch(seed_byte: u8, generation: u64) -> crate::HintEpoch {
        use rrpir_lwe::{Database, Frodo, Layout, LweConfig, setup};
        let layout = Layout::new(2, 1, 1).unwrap();
        let config = LweConfig::new(8, 4).unwrap();
        let db = Database::from_records(layout, &[1, 2], 4).unwrap();
        let built = setup::<Frodo>(config, db, [seed_byte; 32]).unwrap();
        let (_server, public) = crate::Server::new(built, 0);
        let mut client = crate::Client::<Frodo>::new(&public, 0);
        for _ in 0..generation {
            client.move_pin_by_patch().unwrap();
        }
        client.hint_epoch()
    }

    #[test]
    fn every_variant_displays_something_specific() {
        let variants = [
            UipirError::RecordIndexOutOfRange { index: 9, bound: 4 },
            UipirError::CellIndexOutOfRange { index: 9, bound: 4 },
            UipirError::RecordValueLengthMismatch {
                expected: 4,
                got: 3,
            },
            UipirError::CellValueOutOfRange {
                value: 300,
                modulus: 256,
            },
            UipirError::ZeroDelta { record: 1, cell: 2 },
            UipirError::DeltaOutOfRange {
                record: 1,
                cell: 2,
                delta: 300,
            },
            UipirError::EntriesNotCanonical { at: 3 },
            UipirError::StalenessOutOfRange { record: 1, cell: 2 },
            UipirError::VersionMismatch {
                expected: 2,
                got: 5,
            },
            UipirError::PinNotTracked { pin: 3 },
            UipirError::LengthMismatch {
                what: "answer",
                expected: 4,
                got: 3,
            },
            UipirError::BadMagic,
            UipirError::VarintTooLong,
            UipirError::UnexpectedEof,
            UipirError::TrailingBytes,
            UipirError::ZeroCellCount,
            UipirError::PreparedQueryStale {
                issued_at_pin: Some(0),
                current_pin: Some(3),
            },
            UipirError::PreparedQueryStale {
                issued_at_pin: Some(0),
                current_pin: None,
            },
            UipirError::NoSingleVersionPin,
            UipirError::HintEpochChanged {
                issued: epoch(0, 0),
                current: epoch(0, 1),
            },
            UipirError::RewindPlacementMismatch {
                expected: None,
                got: Some(1),
            },
            UipirError::Lwe(rrpir_lwe::LweError::ZeroLweDim),
        ];
        let mut seen = std::collections::HashSet::new();
        for v in variants {
            let msg = v.to_string();
            assert!(!msg.is_empty());
            assert!(seen.insert(msg), "duplicate Display message for {v:?}");
        }
    }

    #[test]
    fn lwe_error_wraps_via_from() {
        let e: UipirError = rrpir_lwe::LweError::ZeroLweDim.into();
        assert_eq!(e, UipirError::Lwe(rrpir_lwe::LweError::ZeroLweDim));
    }

    #[test]
    fn implements_std_error() {
        fn assert_error<E: std::error::Error>() {}
        assert_error::<UipirError>();
    }
}
