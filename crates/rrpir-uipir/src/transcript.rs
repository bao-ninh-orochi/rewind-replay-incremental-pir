//! [`Transcript`] — the canonical, per-batch list of changed cells (paper
//! §3.2 Fig. 1(b), §4 `DBMutation`).
//!
//! # Purpose
//!
//! `DBMutation` publishes one entry per changed cell — the record `j`,
//! the cell `κ`, and the net integer change `γ` over the batch — so that
//! `StalenessUpdate` can fold it into `F` and, on the wire
//! ([`crate::codec`]), so that a client can reconstruct exactly the same
//! entries. This module owns the in-memory shape and the one invariant
//! every consumer relies on: a `Transcript`'s entries are *canonical* —
//! sorted strictly by `(record, cell)`, each pair appearing at most once,
//! every `γ` nonzero and in `(−p, p)`.
//!
//! # Design / architecture
//!
//! `Transcript` has no public constructor: the only two places a
//! `Transcript` is built are [`crate::server::Server::apply_batch`]
//! (which builds it canonically by construction, via
//! `NetChangeTracker` below) and [`crate::codec::decode`] (which
//! checks canonicity while parsing). Both use the crate-private
//! `Transcript::from_parts`. [`Transcript::validate`] is the public
//! re-check for a `Transcript` a caller assembled some other way (a
//! deserialized value, a test fixture) — the same rules `codec::decode`
//! enforces inline, stated once here so the two never drift apart.
//!
//! `NetChangeTracker` implements the paper's net-change rule directly:
//! "apply each `(update,j,v)` in `B` in order, adding `v[κ]−D[j][κ]` to
//! the net change of cell `(j,κ)` before writing it" (§4). Tracking
//! `(original, latest)` per touched cell instead of literally summing
//! per-op deltas is equivalent — the deltas telescope — and sidesteps any
//! intermediate-sum overflow question, since `original` and `latest` are
//! each already in `[0,p)`.
//!
//! # Complexity
//!
//! `validate`: `O(|entries|)`. `NetChangeTracker`: `O(τw log(τw))` for a
//! batch of `τ` operations on `w`-cell records (the `BTreeMap` is keyed
//! by `(record, cell)`, so iteration order is already the canonical
//! order — no separate sort step).
//!
//! # Related files
//!
//! - [`crate::codec`] — the wire encoding of a `Transcript`.
//! - [`crate::staleness`] — folds a `Transcript`'s entries into `F`.
//! - [`crate::server`] — `Server::apply_batch` is `DBMutation`, and is
//!   this module's only in-crate producer of a fresh `Transcript`.

use crate::error::UipirError;
use rrpir_lwe::{CellDelta, LweScheme, PublicParams};
use std::collections::BTreeMap;

/// The shape a [`Transcript`] (or a wire-decoded one) must be checked
/// against: the database's `N̂`, `w`, and `plaintext_bits` — everything
/// [`Transcript::validate`] and [`crate::codec::decode`] need and nothing
/// they don't (no seed, no LWE dimension: those never bound a transcript
/// entry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscriptBounds {
    /// `N̂`, the number of records.
    pub num_records: u32,
    /// `w`, cells per record.
    pub record_cells: u32,
    /// `log2(p)` — bounds a delta's magnitude to `(−p, p)`.
    pub plaintext_bits: u32,
}

/// Derive a [`TranscriptBounds`] from a deployment's [`PublicParams`] —
/// the shape every `Server`/`Client` method needs to validate a batch,
/// transcript, or wire payload against.
pub(crate) fn bounds_of<S: LweScheme>(params: &PublicParams<S>) -> TranscriptBounds {
    TranscriptBounds {
        num_records: params.layout().num_records(),
        record_cells: params.layout().record_cells(),
        plaintext_bits: params.config().plaintext_bits(),
    }
}

/// The published record of one batch: the version it produced and the
/// canonical list of changed cells (paper §4, `trans`).
///
/// No public constructor — see the module docs for why, and
/// [`Transcript::validate`] for the invariant a value built outside this
/// crate (e.g. by [`crate::codec::decode`]) must satisfy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transcript {
    version: u32,
    entries: Vec<CellDelta>,
}

impl Transcript {
    /// Build a `Transcript` from already-canonical parts.
    ///
    /// # Constraints
    ///
    /// `entries` must already be sorted strictly by `(record, cell)`,
    /// with every `delta` nonzero. Both in-crate callers
    /// ([`crate::server::Server::apply_batch`] via
    /// [`NetChangeTracker::into_entries`], and [`crate::codec::decode`],
    /// which checks canonicity while parsing) uphold this; it is not
    /// re-checked here; callers that need the check should run
    /// [`Transcript::validate`] separately.
    pub(crate) fn from_parts(version: u32, entries: Vec<CellDelta>) -> Self {
        Self { version, entries }
    }

