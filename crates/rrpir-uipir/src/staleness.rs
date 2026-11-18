//! [`Staleness`] — the client's integer difference matrix `F` (paper §4,
//! §4.2 `StalenessUpdate`; N1 R1 for the generalisation to settled cells).
//!
//! # Purpose
//!
//! `F = D_cur − D̄`, computed over `Z` (Remark 4.2: never reduced mod `p`),
//! where `D̄` is the *pinned database*, the database the client's hint
//! describes. With whole-state settles only, `D̄ = D_{t̄}` is one version,
//! the pin `t̄`; after a partial settle ([`Staleness::settle`]) each cell of
//! `D̄` holds its value at the version of its own last settle. A client
//! starts with `F = ∅` and folds in every subsequent
//! [`crate::Transcript`] via [`Staleness::apply`], so `F[j][κ]` always holds
//! the exact net change of cell `(j,κ)` since that cell was last settled.
//! [`Rewind`](crate::rewind::rewind) reads `F` to move an answer back to
//! `D̄`; [`Replay`](crate::replay::replay) reads `F[i]` to move a recovered
//! record forward to the current version.
//!
//! # Design / architecture
//!
//! Grouped by record (`HashMap<u32, Vec<(u32, i32)>>`), each record's
//! cells kept sorted by `κ` — a Replay only ever needs one record's
//! slice ([`Staleness::record`]), and a Rewind only ever needs the
//! nonzero entries, so there is no reason to flatten `F` into one large
//! sparse structure. The records are further split into `ℓ` *residue
//! classes* (`record mod ℓ`, [`Staleness::with_residue_classes`]): a
//! restricted Rewind for index `i` reads exactly the records `j ≡ i (mod
//! ℓ)` (their columns are `cols(i)`), so with one map per class it visits
//! only those, `O(|supp F ∩ cols(i)|)` instead of a walk over every record
//! of `F`. A `Staleness` built with [`Staleness::new`] has one class and
//! still answers every query correctly (a restricted read then filters).
//! `support` (`|supp F|`, Proposition 4.6's `c`) is maintained
//! incrementally rather than recomputed, since it is public and read on
//! every query by the pin policy ([`crate::policy::PublicStaleness`]).
//!
//! [`Staleness::apply`] validates a whole transcript — both structurally
//! ([`crate::Transcript::validate`]) and against the *resulting* per-cell
//! sums staying in `(−p,p)` — before writing any entry, so a rejected
//! transcript leaves `F` completely unchanged (ONR-005: the transcript
//! crossed a trust boundary, whether it arrived over the wire via
//! [`crate::codec::decode`] or was handed in directly).
//! [`Staleness::apply_observed`] does the same and reports which cells
//! entered or left the support, which is what the per-cell settle rule's
//! bookkeeping ([`crate::settle`]) is driven by.
//!
//! [`Staleness::settle`] removes a set of cells and returns their deltas:
//! the caller adds them into its hint (`H[:,x] += γ·A[:,r]`) and `F` then
//! describes `D_cur − D̄'` for the new baseline `D̄'`.
//!
//! # Complexity
//!
//! [`Staleness::apply`]: `O(|trans|)` amortised (hash lookup per entry,
//! binary search within one record's small cell list).
//! [`Staleness::record`]/[`Staleness::support`]: `O(1)`.
//! [`Staleness::settle`]: `O(k·w)` for `k` cells (a sorted-vector removal
//! per cell). [`Staleness::records_with_residue`]: `O(1)` to start, then
//! linear in the records of that class only (when the class count matches).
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
//! - [`crate::client`] — owns the client's live `Staleness`; shrinks it by
//!   settling cells and resets it on a whole-state move.
//! - [`crate::settle`] — the per-cell break-even rule, driven by the
//!   transitions [`Staleness::apply_observed`] reports.

use crate::error::UipirError;
use crate::transcript::{Transcript, TranscriptBounds};
use rrpir_lwe::CellDelta;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

/// One cell `(j, κ)` of `F`: a record and a cell within it. What a settle
/// names; carries no value (the value is whatever `F` holds).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CellId {
    /// The record, `j`.
    pub record: u32,
    /// The cell within the record, `κ`.
    pub cell: u32,
}

