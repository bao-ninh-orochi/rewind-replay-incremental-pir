//! Deterministic batch construction for the staleness-scale benches (T1,
//! F1, F2): build [`rrpir_uipir::Update`]s that change an *exact*, chosen
//! set of cells.
//!
//! # Purpose
//!
//! `rrpir_uipir::Update` always overwrites a whole record (paper §3.2's
//! mutation space `M`); there is no partial-cell update. To make a batch
//! that changes exactly `k` cells of a record, or exactly `c` cells overall,
//! this module reads the record's *current* value off the server's
//! [`Database`] and bumps only the chosen cells to a guaranteed-different
//! value (`(old + 1) mod p`) — so the resulting transcript's entry count is
//! exactly what was asked for, never left to the chance that a fresh random
//! value happens to collide with the old one. T1 (Table 1's staleness
//! columns), F1 (the epoch comparison), and F2 (the staleness curve) all
//! report exact counts next to wall-clock (the binding measurement rules),
//! and this module is what makes those counts exact by construction.
//!
//! # Design / architecture
//!
//! [`Spread`] names the two shapes the plan's fairness note calls for:
//! `Uniform` scatters changed cells across records and, within a record,
//! across cell positions, so a batch touches many separate columns of
//! `rrpir_lwe`'s (column-major, S9/#16) hint with no locality between them;
//! `Records` rewrites whole, contiguous records in index order, which keeps
//! touched columns adjacent (SimplePIR's shared rows put adjacent records'
//! columns next to each other). [`k_cells_batch`]/[`full_record_batch`]
//! build one self-contained batch (T1's per-op section, F1's per-batch
//! updates); [`GrowingStaleness`] instead grows a *running* support by an
//! exact delta each call, tracking every `(record, cell)` pair it has
//! already touched so a later call never re-touches (and hence never
//! silently fails to grow) a cell — used wherever a bench walks an
//! ascending grid of target supports `c` (T1's fixed grid, F2's log grid),
//! so the whole grid costs `O(final c)` of `DBMutation` work rather than
//! `O(sum of every c_i)` from rebuilding at each point.
//!
//! # Related files
//!
//! - `benches/t1_staleness_ops.rs`, `benches/f1_epoch.rs`,
//!   `benches/f2_staleness_curve.rs` — the three consumers.
//! - `rrpir_uipir::batch::Update`, `rrpir_uipir::server::Server::apply_batch`
//!   — a built batch is only ever meaningful once applied there.

use rand::Rng;
use rrpir_lwe::{Database, Layout};
use rrpir_uipir::Update;
use std::collections::HashSet;

/// How changed cells are spread across records (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spread {
    /// Scattered across records and, within a record, across cell
    /// positions — touches many separate columns of the hint, with no
    /// locality between them.
    Uniform,
    /// Whole, contiguous records in index order — keeps touched columns of
    /// the hint adjacent.
    Records,
}

/// The value guaranteed different from `old` in `[0, 2^plaintext_bits)`,
/// wrapping — deterministic, so a caller's requested cell count is always
/// exactly what the resulting transcript reports, never a probabilistic
/// near-certainty.
fn bump(old: u32, plaintext_bits: u32) -> u32 {
    let modulus = 1u32 << plaintext_bits;
    (old + 1) % modulus
}

/// Draw one uniform value in `[0, bound)` via reject-then-modulo (no bias)
/// — the same technique `rrpir_lwe::sampler` and `rrpir_bench::workload`
/// use independently; duplicated here (rather than made `pub` on
/// `workload`) to keep this module's only dependency on that one the
/// public `Update`/`Database`/`Layout` types.
fn uniform_below<R: Rng + ?Sized>(rng: &mut R, bound: u32) -> u32 {
    debug_assert!(bound > 0, "uniform_below: bound must be positive");
    let zone = u32::MAX - (u32::MAX % bound);
    loop {
        let x = rng.next_u32();
        if x < zone {
            return x % bound;
        }
    }
}

