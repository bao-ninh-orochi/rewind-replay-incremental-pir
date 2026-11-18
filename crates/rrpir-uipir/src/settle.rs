//! The per-cell break-even rule `BE(θ)` (N1 R2) and the exact op counts of a
//! finishing step that applies it.
//!
//! # Purpose
//!
//! A client that rewinds on its own may settle stale cells one at a time
//! ([`crate::Client::settle_cells`]). Each stale cell costs one multiply-add
//! of *rent* every time a `Rewind` touches it and `n` multiply-adds to
//! *buy* (settle). `BE(θ)` is the ski-rental rule applied per cell: every
//! stale cell counts the Rewinds that touched it since it became stale, and
//! when a query would touch it for the `θ`-th time the client settles it
//! first (so a cell is rented `θ − 1` times, then bought). With `θ = ⌈b/r⌉`
//! (`n` in multiply-adds) its rent-plus-settle cost is at most `2 − 1/θ`
//! times the best offline schedule on every sequence (N1 R2, Theorem).
//! [`SettleRule`] selects it on a client; [`FinishCounts`] reports what a
//! finishing step actually paid.
//!
//! # Statement
//!
//! - A change to an already stale cell does not reset its count.
//! - A cell whose `F` entry returns to zero leaves `F`; if it changes again
//!   it starts afresh (count `0`).
//! - `θ = 1` settles a cell on its first touch; `θ = ` [`THETA_NEVER`]
//!   (`u64::MAX`) never settles (a count cannot reach it); `θ = 0` behaves
//!   as `1`.
//!
//! # Design / architecture
//!
//! Two touch models, because a Rewind touches different cells:
//!
//! - [`TouchModel::Full`]: the client runs the *full* [`crate::rewind::rewind`];
//!   every stale cell is touched by every query. All cells share one group
//!   with one query counter, and a cell's count is `queries − snap`, where
//!   `snap` is the counter when the cell became stale. Arrival order is
//!   snap order, so one FIFO queue suffices and nothing is incremented per
//!   cell.
//! - [`TouchModel::Restricted`]: the client runs
//!   [`crate::rewind::rewind_restricted`]; a query for index `i` touches
//!   only the stale cells of residue class `i mod ℓ` (the cells in
//!   `cols(i)`). One touch counter and one arrival-ordered queue *per class*,
//!   the same `snap` trick per class, and [`crate::Staleness`] indexes `F`
//!   by the same classes, so the restricted Rewind itself costs
//!   `O(|F ∩ cols(i)|)`.
//!
//! A queue entry is `(record, cell, snap)`; a side map holds each live
//! cell's current `snap`, and an entry whose map value differs (the cell
//! was settled, or left `F` and re-entered) is a tombstone, skipped when it
//! reaches the front. Tombstones are compacted away when a queue holds more
//! than twice its live cells, so memory stays `O(|F|)` even for `θ = ∞`.
//! Settle candidates are exactly the front entries whose count has reached
//! `θ − 1`, popped in arrival order.
//!
//! **Privacy.** In the restricted model the counters depend on which
//! indices were queried. They are client-local state: never sent, never
//! given to a [`crate::PinPolicy`] ([`crate::PublicStaleness`] carries only
//! `|supp F|`, `n` and batches since the last whole-state event), and
//! [`crate::Client::public_staleness`] does not change when a rule settles
//! cells. The hint changes only by a settle or a pin move; which cells a
//! rule settled is visible only to the client. The full model's behaviour
//! depends only on the public `|supp F|` and the client's own query count,
//! which is the model to use when the client's latency is observable (the
//! restricted Rewind's time depends on how many stale cells lie in
//! `cols(i)`).
//!
//! # Complexity
//!
//! Observing a transcript: `O(1)` per cell that enters or leaves `F`.
//! Deciding what to settle for one query: amortised `O(1)` per settled or
//! skipped cell, plus `O(1)` for the first non-due cell. A touch is `O(1)`.
//!
//! # Related files
//!
//! - [`crate::client`] — `set_settle_rule`, `finish_counted`.
//! - [`crate::staleness`] — [`crate::Staleness::apply_observed`] feeds the
//!   enter/leave events.