/// How a cell's membership of `supp F` changed during one
/// [`Staleness::apply_observed`] call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    /// The cell was zero in `F` and is now nonzero (it became stale).
    Entered,
    /// The cell was nonzero in `F` and is now zero (its net change
    /// cancelled; it is clean again).
    Left,
}

/// The integer staleness matrix `F` (paper §4): the exact net change,
/// over `Z`, of every cell since the cell was last settled (since the
/// client's pin, while only whole-state settles have happened).
#[derive(Clone, Debug)]
pub struct Staleness {
    /// `by_class[j mod ℓ][j]` = record `j`'s nonzero `(κ, γ)`, sorted by `κ`.
    by_class: Vec<HashMap<u32, Vec<(u32, i32)>>>,
    support: usize,
}

impl Default for Staleness {
    fn default() -> Self {
        Self::new()
    }
}

impl Staleness {
    /// `F = ∅` with a single residue class — correct for any layout, with
    /// restricted reads filtering instead of indexing. A client uses
    /// [`Staleness::with_residue_classes`] with its layout's `ℓ`.
    pub fn new() -> Self {
        Self::with_residue_classes(1)
    }

    /// `F = ∅` indexed by `record mod ell` (`ell = 0` is treated as `1`).
    /// Pass the layout's records-per-row `ℓ`
    /// ([`rrpir_lwe::Layout::records_per_row`]) so that
    /// [`Staleness::records_with_residue`] (and hence
    /// [`crate::rewind::rewind_restricted`]) touches only the class it needs.
    pub fn with_residue_classes(ell: u32) -> Self {
        let ell = ell.max(1) as usize;
        Self {
            by_class: vec![HashMap::new(); ell],
            support: 0,
        }
    }

    /// The number of residue classes `F` is indexed by (`ℓ`, or `1`).
    pub fn residue_classes(&self) -> u32 {
        // Constructed from a `u32`, so this cannot truncate.
        self.by_class.len() as u32
    }

    fn class_of(&self, record: u32) -> usize {
        (record as usize) % self.by_class.len()
    }

    /// `|supp F|`, the number of nonzero `(record, cell)` entries —
    /// Proposition 4.6's `c`. Public: this is exactly what the pin
    /// policy (`§8.2`) is allowed to see (never a per-record count,
    /// which would leak which record a query touched).
    pub fn support(&self) -> usize {
        self.support
    }

    /// `F[i]`, record `i`'s nonzero `(cell, γ)` entries, sorted by cell,
    /// or `None` if record `i` has not changed since it was last settled.
    pub fn record(&self, i: u32) -> Option<&[(u32, i32)]> {
        self.by_class[self.class_of(i)].get(&i).map(Vec::as_slice)
    }