/// `count` distinct values in `[0, bound)` (clamped to `bound`), sorted —
/// a deterministic iteration order keeps a bench's generated batch
/// reproducible for a fixed seed independent of `HashSet`'s hash order.
fn distinct_sorted<R: Rng + ?Sized>(rng: &mut R, bound: u32, count: u32) -> Vec<u32> {
    let count = count.min(bound);
    let mut seen = HashSet::with_capacity(count as usize);
    while (seen.len() as u32) < count {
        seen.insert(uniform_below(rng, bound));
    }
    let mut out: Vec<u32> = seen.into_iter().collect();
    out.sort_unstable();
    out
}

/// `count` distinct cell offsets in `[0, w)` (clamped to `w`), sorted.
fn distinct_cells<R: Rng + ?Sized>(rng: &mut R, w: u32, count: u32) -> Vec<u32> {
    distinct_sorted(rng, w, count)
}

/// Pick `num_ops` records to touch, per `spread`: `Records` takes the first
/// `num_ops` indices in order (contiguous, from `0`); `Uniform` takes
/// `num_ops` distinct indices scattered across `[0, num_records)`.
fn pick_records<R: Rng + ?Sized>(
    spread: Spread,
    num_records: u32,
    num_ops: u32,
    rng: &mut R,
) -> Vec<u32> {
    let num_ops = num_ops.min(num_records);
    match spread {
        Spread::Records => (0..num_ops).collect(),
        Spread::Uniform => distinct_sorted(rng, num_records, num_ops),
    }
}

/// Build a batch of `num_ops` updates, each changing exactly `k` cells
/// (clamped to `w`) of a distinct record read from `db`'s current state.
/// `spread` governs both which records are touched and, for `Uniform`,
/// which `k` cell positions within each are chosen (for `Records`, the
/// first `k` cell positions — see [`Spread`]).
///
/// # Constraints
///
/// Panics (via the layout accessors it calls) if `db`'s layout does not
/// match `layout` — every caller in this crate passes `db.layout()` (or an
/// equal value) directly.
pub fn k_cells_batch<R: Rng + ?Sized>(
    db: &Database,
    layout: Layout,
    plaintext_bits: u32,
    num_ops: u32,
    k: u32,
    spread: Spread,
    rng: &mut R,
) -> Vec<Update> {
    let w = layout.record_cells();
    let records = pick_records(spread, layout.num_records(), num_ops, rng);
    records
        .into_iter()
        .map(|record| {
            let mut value = db.record(record).to_vec();
            let cells = match spread {
                Spread::Records => (0..k.min(w)).collect(),
                Spread::Uniform => distinct_cells(rng, w, k),
            };
            for cell in cells {
                value[cell as usize] = bump(value[cell as usize], plaintext_bits);
            }
            Update {
                index: record,
                value,
            }
        })
        .collect()
}

/// A fixed "hot set" of cells that a [`hot_k_cells_batch`] workload keeps
/// changing: `records` (distinct, sorted) and, within each of them, only
/// cells `0..cells_per_record`. Its size `records.len() * cells_per_record`
/// bounds the staleness `c` however many batches land, so repeated changes
/// to the same cells (`c << C`, paper §4.5) are guaranteed by construction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotSet {
    /// The hot records, distinct and sorted.
    pub records: Vec<u32>,
    /// How many leading cells of each hot record are hot.
    pub cells_per_record: u32,
}

impl HotSet {
    /// Draw `num_records` distinct hot records uniformly from `layout`
    /// (clamped to `N̂`), each with its first `cells_per_record` cells hot
    /// (clamped to `w`).
    pub fn draw<R: Rng + ?Sized>(
        layout: Layout,
        num_records: u32,
        cells_per_record: u32,
        rng: &mut R,
    ) -> Self {
        Self {
            records: distinct_sorted(rng, layout.num_records(), num_records),
            cells_per_record: cells_per_record.clamp(1, layout.record_cells()),
        }
    }

    /// Number of hot cells, the ceiling on `c` this workload can reach.
    pub fn cells(&self) -> usize {
        self.records.len() * self.cells_per_record as usize
    }
}