use crate::staleness::{CellId, Staleness, Transition};
use std::collections::{HashMap, HashSet, VecDeque};

/// `θ = ∞`: never settle (a touch count cannot reach it).
pub const THETA_NEVER: u64 = u64::MAX;

/// Which cells a client-side Rewind touches (and so which the rule rents).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchModel {
    /// Every stale cell is touched by every query: the client runs the
    /// full `Rewind`, whose cost depends only on the public `|supp F|`.
    Full,
    /// Only the stale cells of the queried record's residue class (the
    /// cells in `cols(i)`) are touched: the client runs the restricted
    /// `Rewind`. Counters depend on the queried indices (client-local).
    Restricted,
}

/// A per-cell break-even rule `BE(θ)`; see the module docs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettleRule {
    /// The threshold `θ`: a stale cell is settled when a query would touch
    /// it for the `θ`-th time. `θ = ⌈b/r⌉`; in multiply-adds `θ = n`.
    pub theta: u64,
    /// Which cells a query touches.
    pub touch: TouchModel,
}

impl SettleRule {
    /// `BE(θ)` with an explicit threshold.
    pub fn new(theta: u64, touch: TouchModel) -> Self {
        Self { theta, touch }
    }

    /// `BE(n)`: the threshold in multiply-adds (`r = 1`, `b = n`), the
    /// default for a client that counts operations rather than time. For a
    /// time-calibrated threshold pass `⌈patch_ns / rewind_ns⌉` to
    /// [`SettleRule::new`].
    pub fn default_for(lwe_dim: u32, touch: TouchModel) -> Self {
        Self::new(u64::from(lwe_dim), touch)
    }

    /// The rule that never settles (`θ = ∞`).
    pub fn never(touch: TouchModel) -> Self {
        Self::new(THETA_NEVER, touch)
    }

    /// A count of `c` earlier touches makes the next one the `(c+1)`-th;
    /// the cell is due once `c + 1 ≥ θ`, i.e. `c ≥ θ − 1` (`θ = 0` as `1`).
    fn due_after(&self) -> u64 {
        self.theta.max(1) - 1
    }
}

/// What one counted finishing step paid, in multiply-adds and cells
/// ([`crate::Client::finish_counted`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinishCounts {
    /// Multiply-adds of the `Rewind` (rent): the stale cells it touched,
    /// after the rule's settles.
    pub rewind_madds: usize,
    /// Cells the rule settled before the `Rewind`.
    pub settled_cells: usize,
    /// Multiply-adds of those settles: `n` per cell for the patch plus one
    /// repair per (queued prepared pair, cell), plus one per cell for the
    /// query in hand when it is a precomputed one.
    pub settle_madds: usize,
}

impl FinishCounts {
    /// `rewind_madds + settle_madds`, saturating: the rent-plus-settle cost.
    pub fn total_madds(&self) -> usize {
        self.rewind_madds.saturating_add(self.settle_madds)
    }
}

/// A finished (decoded) query and what it cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    /// `D_now[i]`.
    pub record: Vec<u32>,
    /// The exact operation counts of this step.
    pub counts: FinishCounts,
}

/// The per-cell bookkeeping behind a [`SettleRule`]; see the module docs.
#[derive(Clone, Debug)]
pub(crate) struct SettleTracker {
    rule: SettleRule,
    ell: u32,
    /// Touches so far, per group (`Full`: one group; `Restricted`: `ℓ`).
    touches: Vec<u64>,
    /// Arrival-ordered `(record, cell, snap)` per group.
    queues: Vec<VecDeque<(u32, u32, u64)>>,
    /// Each live stale cell's current `snap`.
    snaps: HashMap<(u32, u32), u64>,
    /// Live cells per group.
    live: Vec<usize>,
}

