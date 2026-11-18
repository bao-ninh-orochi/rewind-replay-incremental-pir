//! The per-cell break-even rule `BE(θ)` (N1 R2) and the exact op counts of a
//! finishing step that applies it.
//!
//! # Purpose
//!
//! A client that rewinds on its own may settle stale cells one at a time
//! ([`crate::Client::settle_cells`]). Each stale cell costs one multiply-add
//! of *rent* every time a `Rewind` touches it and `n` multiply-adds to
//! *buy* (settle). `BE(θ)` is the ski-rental rule applied per cell: every
//! stale cell counts the queries that touched it since it became stale, and
//! when a query would touch it for the `θ`-th time the client settles it
//! first (so a cell is rented `θ − 1` times, then bought). With `θ = ⌈b/r⌉`
//! (`n` in multiply-adds) its rent-plus-settle cost is at most `2 − 1/θ`
//! times the best offline schedule on every sequence (N1 R2, Theorem), in
//! the *stale-until-settled* model below. [`SettleRule`] selects it on a
//! client; [`FinishCounts`] reports what a finishing step actually paid.
//!
//! # Statement
//!
//! **The model (stale-until-settled).** A cell is *stale* from its first
//! change after its last settle (or after it was last *retired*, below)
//! until it is settled, whatever its net change in between. Every query that
//! would touch the cell if it were stale is a *model touch* of it — every
//! query for [`TouchModel::Full`], a query of the cell's residue class for
//! [`TouchModel::Restricted`] — whether or not the cell's entry in `F` is
//! currently zero. A cell's count is its number of model touches since it
//! became stale. The theorem is proved in this model.
//!
//! **The real client.** `F` still drops an entry whose net change returns to
//! zero, so the client pays rent only for cells actually in `F` and
//! settle multiply-adds only for cells it actually settles. The rule is the
//! model's, with the cost of a cancelled cell saved:
//!
//! - A change to an already stale cell does not reset its count, and
//!   neither does its `F` entry cancelling to zero or re-entering `F`: the
//!   count runs from the first change after the last settle or retirement.
//! - When a query would touch a cell for the `θ`-th time and its `F` entry is
//!   nonzero, the cell is settled (the model's purchase; `n` multiply-adds).
//!   If its `F` entry is zero it is *retired* instead: it is dropped from the
//!   tracker for free, with nothing to patch, and the hint is untouched. The
//!   model pays the settle price here; the client pays nothing.
//! - After a settle or a retirement the cell's next change starts a new count
//!   at `0`. (A manual [`crate::Client::settle_cells`] of a cell, or a pin
//!   move, ends its count the same way.)
//! - Hence the real client's rent-plus-settle cost never exceeds the model's
//!   on the same sequence: per cell it pays rent only on touches where the
//!   model pays rent and the cell is in `F`, and a settle only where the
//!   model pays one.
//! - `θ = 1` settles (or retires) a cell on its first touch; `θ = `
//!   [`THETA_NEVER`] (`u64::MAX`) never settles (a count cannot reach it);
//!   `θ = 0` behaves as `1`.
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
//! A queue entry is `(record, cell, snap, id)`; a side map holds each
//! *tracked* cell's current `id`, and an entry whose id differs from the
//! map's (the cell was settled or retired and tracked again later) is a
//! tombstone, skipped when it reaches the front. A cell is tracked from its
//! first change after its last settle or retirement, **through** any number
//! of cancellations and re-entries of its `F` entry (those events do not
//! touch the tracker), until it is settled or retired. Candidates are exactly
//! the front entries whose count has reached `θ − 1`, popped in arrival
//! order; for each, the tracker consults `F` once: nonzero entries are
//! returned to settle, zero ones are retired.
//!
//! **Memory.** Tracked cells are the cells that changed since their last
//! settle or retirement, including those currently cancelled, so the tracker
//! holds `O(changed cells)` entries, not `O(|F|)`; that is at most one per
//! database cell, and the counters, not the data, are what grows. With a
//! finite `θ` a cancelled cell is retired after at most `θ` model touches.
//! Tombstones are compacted away when a queue holds more than twice its
//! tracked cells (plus a constant), so the queue never exceeds `2·tracked +
//! O(1)`. With `θ = ∞` nothing is ever retired by the rule (cells leave only
//! by a settle or a whole-state move); the storage guard retires the
//! cancelled cells it meets (see [`crate::guard`]).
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
//! Observing a transcript: `O(1)` per cell that enters `F` (leaving is a
//! no-op). Deciding what to settle for one query: amortised `O(1)` per
//! settled, retired or skipped cell (one `F` lookup, `O(log w)`, per due
//! cell), plus `O(1)` for the first non-due cell. A touch is `O(1)`.
//!
//! # Related files
//!
//! - [`crate::client`] — `set_settle_rule`, `finish_counted`.
//! - [`crate::staleness`] — [`crate::Staleness::apply_observed`] feeds the
//!   enter/leave events.