    /// The version this batch produced (`Setup` is version `0`; the
    /// `t`-th applied batch is version `t`).
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The canonical `(record, cell, γ)` entries.
    pub fn entries(&self) -> &[CellDelta] {
        &self.entries
    }

    /// Number of changed cells this batch published.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether this batch changed no cell at all — still a valid,
    /// version-incrementing transcript (paper §4: "a batch with no
    /// change is still a version").
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Check the canonical-transcript invariant against `b`: every entry
    /// names a record `< b.num_records` and a cell `< b.record_cells`,
    /// every `γ` is nonzero and in `(−p, p)`, and entries are sorted
    /// strictly by `(record, cell)` with no repeats.
    ///
    /// This is the untrusted-input boundary for a `Transcript` a caller
    /// built outside this crate; [`crate::codec::decode`] enforces the
    /// same rules while parsing (so a decoded `Transcript` already
    /// satisfies this), and
    /// [`crate::server::Server::apply_batch`]'s own construction always
    /// satisfies it by build (its own tests check that directly rather
    /// than through this method).
    ///
    /// # Errors
    ///
    /// [`UipirError::RecordIndexOutOfRange`], [`UipirError::CellIndexOutOfRange`],
    /// [`UipirError::ZeroDelta`], [`UipirError::DeltaOutOfRange`], or
    /// [`UipirError::EntriesNotCanonical`] — see each variant's doc comment.
    pub fn validate(&self, b: &TranscriptBounds) -> Result<(), UipirError> {
        let modulus: i64 = 1i64 << u64::from(b.plaintext_bits);
        let mut prev: Option<(u32, u32)> = None;
        for (at, e) in self.entries.iter().enumerate() {
            if e.record >= b.num_records {
                return Err(UipirError::RecordIndexOutOfRange {
                    index: e.record,
                    bound: b.num_records,
                });
            }
            if e.cell >= b.record_cells {
                return Err(UipirError::CellIndexOutOfRange {
                    index: e.cell,
                    bound: b.record_cells,
                });
            }
            if e.delta == 0 {
                return Err(UipirError::ZeroDelta {
                    record: e.record,
                    cell: e.cell,
                });
            }
            if i64::from(e.delta).abs() >= modulus {
                return Err(UipirError::DeltaOutOfRange {
                    record: e.record,
                    cell: e.cell,
                    delta: e.delta,
                });
            }
            let key = (e.record, e.cell);
            if let Some(prev_key) = prev
                && key <= prev_key
            {
                return Err(UipirError::EntriesNotCanonical { at });
            }
            prev = Some(key);
        }
        Ok(())
    }

    /// `|trans|·L` bits, the fixed-width accounting of Proposition 4.6
    /// (`L` = [`entry_bits`]). A pure byte-count aid for
    /// `rrpir-bench`'s Table 1 columns — the actual wire size is
    /// [`crate::codec::encode`]'s output, generally smaller.
    pub fn fixed_width_bits(&self, b: &TranscriptBounds) -> u64 {
        self.entries.len() as u64
            * u64::from(entry_bits(b.num_records, b.record_cells, b.plaintext_bits))
    }
}

/// `L = ⌈log2(N̂w)⌉ + ⌈log2(2p−1)⌉` (Proposition 4.6): the number of bits
/// a fixed-width encoding of one transcript entry would need — a record
/// index in `[0,N̂w)` (record and cell folded into one index) plus a
/// signed delta in `(−p,p)`, `2p−1` possible values.
///
/// At the paper's illustrative shape `N̂w=2^30`, `p=2^8`, `L =
/// 30+⌈log2(511)⌉ = 30+9 = 39` (checked by
/// `entry_bits_matches_formula`).
pub fn entry_bits(num_records: u32, record_cells: u32, plaintext_bits: u32) -> u32 {
    let nw = u64::from(num_records) * u64::from(record_cells);
    let two_p_minus_1 = (1u64 << u64::from(plaintext_bits)).saturating_mul(2) - 1;
    (ceil_log2(nw.max(1)) + ceil_log2(two_p_minus_1.max(1))) as u32
}

/// `⌈log2(x)⌉` for `x >= 1`, exact for every `u64`, no float rounding.
fn ceil_log2(x: u64) -> u64 {
    if x <= 1 {
        0
    } else {
        64 - (x - 1).leading_zeros() as u64
    }
}