/// Like [`k_cells_batch`], but confined to `hot`: `num_ops` distinct hot
/// records (clamped to the hot set's size), each with `k` distinct hot
/// cells (clamped to `hot.cells_per_record`) bumped from `db`'s current
/// value -- so every entry is a real change, and across batches the same
/// cells change again and again.
pub fn hot_k_cells_batch<R: Rng + ?Sized>(
    db: &Database,
    plaintext_bits: u32,
    num_ops: u32,
    k: u32,
    hot: &HotSet,
    rng: &mut R,
) -> Vec<Update> {
    let picks = distinct_sorted(rng, hot.records.len() as u32, num_ops);
    picks
        .into_iter()
        .map(|slot| {
            let record = hot.records[slot as usize];
            let mut value = db.record(record).to_vec();
            for cell in distinct_cells(rng, hot.cells_per_record, k) {
                value[cell as usize] = bump(value[cell as usize], plaintext_bits);
            }
            Update {
                index: record,
                value,
            }
        })
        .collect()
}

/// A Zipf popularity law (exponent 1.0) over all `N̂·w` cells of a layout,
/// for F1's `zipf` workload: rank `r` is drawn with probability `∝ 1/(r+1)`,
/// and a fixed bijection scatters ranks over the cell id space so the
/// popular cells are not adjacent.
#[derive(Clone, Copy, Debug)]
pub struct ZipfCells {
    universe: u64,
    multiplier: u64,
    cells_per_record: u32,
}

/// Odd primes tried, in order, until one is coprime to the universe size.
const SCATTER_PRIMES: [u64; 6] = [
    1_000_003, 1_000_033, 1_000_037, 1_000_039, 1_000_081, 1_000_099,
];

impl ZipfCells {
    /// The law over `layout`'s cells.
    pub fn new(layout: Layout) -> Self {
        let universe = u64::from(layout.num_records()) * u64::from(layout.record_cells());
        let multiplier = SCATTER_PRIMES
            .iter()
            .copied()
            .find(|&m| universe % m != 0)
            .unwrap_or(1);
        Self {
            universe: universe.max(1),
            multiplier,
            cells_per_record: layout.record_cells(),
        }
    }

    /// Draw one cell as `(record, cell)`. Rank `⌊U^u⌋ − 1` for `u` uniform in
    /// `[0,1)` has the continuous `1/x` law on `[1, U]` (Zipf, exponent 1).
    pub fn draw<R: Rng + ?Sized>(&self, rng: &mut R) -> (u32, u32) {
        let u = f64::from(rng.next_u32()) / (f64::from(u32::MAX) + 1.0);
        let rank = ((self.universe as f64).powf(u) as u64)
            .saturating_sub(1)
            .min(self.universe - 1);
        let id =
            (u128::from(rank) * u128::from(self.multiplier) % u128::from(self.universe)) as u64;
        (
            (id / u64::from(self.cells_per_record)) as u32,
            (id % u64::from(self.cells_per_record)) as u32,
        )
    }
}

/// A batch built from `num_ops * k` Zipf-drawn cells (see [`ZipfCells`]):
/// the cells are grouped by record (a batch has one [`Update`] per record),
/// and each distinct drawn cell is bumped from `db`'s current value, so
/// every entry is a real change. Popular cells recur within a batch (they
/// collapse to one entry) and across batches (they change again and again),
/// so the entry count is at most `num_ops * k`, never padded.
pub fn zipf_cells_batch<R: Rng + ?Sized>(
    db: &Database,
    plaintext_bits: u32,
    num_ops: u32,
    k: u32,
    zipf: &ZipfCells,
    rng: &mut R,
) -> Vec<Update> {
    let mut by_record: std::collections::BTreeMap<u32, std::collections::BTreeSet<u32>> =
        std::collections::BTreeMap::new();
    for _ in 0..u64::from(num_ops) * u64::from(k) {
        let (record, cell) = zipf.draw(rng);
        by_record.entry(record).or_default().insert(cell);
    }
    by_record
        .into_iter()
        .map(|(record, cells)| {
            let mut value = db.record(record).to_vec();
            for cell in cells {
                value[cell as usize] = bump(value[cell as usize], plaintext_bits);
            }
            Update {
                index: record,
                value,
            }
        })
        .collect()
}