use crate::staleness::{CellId, Staleness, Transition};
use std::collections::{HashMap, VecDeque};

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
    /// Cells the rule retired before the `Rewind`: due, but already back at
    /// zero in `F`, so dropped from the tracker at no cost.
    pub retired_cells: usize,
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

/// The cells a query is due to act on ([`SettleTracker::due`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Due {
    /// Due and nonzero in `F`: the caller settles them (arrival order).
    pub(crate) settle: Vec<CellId>,
    /// Due but zero in `F`: already dropped from the tracker, free.
    pub(crate) retired: usize,
}

/// The per-cell bookkeeping behind a [`SettleRule`]; see the module docs.
#[derive(Clone, Debug)]
pub(crate) struct SettleTracker {
    rule: SettleRule,
    ell: u32,
    /// Model touches so far, per group (`Full`: one group; `Restricted`: `ℓ`).
    touches: Vec<u64>,
    /// Arrival-ordered `(record, cell, snap, id)` per group.
    queues: Vec<VecDeque<(u32, u32, u64, u64)>>,
    /// Each tracked cell's current entry `id`.
    tracked: HashMap<(u32, u32), u64>,
    /// Tracked cells per group.
    live: Vec<usize>,
    /// The next entry id (never reused, so a tombstone is never mistaken
    /// for a live entry).
    next_id: u64,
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
            tracked: HashMap::new(),
            live: vec![0; groups],
            next_id: 0,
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

    /// Feed one `F` membership change. Only a change that makes an untracked
    /// cell stale matters: a cell that cancels to zero stays tracked (the
    /// model keeps it stale), and re-entering `F` keeps its place and count.
    pub(crate) fn observe(&mut self, cell: CellId, transition: Transition) {
        match transition {
            Transition::Entered => self.entered(cell),
            Transition::Left => {}
        }
    }

    fn entered(&mut self, c: CellId) {
        if self.tracked.contains_key(&(c.record, c.cell)) {
            return; // cancelled earlier and back: same count, same place
        }
        let g = self.group_of_record(c.record);
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.tracked.insert((c.record, c.cell), id);
        self.live[g] += 1;
        self.queues[g].push_back((c.record, c.cell, self.touches[g], id));
        self.compact_if_needed(g);
    }

    /// The cell was settled (or retired): stop tracking it; its next change
    /// starts a new count. Its queue entry becomes a tombstone.
    pub(crate) fn forget(&mut self, c: CellId) {
        if self.tracked.remove(&(c.record, c.cell)).is_some() {
            let g = self.group_of_record(c.record);
            self.live[g] -= 1;
            self.compact_if_needed(g);
        }
    }

    /// `F` was cleared by a whole-state move: forget every cell (the touch
    /// counters keep running; they only ever matter relative to a `snap`).
    pub(crate) fn clear(&mut self) {
        self.tracked.clear();
        for q in &mut self.queues {
            q.clear();
        }
        self.live.fill(0);
    }

    fn compact_if_needed(&mut self, g: usize) {
        if self.queues[g].len() <= self.live[g].saturating_mul(2).saturating_add(16) {
            return;
        }
        let tracked = &self.tracked;
        self.queues[g].retain(|&(r, c, _, id)| tracked.get(&(r, c)) == Some(&id));
    }

