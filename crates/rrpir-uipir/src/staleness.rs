//! [`Staleness`] — the client's integer difference matrix `F` (paper §4,
//! §4.2 `StalenessUpdate`).
//!
//! # Purpose
//!
//! `F = D_cur − D_{t̄}`, computed over `Z` (Remark 4.2: never reduced mod
//! `p`), where `t̄` is the pin. A client starts with `F = ∅` at its pin
//! and folds in every subsequent [`crate::Transcript`] via
//! [`Staleness::apply`], so `F[j][κ]` always holds the exact net change of
//! cell `(j,κ)` since the pin. [`Rewind`](crate::rewind::rewind) reads `F` to move
//! an answer back to the pin; [`Replay`](crate::replay::replay) reads `F[i]` to
//! move a recovered record forward to the current version.
//!
//! # Design / architecture
//!
//! Grouped by record (`HashMap<u32, Vec<(u32, i32)>>`), each record's
//! cells kept sorted by `κ` — a Replay only ever needs one record's
//! slice ([`Staleness::record`]), and a Rewind only ever needs the
//! nonzero entries, so there is no reason to flatten `F` into one large
//! sparse structure. `support` (`|supp F|`, Proposition 4.6's `c`) is
//! maintained incrementally rather than recomputed, since it is public
//! and read on every query by the pin policy
//! ([`crate::policy::PublicStaleness`]).
//!
//! [`Staleness::apply`] validates a whole transcript — both structurally
//! ([`crate::Transcript::validate`]) and against the *resulting* per-cell
//! sums staying in `(−p,p)` — before writing any entry, so a rejected
//! transcript leaves `F` completely unchanged (ONR-005: the transcript
//! crossed a trust boundary, whether it arrived over the wire via
//! [`crate::codec::decode`] or was handed in directly).
//!
//! # Complexity
//!
//! [`Staleness::apply`]: `O(|trans|)` amortised (hash lookup per entry,
//! binary search within one record's small cell list).
//! [`Staleness::record`]/[`Staleness::support`]: `O(1)`.
//! [`Staleness::to_cell_deltas`]: `O(|supp F|\log|supp F|)` (one sort, for
//! [`crate::client::Client::move_pin_by_patch`]'s
//! [`rrpir_lwe::patch_hint`] call, which groups by row itself and does
//! not need its input pre-sorted, but a deterministic, canonical output
//! makes this method's result reproducible for tests and CSVs).
//!
//! # Related files
//!
//! - [`crate::transcript`] — the `Transcript` being folded in.
//! - [`crate::rewind::rewind`], [`crate::replay::replay`] — the two readers of `F`.
//! - [`crate::client`] — owns the client's live `Staleness` and resets it
//!   on a pin move.

use crate::error::UipirError;
use crate::transcript::{Transcript, TranscriptBounds};
use rrpir_lwe::CellDelta;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

/// The integer staleness matrix `F` (paper §4): the exact net change,
/// over `Z`, of every cell since the client's pin.
#[derive(Clone, Debug, Default)]
pub struct Staleness {
    by_record: HashMap<u32, Vec<(u32, i32)>>,
    support: usize,
}

impl Staleness {
    /// `F = ∅` — a client's staleness at its own pin.
    pub fn new() -> Self {
        Self::default()
    }

    /// `|supp F|`, the number of nonzero `(record, cell)` entries —
    /// Proposition 4.6's `c`. Public: this is exactly what the pin
    /// policy (`§8.2`) is allowed to see (never a per-record count,
    /// which would leak which record a query touched).
    pub fn support(&self) -> usize {
        self.support
    }

    /// `F[i]`, record `i`'s nonzero `(cell, γ)` entries, sorted by cell,
    /// or `None` if record `i` has not changed since the pin.
    pub fn record(&self, i: u32) -> Option<&[(u32, i32)]> {
        self.by_record.get(&i).map(Vec::as_slice)
    }