    /// Every record with a nonzero entry, each paired with its sorted
    /// `(cell, γ)` slice. Iteration order is unspecified (hash-map
    /// order); [`Staleness::to_cell_deltas`] gives a canonical order.
    pub fn records(&self) -> impl Iterator<Item = (u32, &[(u32, i32)])> + '_ {
        self.by_class
            .iter()
            .flat_map(|m| m.iter().map(|(&r, v)| (r, v.as_slice())))
    }

    /// The records `j ≡ residue (mod ell)` with a nonzero entry — exactly
    /// the part of `F` a restricted Rewind for an index `≡ residue` reads
    /// (`ell` is the layout's `ℓ`). When `ell` equals this `F`'s class
    /// count only that one class is visited; otherwise every record is
    /// visited and filtered. Same items either way, order unspecified.
    pub fn records_with_residue(
        &self,
        ell: u32,
        residue: u32,
    ) -> impl Iterator<Item = (u32, &[(u32, i32)])> + '_ {
        let ell = ell.max(1);
        let classes: &[HashMap<u32, Vec<(u32, i32)>>] = if ell == self.residue_classes() {
            let at = (residue % ell) as usize;
            &self.by_class[at..at + 1]
        } else {
            &self.by_class
        };
        classes
            .iter()
            .flat_map(|m| m.iter())
            .filter(move |(r, _)| **r % ell == residue)
            .map(|(&r, v)| (r, v.as_slice()))
    }

    /// `F == ∅` (nothing is stale — `support() == 0`).
    pub fn is_empty(&self) -> bool {
        self.support == 0
    }

    /// Reset to `F = ∅` — used by a whole-state move
    /// ([`crate::client::Client::move_pin_by_patch`]/`move_pin_by_download`),
    /// after which the hint describes the current database exactly.
    pub fn clear(&mut self) {
        for class in &mut self.by_class {
            class.clear();
        }
        self.support = 0;
    }

    /// Flatten `F` into [`CellDelta`]s, sorted by `(record, cell)` —
    /// the form [`rrpir_lwe::patch_hint`] and
    /// [`rrpir_lwe::repair_prepared`] consume.
    pub fn to_cell_deltas(&self) -> Vec<CellDelta> {
        let mut out: Vec<CellDelta> = self
            .records()
            .flat_map(|(record, cells)| {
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

    /// Settle `cells`: remove each from `F` and return the removed entries
    /// as [`CellDelta`]s (in the order the cells were first named). The
    /// caller adds them into its hint, `H[:,x] += γ·A[:,r]`, which keeps
    /// `H = A·(D_cur − F)`; `support` stays exact.
    ///
    /// Cells that are not in `F` (never changed, already settled, or named
    /// twice) are skipped silently — settling is idempotent — and so is
    /// any cell outside the layout, which cannot be in `F`.
    pub fn settle(&mut self, cells: &[CellId]) -> Vec<CellDelta> {
        let mut out = Vec::with_capacity(cells.len());
        for c in cells {
            let delta = self.get(c.record, c.cell);
            if delta != 0 {
                self.set(c.record, c.cell, 0);
                out.push(CellDelta {
                    record: c.record,
                    cell: c.cell,
                    delta,
                });
            }
        }
        out
    }

    /// Put back entries a [`Staleness::settle`] removed (the client's
    /// undo when folding them into the hint fails).
    pub(crate) fn reinsert(&mut self, deltas: &[CellDelta]) {
        for d in deltas {
            self.set(d.record, d.cell, d.delta);
        }
    }

    /// Is `F[record][cell]` nonzero (is the cell in `supp F`)?
    pub(crate) fn is_stale(&self, c: CellId) -> bool {
        self.get(c.record, c.cell) != 0
    }

    /// Current `F[record][cell]`, or `0` if absent.
    fn get(&self, record: u32, cell: u32) -> i32 {
        self.by_class[self.class_of(record)]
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
    /// record key too once its last cell is gone). Returns how the cell's
    /// membership of the support changed, if it did.
    fn set(&mut self, record: u32, cell: u32, value: i32) -> Option<Transition> {
        let class = self.class_of(record);
        match self.by_class[class].entry(record) {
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
                            Some(Transition::Left)
                        } else {
                            cells[idx].1 = value;
                            None
                        }
                    }
                    Err(idx) => {
                        if value != 0 {
                            cells.insert(idx, (cell, value));
                            self.support += 1;
                            Some(Transition::Entered)
                        } else {
                            None
                        }
                    }
                }
            }
            Entry::Vacant(vac) => {
                if value != 0 {
                    vac.insert(vec![(cell, value)]);
                    self.support += 1;
                    Some(Transition::Entered)
                } else {
                    None
                }
            }
        }
    }

    /// `StalenessUpdate(F, trans)` (paper §4): fold every entry of `t`
    /// into `F` over `Z`, `F[j][κ] += γ`.
    ///
    /// Validates `t` against `b` ([`Transcript::validate`]) and checks
    /// every *resulting* sum stays in `(−p,p)` (Remark 4.2's invariant:
    /// `F` is always `D_k − D̄`, whose entries live in `(−p,p)` since
    /// both databases have cells in `[0,p)`) before writing anything, so
    /// a malformed or inconsistent transcript leaves `F` unchanged.
    ///
    /// # Errors
    ///
    /// Any [`Transcript::validate`] error, or
    /// [`UipirError::StalenessOutOfRange`] if applying an otherwise-valid
    /// entry would leave `(−p,p)`.
    pub fn apply(&mut self, t: &Transcript, b: &TranscriptBounds) -> Result<(), UipirError> {
        self.apply_observed(t, b, |_, _| {})
    }

    /// [`Staleness::apply`], additionally calling `observe(cell,
    /// transition)` after the (atomic) commit for every cell that entered
    /// or left the support, in transcript order. A cell that merely
    /// changed value while staying nonzero is not reported.
    ///
    /// # Errors
    ///
    /// As [`Staleness::apply`]; `observe` is never called on error.
    pub fn apply_observed(
        &mut self,
        t: &Transcript,
        b: &TranscriptBounds,
        mut observe: impl FnMut(CellId, Transition),
    ) -> Result<(), UipirError> {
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
            if let Some(transition) = self.set(record, cell, sum) {
                observe(CellId { record, cell }, transition);
            }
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

    /// `settle` removes exactly the named cells that are in `F`, returns
    /// their deltas, keeps `support` exact and the rest untouched; unknown
    /// and repeated cells are skipped.
    #[test]
    fn settle_removes_named_cells_and_returns_their_deltas() {
        let mut f = Staleness::with_residue_classes(2);
        f.apply(
            &Transcript::from_parts(
                1,
                vec![
                    entry(0, 1, 4),
                    entry(2, 0, -3),
                    entry(2, 2, 9),
                    entry(5, 1, 1),
                ],
            ),
            &bounds(),
        )
        .unwrap();
        assert_eq!(f.support(), 4);
        let cells = [
            CellId { record: 2, cell: 0 },
            CellId { record: 7, cell: 3 }, // not in F
            CellId { record: 2, cell: 0 }, // twice
            CellId { record: 5, cell: 1 },
        ];
        let removed = f.settle(&cells);
        assert_eq!(removed, vec![entry(2, 0, -3), entry(5, 1, 1)]);
        assert_eq!(f.support(), 2);
        assert_eq!(f.record(2), Some([(2, 9)].as_slice()));
        assert_eq!(
            f.record(5),
            None,
            "the record key is dropped with its last cell"
        );
        assert_eq!(f.record(0), Some([(1, 4)].as_slice()));
        assert!(f.settle(&cells).is_empty(), "settling is idempotent");
    }

    /// `apply_observed` reports exactly the cells that enter or leave the
    /// support, not those that merely change value, and nothing on error.
    #[test]
    fn apply_observed_reports_entries_and_exits_only() {
        let mut f = Staleness::new();
        let mut seen = Vec::new();
        f.apply_observed(
            &Transcript::from_parts(1, vec![entry(1, 0, 5), entry(1, 1, 6)]),
            &bounds(),
            |c, t| seen.push((c, t)),
        )
        .unwrap();
        assert_eq!(
            seen,
            vec![
                (CellId { record: 1, cell: 0 }, Transition::Entered),
                (CellId { record: 1, cell: 1 }, Transition::Entered)
            ]
        );
        seen.clear();
        f.apply_observed(
            &Transcript::from_parts(2, vec![entry(1, 0, 1), entry(1, 1, -6)]),
            &bounds(),
            |c, t| seen.push((c, t)),
        )
        .unwrap();
        assert_eq!(
            seen,
            vec![(CellId { record: 1, cell: 1 }, Transition::Left)]
        );

        seen.clear();
        let bad = Transcript::from_parts(3, vec![entry(1, 0, 255), entry(2, 0, 1)]);
        assert!(
            f.apply_observed(&bad, &bounds(), |c, t| seen.push((c, t)))
                .is_err()
        );
        assert!(seen.is_empty());
    }

    /// The class-indexed read returns exactly the records of the residue,
    /// whether or not `ell` matches the class count `F` was built with.
    #[test]
    fn records_with_residue_matches_a_filter_over_every_record() {
        for classes in [1u32, 2, 3, 5] {
            let mut f = Staleness::with_residue_classes(classes);
            let entries: Vec<CellDelta> = (0..8u32)
                .flat_map(|r| (0..3u32).map(move |c| entry(r, c, (r * 3 + c + 1) as i32)))
                .collect();
            f.apply(&Transcript::from_parts(1, entries), &bounds())
                .unwrap();
            for ell in [1u32, 2, 3, 4] {
                for residue in 0..ell {
                    let mut got: Vec<(u32, Vec<(u32, i32)>)> = f
                        .records_with_residue(ell, residue)
                        .map(|(r, v)| (r, v.to_vec()))
                        .collect();
                    got.sort();
                    let mut want: Vec<(u32, Vec<(u32, i32)>)> = f
                        .records()
                        .filter(|(r, _)| r % ell == residue)
                        .map(|(r, v)| (r, v.to_vec()))
                        .collect();
                    want.sort();
                    assert_eq!(got, want, "classes={classes} ell={ell} residue={residue}");
                }
            }
        }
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