/// Builds a batch's canonical [`Transcript`] entries from per-cell
/// `(original, latest)` observations, in the order they are first
/// touched — used only by
/// [`crate::server::Server::apply_batch`] (paper §4 `DBMutation`).
///
/// Keyed by `(record, cell)` in a `BTreeMap` so the final iteration order
/// is already the canonical `(record, cell)` order — no separate sort.
pub(crate) struct NetChangeTracker {
    by_cell: BTreeMap<(u32, u32), (i32, u32)>,
}

impl NetChangeTracker {
    /// An empty tracker, ready for one batch.
    pub(crate) fn new() -> Self {
        Self {
            by_cell: BTreeMap::new(),
        }
    }

    /// Record that, within the batch being tracked, cell `(record,cell)`
    /// held `original` immediately before the batch started (only its
    /// first report is kept) and now holds `latest` (every report
    /// overwrites this).
    ///
    /// A cell not yet tracked whose `latest` still equals `original` is
    /// skipped entirely (no entry is created) — the common case of a
    /// `w`-wide update where most cells are unchanged should cost `O(1)`
    /// per cell, not a `BTreeMap` insertion. Once a cell *is* tracked,
    /// every further report is still recorded even when `original ==
    /// latest` for that particular report, because a later op in the
    /// same batch may revert it back to the true original value, which
    /// must still net to zero in [`NetChangeTracker::into_entries`].
    pub(crate) fn touch(&mut self, record: u32, cell: u32, original: u32, latest: u32) {
        let key = (record, cell);
        if original == latest && !self.by_cell.contains_key(&key) {
            return;
        }
        self.by_cell
            .entry(key)
            .or_insert((original as i32, original))
            .1 = latest;
    }