/// Build a batch of `num_ops` updates, each rewriting *every* cell of a
/// distinct record read from `db`'s current state (every cell bumped, so
/// every one of the `w` cells is a real, guaranteed change).
pub fn full_record_batch<R: Rng + ?Sized>(
    db: &Database,
    layout: Layout,
    plaintext_bits: u32,
    num_ops: u32,
    spread: Spread,
    rng: &mut R,
) -> Vec<Update> {
    let records = pick_records(spread, layout.num_records(), num_ops, rng);
    records
        .into_iter()
        .map(|record| {
            let value: Vec<u32> = db
                .record(record)
                .iter()
                .map(|&old| bump(old, plaintext_bits))
                .collect();
            Update {
                index: record,
                value,
            }
        })
        .collect()
}

/// A log-spaced grid of target supports from `0` to `max_c` inclusive:
/// `0`, then `num_points` values `round(max_c^(i/(num_points-1)))` for `i`
/// in `0..num_points` (so the sequence runs from `max_c^0=1` up to
/// `max_c^1=max_c`), deduplicated and sorted — F2's staleness curve walks
/// this. `max_c == 0` returns `[0]`; `num_points < 2` is treated as `2`
/// (degenerate spacing has no meaning below that).
pub fn log_grid(max_c: usize, num_points: usize) -> Vec<usize> {
    if max_c == 0 {
        return vec![0];
    }
    let num_points = num_points.max(2);
    let mut out = vec![0usize];
    for i in 0..num_points {
        let frac = i as f64 / (num_points - 1) as f64;
        let value = (max_c as f64).powf(frac).round() as usize;
        out.push(value.clamp(1, max_c));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Grows a running support by an exact delta each call, remembering every
/// `(record, cell)` it has already touched so growth is always monotonic —
/// a later call never re-touches (and so never fails to add) an
/// already-changed cell (module docs).
#[derive(Debug, Default)]
pub struct GrowingStaleness {
    touched: HashSet<(u32, u32)>,
}

impl GrowingStaleness {
    /// A fresh tracker with nothing touched yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of distinct cells touched so far (the support this tracker
    /// has grown to across every [`GrowingStaleness::grow`] call).
    pub fn touched_len(&self) -> usize {
        self.touched.len()
    }

    /// Build updates that add exactly `delta` newly-touched cells (clamped
    /// to the layout's remaining capacity, `N̂·w − touched_len()`), reading
    /// current values from `db`, spread per `spread`. Returns the updates
    /// (apply with `Server::apply_batch`, then feed the resulting
    /// transcript to a `Client` if the caller wants a matching `Staleness`)
    /// and the exact number of cells they change.
    ///
    /// `Uniform` scatters the new cells across records chosen uniformly at
    /// random from the whole layout (independent of which records were
    /// touched by earlier calls); `Records` extends the contiguous block
    /// of fully-rewritten records this tracker has been using (record
    /// `touched_len()/w` onward), so a `Records`-grown batch stays
    /// contiguous across repeated `grow` calls, not just within one.
    pub fn grow<R: Rng + ?Sized>(
        &mut self,
        db: &Database,
        layout: Layout,
        plaintext_bits: u32,
        delta: usize,
        spread: Spread,
        rng: &mut R,
    ) -> (Vec<Update>, usize) {
        let w = layout.record_cells() as usize;
        let n = layout.num_records() as usize;
        let capacity = n * w;
        let delta = delta.min(capacity.saturating_sub(self.touched.len()));
        if delta == 0 {
            return (Vec::new(), 0);
        }

        // Group the new (record, cell) pairs by record so each becomes one
        // Update.
        let mut by_record: std::collections::BTreeMap<u32, Vec<u32>> =
            std::collections::BTreeMap::new();
        let mut added = 0usize;
        match spread {
            Spread::Records => {
                // Extend the contiguous block this tracker has been
                // filling: record `touched.len() / w` onward, w cells at a
                // time (already-touched records are never revisited, since
                // Records-mode always fills a record fully before moving
                // on).
                let mut record = (self.touched.len() / w) as u32;
                let mut cell = (self.touched.len() % w) as u32;
                while added < delta && (record as usize) < n {
                    if self.touched.insert((record, cell)) {
                        by_record.entry(record).or_default().push(cell);
                        added += 1;
                    }
                    cell += 1;
                    if cell >= w as u32 {
                        cell = 0;
                        record += 1;
                    }
                }
            }
            Spread::Uniform => {
                while added < delta {
                    let record = uniform_below(rng, n as u32);
                    let cell = uniform_below(rng, w as u32);
                    if self.touched.insert((record, cell)) {
                        by_record.entry(record).or_default().push(cell);
                        added += 1;
                    }
                }
            }
        }

        let updates = by_record
            .into_iter()
            .map(|(record, cells)| {
                let mut value = db.record(record).to_vec();
                for cell in cells {
                    value[cell as usize] = bump(value[cell as usize], plaintext_bits);
                }
                Update {
                    index: record,
                    value,
                }
            })
            .collect();
        (updates, added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand_chacha::ChaCha20Rng;

    fn small_db(num_records: u32, w: u32, pb: u32) -> (Database, Layout) {
        let layout = Layout::new(num_records, w, 1).unwrap();
        let cells: Vec<u32> = (0..num_records * w).map(|i| i % (1 << pb)).collect();
        let db = Database::from_records(layout, &cells, pb).unwrap();
        (db, layout)
    }

    #[test]
    fn k_cells_batch_changes_exactly_k_per_op() {
        let (db, layout) = small_db(20, 10, 8);
        let mut rng = ChaCha20Rng::seed_from_u64(1);
        for spread in [Spread::Uniform, Spread::Records] {
            let batch = k_cells_batch(&db, layout, 8, 6, 3, spread, &mut rng);
            assert_eq!(batch.len(), 6, "spread={spread:?}");
            for op in &batch {
                let before = db.record(op.index);
                let changed = before
                    .iter()
                    .zip(op.value.iter())
                    .filter(|(a, b)| a != b)
                    .count();
                assert_eq!(changed, 3, "spread={spread:?} op={op:?}");
            }
        }
    }

    /// The Zipf law is skewed, seeded, stays in range, and its batches change
    /// real cells (every op's value differs from the database's).
    #[test]
    fn zipf_cells_batch_is_skewed_seeded_and_changes_real_cells() {
        let (db, layout) = small_db(64, 10, 8);
        let zipf = ZipfCells::new(layout);
        let mut a = ChaCha20Rng::seed_from_u64(5);
        let mut b = ChaCha20Rng::seed_from_u64(5);
        assert_eq!(
            zipf_cells_batch(&db, 8, 20, 2, &zipf, &mut a),
            zipf_cells_batch(&db, 8, 20, 2, &zipf, &mut b)
        );
        let mut hits = std::collections::HashMap::new();
        let mut rng = ChaCha20Rng::seed_from_u64(6);
        for _ in 0..4_000 {
            let (r, c) = zipf.draw(&mut rng);
            assert!(r < 64 && c < 10);
            *hits.entry((r, c)).or_insert(0u32) += 1;
        }
        let top = hits.values().copied().max().unwrap();
        let median = {
            let mut v: Vec<u32> = hits.values().copied().collect();
            v.sort_unstable();
            v[v.len() / 2]
        };
        assert!(top > 10 * median, "top {top} median {median}");
        let batch = zipf_cells_batch(&db, 8, 20, 2, &zipf, &mut rng);
        assert!(!batch.is_empty());
        for op in &batch {
            assert!(db.record(op.index) != op.value.as_slice());
        }
    }

    #[test]
    fn full_record_batch_changes_all_cells() {
        let (db, layout) = small_db(10, 5, 8);
        let mut rng = ChaCha20Rng::seed_from_u64(2);
        let batch = full_record_batch(&db, layout, 8, 4, Spread::Uniform, &mut rng);
        assert_eq!(batch.len(), 4);
        for op in &batch {
            let before = db.record(op.index);
            assert!(before.iter().zip(op.value.iter()).all(|(a, b)| a != b));
        }
    }

    /// Every entry lands inside the hot set, every op changes exactly `k`
    /// cells, and repeated batches revisit the same cells: the distinct
    /// cells touched over many batches never exceed the hot set's size.
    #[test]
    fn hot_k_cells_batch_stays_in_the_hot_set_and_repeats() {
        let (mut db, layout) = small_db(64, 10, 8);
        let mut rng = ChaCha20Rng::seed_from_u64(3);
        let hot = HotSet::draw(layout, 8, 4, &mut rng);
        assert_eq!(hot.records.len(), 8);
        assert_eq!(hot.cells(), 32);
        let mut touched = HashSet::new();
        let mut entries = 0usize;
        for _ in 0..20 {
            let batch = hot_k_cells_batch(&db, 8, 5, 2, &hot, &mut rng);
            assert_eq!(batch.len(), 5);
            for op in &batch {
                assert!(hot.records.contains(&op.index), "op={op:?}");
                let before = db.record(op.index);
                let changed: Vec<usize> = before
                    .iter()
                    .zip(op.value.iter())
                    .enumerate()
                    .filter(|(_, (a, b))| a != b)
                    .map(|(cell, _)| cell)
                    .collect();
                assert_eq!(changed.len(), 2, "op={op:?}");
                assert!(changed.iter().all(|&c| c < 4), "op={op:?}");
                for cell in changed {
                    touched.insert((op.index, cell));
                    entries += 1;
                }
            }
            for op in &batch {
                db.record_mut(op.index).copy_from_slice(&op.value);
            }
        }
        assert!(touched.len() <= hot.cells());
        assert!(entries > 2 * touched.len(), "cells must change repeatedly");
    }

    #[test]
    fn records_spread_touches_contiguous_records_from_zero() {
        let (db, layout) = small_db(10, 5, 8);
        let mut rng = ChaCha20Rng::seed_from_u64(3);
        let batch = full_record_batch(&db, layout, 8, 4, Spread::Records, &mut rng);
        let mut indices: Vec<u32> = batch.iter().map(|u| u.index).collect();
        indices.sort_unstable();
        assert_eq!(indices, vec![0, 1, 2, 3]);
    }

    #[test]
    fn growing_staleness_reaches_exact_target_and_never_repeats_a_cell() {
        let (db, layout) = small_db(50, 20, 8);
        let mut rng = ChaCha20Rng::seed_from_u64(4);
        for spread in [Spread::Uniform, Spread::Records] {
            let mut g = GrowingStaleness::new();
            let mut db_state = db.clone();
            let mut total = 0usize;
            for target_delta in [10, 5, 37, 1, 200] {
                let (updates, added) = g.grow(&db_state, layout, 8, target_delta, spread, &mut rng);
                total += added;
                assert_eq!(g.touched_len(), total, "spread={spread:?}");
                for u in &updates {
                    db_state.record_mut(u.index).copy_from_slice(&u.value);
                }
            }
            assert_eq!(total, 10 + 5 + 37 + 1 + 200);
        }
    }

    #[test]
    fn growing_staleness_clamps_at_capacity() {
        let (db, layout) = small_db(4, 3, 8); // capacity = 12
        let mut rng = ChaCha20Rng::seed_from_u64(5);
        let mut g = GrowingStaleness::new();
        let (_updates, added) = g.grow(&db, layout, 8, 1000, Spread::Uniform, &mut rng);
        assert_eq!(added, 12);
        let (_updates2, added2) = g.grow(&db, layout, 8, 5, Spread::Uniform, &mut rng);
        assert_eq!(added2, 0, "already at capacity, nothing left to add");
    }

    #[test]
    fn log_grid_is_bounded_sorted_and_deduplicated() {
        for max_c in [0usize, 1, 5, 100, 9_292_200] {
            let grid = log_grid(max_c, 12);
            assert_eq!(grid[0], 0, "max_c={max_c}");
            assert_eq!(*grid.last().unwrap(), max_c, "max_c={max_c}");
            assert!(grid.iter().all(|&c| c <= max_c), "max_c={max_c}: {grid:?}");
            let mut sorted = grid.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(grid, sorted, "max_c={max_c}: not sorted/deduplicated");
        }
    }
}
