//! The optional storage guard: a cap on `|supp F|` (N1 R2, "Remarks": the
//! storage guard) and the exact counts of what enforcing it cost.
//!
//! # Purpose
//!
//! Under the per-cell rule `BE(θ)` an idle client's `F` grows without bound
//! (nothing touches it, so nothing is settled), and on the SimplePIR shape,
//! where a query touches only `cols(i)`, a cell may wait very long for its
//! `θ`-th touch. The guard caps the client's storage: when `|supp F|` exceeds
//! `max_stale_cells` the client settles stale cells, **oldest first**, until
//! the support is at most a *low-water mark* (default: half the cap, so one
//! run is amortised over many later arrivals). This is outside the
//! competitive model of N1 R2 (a settle forced by storage, not by rent), and
//! the paper says so; the offline optimum of the unguarded model does not
//! bound a guarded run.
//!
//! # Statement
//!
//! - **When it runs.** At the end of [`crate::Client::apply_transcript`] (and
//!   on demand, [`crate::Client::enforce_storage_guard`]), never in
//!   `finish`. Reason: the guard bounds storage, and a client that applies
//!   transcripts but never queries must stay bounded too; a check at the
//!   next finish would let `F` grow while the client is idle. The price is
//!   that `apply_transcript` now writes the hint (a settle) when a guard is
//!   set, and bumps the [`crate::HintEpoch`], so in-flight *prepared*
//!   queries are rejected (fresh ones survive), exactly as for any settle.
//!   Without a guard, `apply_transcript` is unchanged.
//! - After the guard ran, `|supp F| ≤ low_water ≤ max_stale_cells`. The
//!   transcript is applied first (atomically, in full), so *during* the call
//!   the support may exceed the cap by up to one transcript.
//! - **Order.** Cells settle in arrival order, the order of the per-cell
//!   rule's queue ([`crate::settle`]): a cell's place is its first change
//!   after its last settle (a change to an already stale cell keeps its
//!   place, and so does a cell whose `F` entry cancels to zero and later
//!   returns). A cell that was settled and changes again starts at the back.
//!   Cells already stale when the guard is set are ordered by `(record,
//!   cell)`.
//! - **Cancelled cells.** A cell whose `F` entry is zero holds no storage and
//!   has nothing to patch, so the guard *retires* it when it reaches the front
//!   of the order: dropped for free, not counted towards the cells to settle,
//!   and (the guard's order being its own) it starts at the back if it changes
//!   again. The guard settles the oldest cells that are nonzero in `F`.
//!   Memory: the guard's order holds every cell changed since the guard last
//!   met it or it was settled, cancelled ones included, so at most one entry
//!   per database cell.
//! - **Cost** (reported exactly, [`GuardCounts`]): `n` multiply-adds per
//!   settled cell plus one repair per (queued prepared pair, settled cell),
//!   the same as [`crate::Client::settle_cells`], which does the work.
//! - **Unbounded** (`max_stale_cells = usize::MAX`, or no guard): never
//!   triggers; behaviour is bit-identical to a client without one.
//!
//! The "take a fresh hint" refill (download instead of settling) is not
//! implemented here: it is a server interaction
//! ([`crate::Client::move_pin_by_download`]); the simulator in `rrpir-bench`
//! prices it.
//!
//! # Complexity
//!
//! `O(1)` bookkeeping per cell entering or leaving `F`; one run costs
//! `Θ(n)` per settled cell, amortised over at least `cap − low_water`
//! arrivals.

/// A cap on `|supp F|` and the level a triggered run settles down to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageGuard {
    max_stale_cells: usize,
    low_water: usize,
}

impl StorageGuard {
    /// A guard that triggers when `|supp F|` exceeds `max_stale_cells` and
    /// settles down to half of it (`max_stale_cells / 2`).
    pub fn new(max_stale_cells: usize) -> Self {
        Self {
            max_stale_cells,
            low_water: max_stale_cells / 2,
        }
    }

    /// The guard that never triggers (`max_stale_cells = usize::MAX`).
    pub fn unbounded() -> Self {
        Self::new(usize::MAX)
    }

    /// Settle down to `low_water` instead of half the cap. A value above
    /// the cap is clamped to it (the guard then settles exactly the excess).
    #[must_use]
    pub fn with_low_water(mut self, low_water: usize) -> Self {
        self.low_water = low_water.min(self.max_stale_cells);
        self
    }

    /// The cap on `|supp F|`.
    pub fn max_stale_cells(&self) -> usize {
        self.max_stale_cells
    }

    /// The support a triggered run settles down to.
    pub fn low_water(&self) -> usize {
        self.low_water
    }

    /// How many cells to settle when the support is `support`: `0` unless
    /// it exceeds the cap, else the excess over the low-water mark.
    pub(crate) fn excess(&self, support: usize) -> usize {
        if support <= self.max_stale_cells {
            0
        } else {
            support - self.low_water
        }
    }
}

/// What the storage guard has paid: cells settled and multiply-adds
/// (including the repairs of queued prepared pairs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuardCounts {
    /// Times the guard triggered.
    pub runs: usize,
    /// Cells settled by the guard.
    pub settled_cells: usize,
    /// Multiply-adds of those settles: `n` per cell plus one repair per
    /// (queued prepared pair, cell).
    pub settle_madds: usize,
}

impl GuardCounts {
    /// Field-wise saturating sum.
    #[must_use]
    pub fn plus(self, other: GuardCounts) -> GuardCounts {
        GuardCounts {
            runs: self.runs.saturating_add(other.runs),
            settled_cells: self.settled_cells.saturating_add(other.settled_cells),
            settle_madds: self.settle_madds.saturating_add(other.settle_madds),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excess_settles_down_to_the_low_water_mark() {
        let g = StorageGuard::new(10);
        assert_eq!(g.low_water(), 5);
        assert_eq!(g.excess(10), 0);
        assert_eq!(g.excess(11), 6);
        assert_eq!(StorageGuard::new(10).with_low_water(10).excess(11), 1);
        assert_eq!(StorageGuard::new(10).with_low_water(99).low_water(), 10);
        assert_eq!(StorageGuard::new(0).excess(1), 1);
        assert_eq!(StorageGuard::unbounded().excess(usize::MAX), 0);
    }
}