    /// Is the front entry of group `g` live? Pops it if it is a tombstone.
    fn front_is_live(&mut self, g: usize) -> Option<(u32, u32, u64)> {
        while let Some(&(record, cell, snap, id)) = self.queues[g].front() {
            if self.tracked.get(&(record, cell)) == Some(&id) {
                return Some((record, cell, snap));
            }
            self.queues[g].pop_front(); // tombstone
        }
        None
    }

    /// The cells a query for `index` would touch for the `θ`-th time, in
    /// arrival order, split by `f`: those nonzero in `F` are returned to be
    /// settled, those at zero are *retired* (counted, nothing to settle).
    /// All are removed from the tracker; the caller settles `settle`
    /// (calling [`SettleTracker::forget`] again, harmlessly).
    pub(crate) fn due(&mut self, index: u32, f: &Staleness) -> Due {
        let g = self.group_of_record(index);
        let threshold = self.rule.due_after();
        let mut out = Due::default();
        while let Some((record, cell, snap)) = self.front_is_live(g) {
            if self.touches[g].wrapping_sub(snap) < threshold {
                break; // younger entries have larger snaps: none is due
            }
            self.queues[g].pop_front();
            self.tracked.remove(&(record, cell));
            self.live[g] -= 1;
            if f.is_stale(CellId { record, cell }) {
                out.settle.push(CellId { record, cell });
            } else {
                out.retired += 1;
            }
        }
        out
    }

    /// The `k` oldest tracked cells that are nonzero in `f` (fewer if fewer
    /// are), in arrival order, removed from the tracker like
    /// [`SettleTracker::due`]. A tracked cell at zero in `f` holds no
    /// storage: it is retired from this tracker when met (free) and not
    /// counted. Only meaningful for a [`TouchModel::Full`] tracker (one
    /// queue): the storage guard ([`crate::StorageGuard`]) keeps its own
    /// `θ = ∞` instance for this.
    pub(crate) fn pop_oldest(&mut self, k: usize, f: &Staleness) -> Vec<CellId> {
        let mut out = Vec::new();
        for g in 0..self.queues.len() {
            while out.len() < k {
                let Some((record, cell, _)) = self.front_is_live(g) else {
                    break;
                };
                self.queues[g].pop_front();
                self.tracked.remove(&(record, cell));
                self.live[g] -= 1;
                if f.is_stale(CellId { record, cell }) {
                    out.push(CellId { record, cell });
                }
            }
        }
        out
    }

    /// A query for `index` was finished: its Rewind model-touched its group.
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
    /// query; a change to a stale cell keeps its count.
    #[test]
    fn full_model_counts_from_arrival_and_survives_changes() {
        let mut f = Staleness::new();
        let mut tr = SettleTracker::new(SettleRule::new(3, TouchModel::Full), 1, &f);
        change(&mut f, &mut tr, 1, 0, 0, 5);
        assert!(tr.due(0, &f).settle.is_empty());
        tr.touch(0); // first rent
        change(&mut f, &mut tr, 2, 0, 0, 1); // still stale: no reset
        change(&mut f, &mut tr, 2, 1, 0, 7); // arrives one query later
        assert!(tr.due(0, &f).settle.is_empty());
        tr.touch(0); // second rent of cell (0,0); first of (1,0)
        assert_eq!(tr.due(0, &f).settle, vec![CellId { record: 0, cell: 0 }]);
        // (1,0) has been touched once; one more rent, then due.
        tr.touch(0);
        assert_eq!(tr.due(5, &f).settle, vec![CellId { record: 1, cell: 0 }]);
    }

    /// Restricted: only the queried residue's counter advances.
    #[test]
    fn restricted_model_counts_per_residue_class() {
        let mut f = Staleness::with_residue_classes(2);
        let mut tr = SettleTracker::new(SettleRule::new(2, TouchModel::Restricted), 2, &f);
        change(&mut f, &mut tr, 1, 2, 0, 5); // class 0
        change(&mut f, &mut tr, 1, 3, 1, 5); // class 1
        tr.touch(0); // touches class 0 only
        assert!(tr.due(1, &f).settle.is_empty(), "class 1 was never touched");
        assert_eq!(tr.due(0, &f).settle, vec![CellId { record: 2, cell: 0 }]);
    }