impl SettleTracker {
    /// A tracker for `rule` over a layout with `ell` records per row,
    /// treating every cell already stale in `f` as having just become so.
    pub(crate) fn new(rule: SettleRule, ell: u32, f: &Staleness) -> Self {
        let ell = ell.max(1);
        let groups = match rule.touch {
            TouchModel::Full => 1,
            TouchModel::Restricted => ell as usize,
        };
        let mut tracker = Self {
            rule,
            ell,
            touches: vec![0; groups],
            queues: vec![VecDeque::new(); groups],
            snaps: HashMap::new(),
            live: vec![0; groups],
        };
        for d in f.to_cell_deltas() {
            tracker.entered(CellId {
                record: d.record,
                cell: d.cell,
            });
        }
        tracker
    }

    pub(crate) fn rule(&self) -> SettleRule {
        self.rule
    }

    fn group_of_record(&self, record: u32) -> usize {
        match self.rule.touch {
            TouchModel::Full => 0,
            TouchModel::Restricted => (record % self.ell) as usize,
        }
    }

    /// Feed one `F` membership change.
    pub(crate) fn observe(&mut self, cell: CellId, transition: Transition) {
        match transition {
            Transition::Entered => self.entered(cell),
            Transition::Left => self.left(cell),
        }
    }

    fn entered(&mut self, c: CellId) {
        let g = self.group_of_record(c.record);
        let snap = self.touches[g];
        if self.snaps.insert((c.record, c.cell), snap).is_none() {
            self.live[g] += 1;
        }
        self.queues[g].push_back((c.record, c.cell, snap));
        self.compact_if_needed(g);
    }

    /// The cell left `F` (cancelled, or settled): forget it. Its queue
    /// entry becomes a tombstone.
    pub(crate) fn left(&mut self, c: CellId) {
        if self.snaps.remove(&(c.record, c.cell)).is_some() {
            let g = self.group_of_record(c.record);
            self.live[g] -= 1;
            self.compact_if_needed(g);
        }
    }

    /// `F` was cleared by a whole-state move: forget every cell (the touch
    /// counters keep running; they only ever matter relative to a `snap`).
    pub(crate) fn clear(&mut self) {
        self.snaps.clear();
        for q in &mut self.queues {
            q.clear();
        }
        self.live.fill(0);
    }

    fn compact_if_needed(&mut self, g: usize) {
        if self.queues[g].len() <= self.live[g].saturating_mul(2).saturating_add(16) {
            return;
        }
        let snaps = &self.snaps;
        let mut seen: HashSet<(u32, u32)> = HashSet::new();
        self.queues[g].retain(|&(r, c, s)| snaps.get(&(r, c)) == Some(&s) && seen.insert((r, c)));
    }

    /// The cells a query for `index` would touch for the `θ`-th time, in
    /// arrival order. They are removed from the tracker: the caller must
    /// settle them (and calls [`SettleTracker::left`] again harmlessly).
    pub(crate) fn due(&mut self, index: u32) -> Vec<CellId> {
        let g = self.group_of_record(index);
        let threshold = self.rule.due_after();
        let mut out = Vec::new();
        while let Some(&(record, cell, snap)) = self.queues[g].front() {
            if self.snaps.get(&(record, cell)) != Some(&snap) {
                self.queues[g].pop_front(); // tombstone
                continue;
            }
            if self.touches[g].wrapping_sub(snap) < threshold {
                break; // younger entries have larger snaps: none is due
            }
            self.queues[g].pop_front();
            self.snaps.remove(&(record, cell));
            self.live[g] -= 1;
            out.push(CellId { record, cell });
        }
        out
    }

    /// The `k` oldest live cells (fewer if fewer are live), in arrival order,
    /// removed from the tracker like [`SettleTracker::due`]. Only meaningful
    /// for a [`TouchModel::Full`] tracker (one queue): the storage guard
    /// ([`crate::StorageGuard`]) keeps its own `θ = ∞` instance for this.
    pub(crate) fn pop_oldest(&mut self, k: usize) -> Vec<CellId> {
        let mut out = Vec::new();
        for g in 0..self.queues.len() {
            while out.len() < k {
                let Some((record, cell, snap)) = self.queues[g].pop_front() else {
                    break;
                };
                if self.snaps.get(&(record, cell)) != Some(&snap) {
                    continue; // tombstone
                }
                self.snaps.remove(&(record, cell));
                self.live[g] -= 1;
                out.push(CellId { record, cell });
            }
        }
        out
    }