    /// Resolve every touched cell to its net change `γ = latest −
    /// original` over `Z`, dropping cells that telescoped back to zero.
    /// Already sorted strictly by `(record, cell)`.
    pub(crate) fn into_entries(self) -> Vec<CellDelta> {
        self.by_cell
            .into_iter()
            .filter_map(|((record, cell), (original, latest))| {
                let delta = latest as i32 - original;
                (delta != 0).then_some(CellDelta {
                    record,
                    cell,
                    delta,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> TranscriptBounds {
        TranscriptBounds {
            num_records: 16,
            record_cells: 4,
            plaintext_bits: 8,
        }
    }

    /// Paper §4: repeated writes to one cell within a batch telescope to
    /// `final − initial`; a cell touched back to its original value
    /// leaves no entry at all.
    #[test]
    fn net_change_is_final_minus_initial() {
        let mut t = NetChangeTracker::new();
        t.touch(2, 1, 10, 20); // first write: 10 -> 20
        t.touch(2, 1, 10, 15); // second write to the same cell: 20 -> 15
        t.touch(3, 0, 5, 5); // touched but back to the original value
        let entries = t.into_entries();
        assert_eq!(
            entries,
            vec![CellDelta {
                record: 2,
                cell: 1,
                delta: 5, // 15 - 10, not 15 - 20 or two separate entries
            }]
        );
    }

    /// An update that changes only 1 of `w` cells must track exactly that
    /// 1 cell: the other `w-1` untouched cells are never inserted into
    /// the tracker at all (not merely filtered out at the end).
    #[test]
    fn touch_skips_untracked_unchanged_cells() {
        let mut t = NetChangeTracker::new();
        t.touch(0, 0, 5, 5); // unchanged, not yet tracked -> skipped
        t.touch(0, 1, 5, 9); // the one cell that actually changes
        t.touch(0, 2, 5, 5); // unchanged, not yet tracked -> skipped
        t.touch(0, 3, 5, 5); // unchanged, not yet tracked -> skipped
        let entries = t.into_entries();
        assert_eq!(
            entries,
            vec![CellDelta {
                record: 0,
                cell: 1,
                delta: 4,
            }]
        );
    }

    /// Once a cell is tracked (because some earlier op in the batch
    /// actually changed it), a later report that matches *that op's own*
    /// before-value must still be recorded, even when it happens to net
    /// the cell back to its true original value.
    #[test]
    fn touch_still_records_a_later_revert_of_a_tracked_cell() {
        let mut t = NetChangeTracker::new();
        t.touch(0, 0, 10, 20); // first op: 10 -> 20, now tracked
        t.touch(0, 0, 20, 10); // second op: 20 -> 10 (back to the true original)
        assert!(
            t.into_entries().is_empty(),
            "reverting a tracked cell back to its original value within one batch must net to zero"
        );
    }

    /// [`NetChangeTracker::into_entries`] always yields entries sorted
    /// strictly by `(record, cell)`, nonzero, with no repeats — the
    /// canonical order [`Transcript::validate`] checks.
    #[test]
    fn entries_sorted_unique_nonzero() {
        let mut t = NetChangeTracker::new();
        t.touch(5, 2, 1, 2);
        t.touch(1, 0, 9, 9); // cancels to zero, dropped
        t.touch(1, 3, 0, 255);
        t.touch(5, 0, 4, 1);
        let entries = t.into_entries();
        let transcript = Transcript::from_parts(1, entries.clone());
        transcript.validate(&bounds()).expect("must be canonical");
        assert_eq!(entries.len(), 3);
        let keys: Vec<(u32, u32)> = entries.iter().map(|e| (e.record, e.cell)).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(keys, sorted, "must already be canonical order");
        assert!(entries.iter().all(|e| e.delta != 0));
    }

    /// Proposition 4.6's `L`, including the paper's own worked value:
    /// `N̂w = 2^30`, `p = 2^8` gives `L = 39`.
    #[test]
    fn entry_bits_matches_formula() {
        assert_eq!(entry_bits(1 << 15, 1 << 15, 8), 39);
        // Independent re-derivation at a small shape: N̂w=100 (needs 7
        // bits, since 2^6=64<100<=128=2^7), p=2^4 (2p-1=31, needs 5 bits).
        assert_eq!(entry_bits(10, 10, 4), 7 + 5);
        // N̂w is itself an exact power of two (64 = 2^6): ceil(log2) must
        // not over-count by rounding an exact-power boundary up an extra
        // bit. p=2^1=2, so 2p-1=3, needing 2 bits.
        assert_eq!(entry_bits(16, 4, 1), 6 + 2);
    }

    #[test]
    fn validate_rejects_out_of_range_record() {
        let t = Transcript::from_parts(
            1,
            vec![CellDelta {
                record: 16,
                cell: 0,
                delta: 1,
            }],
        );
        assert_eq!(
            t.validate(&bounds()),
            Err(UipirError::RecordIndexOutOfRange {
                index: 16,
                bound: 16
            })
        );
    }

    #[test]
    fn validate_rejects_out_of_range_cell() {
        let t = Transcript::from_parts(
            1,
            vec![CellDelta {
                record: 0,
                cell: 4,
                delta: 1,
            }],
        );
        assert_eq!(
            t.validate(&bounds()),
            Err(UipirError::CellIndexOutOfRange { index: 4, bound: 4 })
        );
    }

    #[test]
    fn validate_rejects_zero_delta() {
        let t = Transcript::from_parts(
            1,
            vec![CellDelta {
                record: 0,
                cell: 0,
                delta: 0,
            }],
        );
        assert_eq!(
            t.validate(&bounds()),
            Err(UipirError::ZeroDelta { record: 0, cell: 0 })
        );
    }

    #[test]
    fn validate_rejects_delta_out_of_range() {
        let t = Transcript::from_parts(
            1,
            vec![CellDelta {
                record: 0,
                cell: 0,
                delta: 256, // p = 2^8 = 256, so |delta| must be < 256
            }],
        );
        assert_eq!(
            t.validate(&bounds()),
            Err(UipirError::DeltaOutOfRange {
                record: 0,
                cell: 0,
                delta: 256
            })
        );
    }

    #[test]
    fn validate_rejects_unsorted_entries() {
        let t = Transcript::from_parts(
            1,
            vec![
                CellDelta {
                    record: 1,
                    cell: 0,
                    delta: 1,
                },
                CellDelta {
                    record: 0,
                    cell: 0,
                    delta: 1,
                },
            ],
        );
        assert_eq!(
            t.validate(&bounds()),
            Err(UipirError::EntriesNotCanonical { at: 1 })
        );
    }

    #[test]
    fn validate_rejects_duplicate_entries() {
        let t = Transcript::from_parts(
            1,
            vec![
                CellDelta {
                    record: 0,
                    cell: 0,
                    delta: 1,
                },
                CellDelta {
                    record: 0,
                    cell: 0,
                    delta: 2,
                },
            ],
        );
        assert_eq!(
            t.validate(&bounds()),
            Err(UipirError::EntriesNotCanonical { at: 1 })
        );
    }

    #[test]
    fn empty_transcript_is_valid() {
        let t = Transcript::from_parts(3, vec![]);
        assert!(t.is_empty());
        assert_eq!(t.len(), 0);
        t.validate(&bounds()).expect("empty transcript is valid");
    }
}