    /// Every record with a nonzero entry, each paired with its sorted
    /// `(cell, γ)` slice. Iteration order is unspecified (hash-map
    /// order); [`Staleness::to_cell_deltas`] gives a canonical order.
    pub fn records(&self) -> impl Iterator<Item = (u32, &[(u32, i32)])> + '_ {
        self.by_record.iter().map(|(&r, v)| (r, v.as_slice()))
    }

    /// `F == ∅` (no cell has changed since the pin — `support() == 0`).
    pub fn is_empty(&self) -> bool {
        self.support == 0
    }

    /// Reset to `F = ∅` — used by a pin move
    /// ([`crate::client::Client::move_pin_by_patch`]/`move_pin_by_download`),
    /// after which the new pin describes the current database exactly.
    pub fn clear(&mut self) {
        self.by_record.clear();
        self.support = 0;
    }

    /// Flatten `F` into [`CellDelta`]s, sorted by `(record, cell)` —
    /// the form [`rrpir_lwe::patch_hint`] and
    /// [`rrpir_lwe::repair_prepared`] consume.
    pub fn to_cell_deltas(&self) -> Vec<CellDelta> {
        let mut out: Vec<CellDelta> = self
            .by_record
            .iter()
            .flat_map(|(&record, cells)| {
                cells.iter().map(move |&(cell, delta)| CellDelta {
                    record,
                    cell,
                    delta,
                })
            })
            .collect();
        out.sort_unstable_by_key(|e| (e.record, e.cell));
        out
    }

    /// Current `F[record][cell]`, or `0` if absent.
    fn get(&self, record: u32, cell: u32) -> i32 {
        self.by_record
            .get(&record)
            .and_then(|v| {
                v.binary_search_by_key(&cell, |&(c, _)| c)
                    .ok()
                    .map(|idx| v[idx].1)
            })
            .unwrap_or(0)
    }

    /// Write `F[record][cell] = value`, maintaining sortedness within the
    /// record and `support`. `value == 0` removes the entry (dropping the
    /// record key too once its last cell is gone).
    fn set(&mut self, record: u32, cell: u32, value: i32) {
        match self.by_record.entry(record) {
            Entry::Occupied(mut occ) => {
                let cells = occ.get_mut();
                match cells.binary_search_by_key(&cell, |&(c, _)| c) {
                    Ok(idx) => {
                        if value == 0 {
                            cells.remove(idx);
                            self.support -= 1;
                            if cells.is_empty() {
                                occ.remove();
                            }
                        } else {
                            cells[idx].1 = value;
                        }
                    }
                    Err(idx) => {
                        if value != 0 {
                            cells.insert(idx, (cell, value));
                            self.support += 1;
                        }
                    }
                }
            }
            Entry::Vacant(vac) => {
                if value != 0 {
                    vac.insert(vec![(cell, value)]);
                    self.support += 1;
                }
            }
        }
    }

    /// `StalenessUpdate(F, trans)` (paper §4): fold every entry of `t`
    /// into `F` over `Z`, `F[j][κ] += γ`.
    ///
    /// Validates `t` against `b` ([`Transcript::validate`]) and checks
    /// every *resulting* sum stays in `(−p,p)` (Remark 4.2's invariant:
    /// `F` is always `D_k − D_{t̄}`, whose entries live in `(−p,p)` since
    /// both databases have cells in `[0,p)`) before writing anything, so
    /// a malformed or inconsistent transcript leaves `F` unchanged.
    ///
    /// # Errors
    ///
    /// Any [`Transcript::validate`] error, or
    /// [`UipirError::StalenessOutOfRange`] if applying an otherwise-valid
    /// entry would leave `(−p,p)`.
    pub fn apply(&mut self, t: &Transcript, b: &TranscriptBounds) -> Result<(), UipirError> {
        t.validate(b)?;
        let modulus: i64 = 1i64 << u64::from(b.plaintext_bits);

        // Pass 1: compute every resulting sum and check it stays in
        // range, without writing anything yet (atomicity, ONR-005).
        let mut updates = Vec::with_capacity(t.entries().len());
        for e in t.entries() {
            let current = self.get(e.record, e.cell);
            let sum = current
                .checked_add(e.delta)
                .filter(|s| i64::from(*s).abs() < modulus)
                .ok_or(UipirError::StalenessOutOfRange {
                    record: e.record,
                    cell: e.cell,
                })?;
            updates.push((e.record, e.cell, sum));
        }

        // Pass 2: commit. Cannot fail.
        for (record, cell, sum) in updates {
            self.set(record, cell, sum);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn bounds() -> TranscriptBounds {
        TranscriptBounds {
            num_records: 8,
            record_cells: 4,
            plaintext_bits: 8,
        }
    }

    fn entry(record: u32, cell: u32, delta: i32) -> CellDelta {
        CellDelta {
            record,
            cell,
            delta,
        }
    }

    #[test]
    fn new_is_empty() {
        let f = Staleness::new();
        assert!(f.is_empty());
        assert_eq!(f.support(), 0);
        assert_eq!(f.record(0), None);
    }

    #[test]
    fn apply_accumulates_and_drops_zeroed_entries() {
        let mut f = Staleness::new();
        f.apply(
            &Transcript::from_parts(1, vec![entry(2, 1, 10), entry(2, 3, -5)]),
            &bounds(),
        )
        .unwrap();
        assert_eq!(f.support(), 2);
        assert_eq!(f.record(2), Some([(1, 10), (3, -5)].as_slice()));

        // A second batch cancels cell (2,1) back to zero (dropped) and
        // shifts (2,3) further (stays nonzero).
        f.apply(
            &Transcript::from_parts(2, vec![entry(2, 1, -10), entry(2, 3, 3)]),
            &bounds(),
        )
        .unwrap();
        assert_eq!(f.support(), 1);
        assert_eq!(f.record(2), Some([(3, -2)].as_slice()));
    }

    /// ONR-005: an invalid transcript (here, a duplicate/out-of-order
    /// entry) leaves `F` completely unchanged.
    #[test]
    fn rejects_invalid_transcript_atomically() {
        let mut f = Staleness::new();
        f.apply(&Transcript::from_parts(1, vec![entry(0, 0, 1)]), &bounds())
            .unwrap();
        let before = f.to_cell_deltas();

        let bad = Transcript::from_parts(
            2,
            vec![
                entry(1, 0, 5),
                entry(1, 0, 5), // duplicate -> not canonical
            ],
        );
        assert!(f.apply(&bad, &bounds()).is_err());
        assert_eq!(f.to_cell_deltas(), before, "F must be unchanged on error");
    }

    /// A transcript that is individually canonical can still be rejected
    /// if folding it would push a cell's *running* sum outside `(−p,p)`
    /// — and, again, `F` is left untouched.
    #[test]
    fn rejects_transcript_that_would_overflow_running_sum() {
        let mut f = Staleness::new();
        // p = 2^8 = 256; push (0,0) to 200 first.
        f.apply(
            &Transcript::from_parts(1, vec![entry(0, 0, 200)]),
            &bounds(),
        )
        .unwrap();
        let before = f.to_cell_deltas();

        // +100 would make the running sum 300, outside (-256,256).
        let bad = Transcript::from_parts(2, vec![entry(0, 0, 100)]);
        assert_eq!(
            f.apply(&bad, &bounds()),
            Err(UipirError::StalenessOutOfRange { record: 0, cell: 0 })
        );
        assert_eq!(f.to_cell_deltas(), before);
    }

    proptest! {
        /// Remark 4.2 / Proposition 4.6: folding a sequence of batches
        /// (each individually valid, keeping every running sum in
        /// (-p,p)) leaves `F` exactly equal to the total signed change
        /// per cell, `support()` exactly the number of cells with a
        /// nonzero total, and every entry strictly inside `(-p,p)`.
        #[test]
        fn accumulates_integer_difference(
            batches in prop::collection::vec(
                prop::collection::vec((0u32..4, 0u32..3, -50i32..=50), 0..4),
                0..12,
            )
        ) {
            let b = TranscriptBounds { num_records: 4, record_cells: 3, plaintext_bits: 8 }; // p=256
            let mut model: std::collections::HashMap<(u32,u32), i64> = std::collections::HashMap::new();
            let mut f = Staleness::new();
            let mut version = 0u32;

            for batch in batches {
                // Build a canonical transcript from this batch's raw
                // (record,cell,delta) triples: net per cell, drop zeros,
                // sort — mirroring what DBMutation itself would produce.
                let mut net: std::collections::BTreeMap<(u32,u32), i64> = std::collections::BTreeMap::new();
                for (r, c, d) in &batch {
                    *net.entry((*r,*c)).or_insert(0) += i64::from(*d);
                }
                let entries: Vec<CellDelta> = net.into_iter()
                    .filter(|&(_, d)| d != 0 && d.abs() < 256)
                    .map(|((r,c), d)| CellDelta{record:r, cell:c, delta: d as i32})
                    .collect();

                // Only apply if doing so keeps every running sum in
                // range (a real DBMutation output always would, since
                // it is D_k - D_pin with both sides in [0,p); here we
                // just skip batches that would violate the model's own
                // invariant, to isolate this test to StalenessUpdate).
                let mut would_overflow = false;
                for e in &entries {
                    let sum = model.get(&(e.record, e.cell)).copied().unwrap_or(0) + i64::from(e.delta);
                    if sum.abs() >= 256 { would_overflow = true; break; }
                }
                if would_overflow || entries.is_empty() {
                    continue;
                }

                version += 1;
                let t = Transcript::from_parts(version, entries.clone());
                f.apply(&t, &b).expect("constructed to stay in range");
                for e in &entries {
                    *model.entry((e.record, e.cell)).or_insert(0) += i64::from(e.delta);
                }
            }

            model.retain(|_, &mut v| v != 0);
            prop_assert_eq!(f.support(), model.len());
            for (&(r, c), &want) in &model {
                prop_assert!(want.abs() < 256);
                let got = f.record(r).and_then(|cells| cells.iter().find(|&&(cell, _)| cell == c)).map(|&(_, d)| i64::from(d));
                prop_assert_eq!(got, Some(want));
            }
            for (r, cells) in f.records() {
                for &(c, d) in cells {
                    prop_assert_eq!(model.get(&(r, c)).copied(), Some(i64::from(d)));
                }
            }
        }
    }
}