    /// A cell that cancels to zero keeps its count (stale-until-settled):
    /// re-entering `F` neither restarts it nor moves it in the queue, and at
    /// the `θ`-th touch a cancelled cell is retired, not settled. After a
    /// retirement the next change starts a new count.
    #[test]
    fn cancelled_cells_keep_their_count_and_are_retired_when_due() {
        let mut f = Staleness::new();
        let mut tr = SettleTracker::new(SettleRule::new(3, TouchModel::Full), 1, &f);
        change(&mut f, &mut tr, 1, 0, 0, 4);
        tr.touch(0);
        tr.touch(0);
        change(&mut f, &mut tr, 2, 0, 0, -4); // cancels: leaves F, still tracked
        assert!(f.is_empty());
        change(&mut f, &mut tr, 3, 0, 0, 9); // re-enters: count 2, not 0
        let due = tr.due(0, &f);
        assert_eq!(due.settle, vec![CellId { record: 0, cell: 0 }]);
        assert_eq!(due.retired, 0);

        // Cancelled when due: retired, free, and a later change starts afresh.
        let mut f = Staleness::new();
        let mut tr = SettleTracker::new(SettleRule::new(2, TouchModel::Full), 1, &f);
        change(&mut f, &mut tr, 1, 0, 0, 4);
        tr.touch(0);
        change(&mut f, &mut tr, 2, 0, 0, -4); // cancelled, still tracked
        let due = tr.due(0, &f);
        assert_eq!((due.settle.len(), due.retired), (0, 1));
        assert_eq!(tr.live[0], 0);
        change(&mut f, &mut tr, 3, 0, 0, 6); // new count
        assert_eq!(tr.due(0, &f), Due::default());
        tr.touch(0);
        assert_eq!(tr.due(0, &f).settle.len(), 1);
    }

    /// Flip one cell many times with no touches: tracked once, queue small.
    /// Tombstones from settles are compacted.
    #[test]
    fn flipping_cells_are_tracked_once_and_tombstones_are_bounded() {
        let mut f = Staleness::new();
        let mut tr = SettleTracker::new(SettleRule::never(TouchModel::Full), 1, &f);
        for v in 1..=200u32 {
            change(&mut f, &mut tr, v, 1, 1, if v % 2 == 1 { 3 } else { -3 });
        }
        assert_eq!((tr.live[0], tr.queues[0].len()), (1, 1));

        // Settle and re-change many distinct cells: tombstones pile up
        // behind the live entries, and compaction caps them.
        for v in 1..=200u32 {
            change(&mut f, &mut tr, 200 + v, 2, 0, 5);
            f.settle(&[CellId { record: 2, cell: 0 }]);
            tr.forget(CellId { record: 2, cell: 0 });
        }
        assert!(
            tr.queues[0].len() <= 2 * tr.live[0] + 16 + 1,
            "{}",
            tr.queues[0].len()
        );
    }

    /// The guard's order: oldest first, cancelled cells are retired for free
    /// when met and do not count towards `k`.
    #[test]
    fn pop_oldest_skips_and_retires_cancelled_cells() {
        let mut f = Staleness::new();
        let mut tr = SettleTracker::new(SettleRule::never(TouchModel::Full), 1, &f);
        change(&mut f, &mut tr, 1, 0, 0, 1);
        change(&mut f, &mut tr, 2, 1, 0, 1);
        change(&mut f, &mut tr, 3, 2, 0, 1);
        change(&mut f, &mut tr, 4, 0, 0, -1); // oldest cancels
        assert_eq!(
            tr.pop_oldest(2, &f),
            vec![CellId { record: 1, cell: 0 }, CellId { record: 2, cell: 0 }]
        );
        assert_eq!(tr.live[0], 0, "the cancelled cell was retired too");
    }
}