    /// A query for `index` was finished: its Rewind touched its group.
    pub(crate) fn touch(&mut self, index: u32) {
        let g = self.group_of_record(index);
        self.touches[g] = self.touches[g].wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Transcript, TranscriptBounds};
    use rrpir_lwe::CellDelta;

    fn bounds() -> TranscriptBounds {
        TranscriptBounds {
            num_records: 8,
            record_cells: 2,
            plaintext_bits: 8,
        }
    }

    fn change(f: &mut Staleness, tr: &mut SettleTracker, version: u32, r: u32, c: u32, d: i32) {
        f.apply_observed(
            &Transcript::from_parts(
                version,
                vec![CellDelta {
                    record: r,
                    cell: c,
                    delta: d,
                }],
            ),
            &bounds(),
            |cell, t| tr.observe(cell, t),
        )
        .unwrap();
    }

    /// θ = 3, full touches: a cell is rented twice and bought on the third
    /// query; a change to a stale cell keeps its count; a cell that cancels
    /// and returns starts afresh.
    #[test]
    fn full_model_counts_from_arrival_and_survives_changes() {
        let mut f = Staleness::new();
        let mut tr = SettleTracker::new(SettleRule::new(3, TouchModel::Full), 1, &f);
        change(&mut f, &mut tr, 1, 0, 0, 5);
        assert!(tr.due(0).is_empty());
        tr.touch(0); // first rent
        change(&mut f, &mut tr, 2, 0, 0, 1); // still stale: no reset
        change(&mut f, &mut tr, 2, 1, 0, 7); // arrives one query later
        assert!(tr.due(0).is_empty());
        tr.touch(0); // second rent of cell (0,0); first of (1,0)
        assert_eq!(tr.due(0), vec![CellId { record: 0, cell: 0 }]);
        // (1,0) has been touched once; one more rent, then due.
        tr.touch(0);
        assert_eq!(tr.due(5), vec![CellId { record: 1, cell: 0 }]);
    }

    /// Restricted: only the queried residue's counter advances.
    #[test]
    fn restricted_model_counts_per_residue_class() {
        let mut f = Staleness::with_residue_classes(2);
        let mut tr = SettleTracker::new(SettleRule::new(2, TouchModel::Restricted), 2, &f);
        change(&mut f, &mut tr, 1, 2, 0, 5); // class 0
        change(&mut f, &mut tr, 1, 3, 1, 5); // class 1
        tr.touch(0); // touches class 0 only
        assert!(tr.due(1).is_empty(), "class 1 was never touched");
        assert_eq!(tr.due(0), vec![CellId { record: 2, cell: 0 }]);
    }

    /// A cancelled cell leaves; re-entering later starts a new count, and
    /// the stale queue entry is skipped. Tombstones are compacted.
    #[test]
    fn cancelled_cells_leave_and_restart_and_tombstones_are_bounded() {
        let mut f = Staleness::new();
        let mut tr = SettleTracker::new(SettleRule::new(3, TouchModel::Full), 1, &f);
        change(&mut f, &mut tr, 1, 0, 0, 4);
        tr.touch(0);
        tr.touch(0);
        change(&mut f, &mut tr, 2, 0, 0, -4); // cancels: leaves F
        assert!(f.is_empty());
        assert!(tr.due(0).is_empty());
        change(&mut f, &mut tr, 3, 0, 0, 9); // fresh, count 0
        assert!(tr.due(0).is_empty());
        tr.touch(0);
        assert!(tr.due(0).is_empty());
        tr.touch(0);
        assert_eq!(tr.due(0).len(), 1);

        // Flip one cell many times with no touches: the queue stays small.
        let mut f = Staleness::new();
        let mut tr = SettleTracker::new(SettleRule::never(TouchModel::Full), 1, &f);
        for v in 1..=200u32 {
            change(&mut f, &mut tr, v, 1, 1, if v % 2 == 1 { 3 } else { -3 });
        }
        assert!(
            tr.queues[0].len() <= 2 * tr.live[0] + 16 + 1,
            "{}",
            tr.queues[0].len()
        );
    }
}
