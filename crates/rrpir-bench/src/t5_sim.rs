//! The pin-policy simulator and offline optimum (paper §8.2; T5, T7 ops mode).
//!
//! # Purpose
//!
//! §8.2 casts moving the pin as ski rental: each query pays `Rewind` a rent
//! per stale cell it touches, and a local patch buys the staleness down to
//! zero for `n` multiply-adds per cell. This module is a pure, crypto-free
//! implementation of exactly that cost model over an abstract event trace (a
//! sequence of batches — lists of changed "cells", opaque integers standing
//! in for `(record, cell)` — and queries), so T5 and T7's ops mode can
//! compare the *real* `rrpir_uipir::policy` rule implementations against
//! each other and against the offline optimum by exact counts alone, with no
//! LWE math anywhere in the loop. The per-cell rule `BE(θ)` and the
//! per-cell optimum live next door in [`crate::cell_sim`].
//!
//! [`simulate_policy`] drives one [`rrpir_uipir::PinPolicy`] over one event
//! slice using the model's accounting — the same trait object
//! `rrpir-uipir` ships, not a re-implementation of the rule, so a
//! comparison here says something about the real code. [`opt_dp`] is the
//! normative `O(T²)` dynamic program over whole-state move boundaries; a
//! brute-force reference (every subset of boundaries, `T ≤ 14`) lives in
//! this module's test suite as an independent check of the same model.
//!
//! # Design / architecture
//!
//! **Events.** [`Trace`] owns events ([`TraceEvent`]); the engines read a
//! borrowed view ([`Ev`]) so T7 can build the event list for a week of
//! blocks without copying 17 M entries per query setting. A [`Ev::Query`]
//! carries the queried record's residue class (`record mod ℓ`).
//!
//! **Which cells a query touches (the layout parameter `ℓ`).** A [`Model`]
//! has a [`TouchModel`]. With [`TouchModel::Restricted`] and `ℓ > 1` (the
//! SimplePIR client's restricted `Rewind`) a query pays rent only for the
//! stale cells of its residue class, `cell mod ℓ` standing in for `record
//! mod ℓ`; with [`TouchModel::Full`] or `ℓ = 1` it pays for every stale
//! cell. The shipped [`rrpir_uipir::BreakEven`] policy sees only the public
//! `|supp F|`, so it accrues the *full* support as rent whatever the client
//! actually pays: the simulator charges the restricted rent but lets the
//! policy decide on what it can see, which is what the real client does.
//!
//! **Units and weight (per-account aggregation).** The engines work on
//! "units" that change and are touched together. A [`Model`] has a
//! `weight`: the number of cells in one unit. All counts and costs are
//! `weight ×` the per-unit figure. T7 sets `weight = k` (the balance cells
//! of an account always change together, so per-account counters times `k`
//! are exact) and never materialises a cell that does not change.
//!
//! **Cancellation.** A cell's value is a plain integer; "the database at the
//! pin" is a dense array (absent = never written, which compares unequal to
//! every value, so a cell's first write is always "changed"). A write that
//! lands back on the *pinned* value removes the cell from the support,
//! mirroring `Staleness`'s "a delta back to zero drops the entry" — the
//! whole-state engine and [`opt_dp`] use these *net* semantics. The per-cell
//! engine and optimum use the stale-until-settled ("cancel-free") model of
//! N1 R2, the one the real `BE(θ)` counts in (see [`crate::cell_sim`]). The
//! trace model of T7 gives every change a fresh value, so there the two
//! coincide.
//!
//! # Complexity
//!
//! [`simulate_policy`]: `O(T + writes)`. [`opt_dp`]: `O(boundaries ×
//! writes)`: the outer loop over the candidate pin boundary `a` maintains
//! the state at `a` incrementally and the inner sweep over `b` maintains the
//! support and rent relative to `a` incrementally too — no snapshot is ever
//! cloned. Callers gate it with [`opt_dp_work`].
//!
//! # Related files
//!
//! - [`crate::cell_sim`] — per-cell `BE(θ)`, the per-cell optimum, [`crate::cell_sim::Rule`].
//! - `benches/t5_pin_policy.rs`, `benches/t7_trace.rs` — the consumers.
//! - `rrpir_uipir::policy` — `PinPolicy`, `PublicStaleness`, `PolicyEvent`,
//!   `Decision`, `OpCounts`.

use rand::{Rng, RngExt, SeedableRng};
use rand_chacha::ChaCha20Rng;
use rrpir_uipir::{Decision, OpCounts, PinPolicy, PolicyEvent, PublicStaleness, TouchModel};

/// One event of a [`Trace`]: a batch of cell writes (`(cell id, new
/// value)`, one entry per changed cell — a canonical, deduplicated list,
/// mirroring a real `Transcript`'s own invariant), or a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TraceEvent {
    /// A batch that writes each listed cell to its paired value.
    Batch(Vec<(u32, i64)>),
    /// A query (the client pays `Rewind`'s rent, then may move its pin) for
    /// a record of residue class `class` (`record mod ℓ`; ignored when the
    /// model touches every stale cell).
    Query {
        /// The queried record's residue class.
        class: u32,
    },
}

/// A borrowed event: what the engines read ([`Trace::view`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ev<'a> {
    /// A batch of `(cell id, new value)` writes.
    Batch(&'a [(u32, i64)]),
    /// A query of residue class `class`.
    Query {
        /// The queried record's residue class.
        class: u32,
    },
}

/// An ordered sequence of [`TraceEvent`]s — the input [`simulate_policy`]
/// and [`opt_dp`] both consume (through [`Trace::view`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trace {
    /// The events, in order. Boundary `b` (the paper's notation) is the
    /// state after `events[0..b]` — i.e. after processing `events[b-1]`.
    pub events: Vec<TraceEvent>,
}

impl Trace {
    /// The borrowed event list the engines take.
    pub fn view(&self) -> Vec<Ev<'_>> {
        self.events
            .iter()
            .map(|e| match e {
                TraceEvent::Batch(w) => Ev::Batch(w),
                TraceEvent::Query { class } => Ev::Query { class: *class },
            })
            .collect()
    }

    /// Give every query a residue class drawn uniformly from `0..ell`
    /// (seeded), the index model of a client that queries uniformly random
    /// records. With `ell <= 1` every class is `0` and no randomness is
    /// consumed.
    #[must_use]
    pub fn with_query_classes(mut self, ell: u32, seed: u64) -> Self {
        let mut rng = ChaCha20Rng::seed_from_u64(seed ^ 0x5EED_C1A5);
        for e in &mut self.events {
            if let TraceEvent::Query { class } = e {
                *class = if ell <= 1 { 0 } else { rng.next_u32() % ell };
            }
        }
        self
    }
}

/// The cost model's parameters: what a query touches and what a unit is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    /// LWE dimension `n`: a settle costs `n` multiply-adds per cell, and the
    /// shipped policies decide on it.
    pub n: u32,
    /// Records per row `ℓ` of the layout (`1` for FrodoPIR).
    pub ell: u32,
    /// Cells per unit (see the module docs); `1` for T5.
    pub weight: u32,
    /// Which stale cells a query rents.
    pub touch: TouchModel,
}

impl Model {
    /// The pre-ℓ model of the paper's §8.2: unit weight, every stale cell
    /// touched by every query.
    pub fn full(n: u32) -> Self {
        Self {
            n,
            ell: 1,
            weight: 1,
            touch: TouchModel::Full,
        }
    }

    /// Number of touch groups (`ℓ` for the restricted model, else `1`).
    pub(crate) fn groups(&self) -> usize {
        match self.touch {
            TouchModel::Restricted => self.ell.max(1) as usize,
            TouchModel::Full => 1,
        }
    }

    /// The touch group of a cell or unit id.
    pub(crate) fn group_of_cell(&self, cell: u32) -> usize {
        match self.touch {
            TouchModel::Restricted => (cell % self.ell.max(1)) as usize,
            TouchModel::Full => 0,
        }
    }

    /// The touch group of a query's class.
    pub(crate) fn group_of_query(&self, class: u32) -> usize {
        self.group_of_cell(class)
    }
}

/// A price triple `(π_F, π_R, π_S)` per cell: one `F` entry added, one
/// stale cell rented by one query, one cell settled. [`Price::madds`] is the
/// paper's multiply-add triple `(0, 1, n)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
    /// Adding one transcript entry into `F`.
    pub maintain: f64,
    /// One query rewinding one stale cell.
    pub rewind: f64,
    /// Settling one cell.
    pub settle: f64,
}

impl Price {
    /// Multiply-adds: `(0, 1, n)`.
    pub fn madds(n: u32) -> Self {
        Self {
            maintain: 0.0,
            rewind: 1.0,
            settle: f64::from(n),
        }
    }
}

/// One named trace generator's output: `single_cell` (paper §8.2's
/// 2-competitive case), `q` queries after one batch that changes one cell,
/// never touched again.
pub fn single_cell(q: usize) -> Trace {
    let mut events = vec![TraceEvent::Batch(vec![(0, 1)])];
    events.extend(std::iter::repeat_n(TraceEvent::Query { class: 0 }, q));
    Trace { events }
}

/// `one_new_cell_per_query`: a batch introducing one brand-new, never
/// -reused cell before every one of `q` queries (§8.2: "fires after about
/// `2n` when one new cell changes per query").
pub fn one_new_cell_per_query(q: usize) -> Trace {
    let mut events = Vec::with_capacity(2 * q);
    for i in 0..q {
        events.push(TraceEvent::Batch(vec![(i as u32, 1)]));
        events.push(TraceEvent::Query { class: 0 });
    }
    Trace { events }
}

/// `random_non_returning`: before each of `q` queries, a batch introduces 1
/// to 3 brand-new cells (never reused, so the support only ever grows) —
/// the general, multi-cell analogue of `one_new_cell_per_query`.
pub fn random_non_returning(q: usize, seed: u64) -> Trace {
    let mut rng = ChaCha20Rng::seed_from_u64(seed);
    let mut events = Vec::with_capacity(2 * q);
    let mut next_cell = 0u32;
    for _ in 0..q {
        let count = 1 + rng.next_u32() % 3;
        let writes = (0..count)
            .map(|_| {
                let cell = next_cell;
                next_cell += 1;
                (cell, 1i64)
            })
            .collect();
        events.push(TraceEvent::Batch(writes));
        events.push(TraceEvent::Query { class: 0 });
    }
    Trace { events }
}

/// `hot_set_returning`: before each of `q` queries, one of `hot_size` fixed
/// cells (chosen uniformly at random) is rewritten to the next value of its
/// own 2-cycle — so, once a policy has moved its pin, a later write to the
/// same cell may land back on the pinned value and drop out of the
/// support, unlike the two non-returning traces above.
pub fn hot_set_returning(q: usize, hot_size: u32, seed: u64) -> Trace {
    let hot_size = hot_size.max(1);
    let mut rng = ChaCha20Rng::seed_from_u64(seed);
    let mut cycle_pos = vec![0u32; hot_size as usize];
    let mut events = Vec::with_capacity(2 * q);
    for _ in 0..q {
        let cell = rng.next_u32() % hot_size;
        cycle_pos[cell as usize] += 1;
        let value = i64::from(cycle_pos[cell as usize] % 2);
        events.push(TraceEvent::Batch(vec![(cell, value)]));
        events.push(TraceEvent::Query { class: 0 });
    }
    Trace { events }
}

/// `rare_queries`: over a fixed horizon of `horizon` batches (each 1-3 new
/// cells), one query after every `batches_between` of them -- the same
/// stream of changes as the query-per-batch traces, seen by a client that
/// queries `batches_between` times less often (§8.2: the rule "hardly ever
/// fires for a client that queries rarely"). The horizon, not the query
/// count, is held fixed: the break-even rule counts rent per query, so a
/// rare client reaches its firing point (about `2n` queries on a
/// non-returning stream) only after `batches_between` times as long.
pub fn rare_queries(horizon: usize, batches_between: usize, seed: u64) -> Trace {
    let batches_between = batches_between.max(1);
    let q = horizon / batches_between;
    let mut rng = ChaCha20Rng::seed_from_u64(seed);
    let mut events = Vec::with_capacity(q * (batches_between + 1));
    let mut next_cell = 0u32;
    for _ in 0..q {
        for _ in 0..batches_between {
            let count = 1 + rng.next_u32() % 3;
            let writes = (0..count)
                .map(|_| {
                    let cell = next_cell;
                    next_cell += 1;
                    (cell, 1i64)
                })
                .collect();
            events.push(TraceEvent::Batch(writes));
        }
        events.push(TraceEvent::Query { class: 0 });
    }
    Trace { events }
}

/// A Zipf-like workload over a universe of `cells` cells: before each of `q`
/// queries a batch of `per_batch` distinct cells is drawn with probability
/// proportional to `1/rank` (exponent 1.0), each written to a fresh value
/// (so nothing cancels). Seeded; used by T5 as the skewed counterpart of
/// `hot-set-returning`.
pub fn zipf_changes(q: usize, cells: u32, per_batch: u32, seed: u64) -> Trace {
    let cells = cells.max(1);
    let per_batch = per_batch.clamp(1, cells);
    // Cumulative weights 1/(r+1): inverse-CDF sampling by binary search.
    let mut cum = Vec::with_capacity(cells as usize);
    let mut acc = 0.0f64;
    for r in 0..cells {
        acc += 1.0 / f64::from(r + 1);
        cum.push(acc);
    }
    let mut rng = ChaCha20Rng::seed_from_u64(seed ^ 0x21F7);
    let mut events = Vec::with_capacity(2 * q);
    for version in 1..=q as i64 {
        let mut ids: Vec<u32> = Vec::with_capacity(per_batch as usize);
        while ids.len() < per_batch as usize {
            let x = rng.random::<f64>() * acc;
            let id = cum.partition_point(|&c| c < x).min(cells as usize - 1) as u32;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        events.push(TraceEvent::Batch(
            ids.into_iter().map(|c| (c, version)).collect(),
        ));
        events.push(TraceEvent::Query { class: 0 });
    }
    Trace { events }
}

/// The result of a simulation: online cost and exact counts, in the same
/// shape T1/F1 report so every bench in this crate reads alike. Every count
/// is in *cells* (already multiplied by [`Model::weight`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimResult {
    /// Total multiply-add cost `rewind + patch` (the triple `(0, 1, n)`;
    /// `maintain` is excluded, as it is the same for every policy that
    /// keeps `F`).
    pub total_cost: u64,
    /// Exact counts: `maintain` = `F` entries added, `rewind` = stale cells
    /// rented by queries, `patch` = multiply-adds of the settles (`n` per
    /// settled cell).
    pub counts: OpCounts,
    /// Cells settled (whole-state moves settle `|supp F|` of them at once).
    pub settled_cells: u64,
    /// The largest `|supp F|` held at any point.
    pub peak_support: u64,
    /// Number of times the policy moved the (whole-state) pin; `0` for the
    /// per-cell rule.
    pub pin_moves: u32,
    /// Boundary index (1-indexed, i.e. "after this many events") of the
    /// first move, or `None` if the policy never moved.
    pub first_move_at: Option<usize>,
    /// Number of queries seen when the first move happened (the query's
    /// own ordinal if it moved at a query), or `None` if it never moved --
    /// the unit §8.2 states its "never before `n`" / "about `2n`" claims in.
    pub first_move_query: Option<u32>,
    /// Number of `Query` events in the trace.
    pub queries: u32,
    /// Of `settled_cells`, those settled by the storage guard
    /// ([`crate::cell_sim::Guard`]) rather than by a rule; `0` without one.
    pub guard_settled_cells: u64,
    /// Fresh hints the guard took ([`crate::cell_sim::Refill::Hint`]): each
    /// empties `F` at zero multiply-adds; `0` without a guard.
    pub fresh_hints: u64,
}

impl SimResult {
    /// `π_R · rewind + π_S · settled`: the rent-plus-settle cost the
    /// competitive ratio of N1 R2 is stated for.
    pub fn priced(&self, p: &Price) -> f64 {
        p.rewind * self.counts.rewind as f64 + p.settle * self.settled_cells as f64
    }

    /// [`SimResult::priced`] plus `π_F ·` the `F` entries maintained.
    pub fn priced_with_maintain(&self, p: &Price) -> f64 {
        self.priced(p) + p.maintain * self.counts.maintain as f64
    }
}

/// Number of cell ids a view can mention: one past the largest id.
pub fn universe(events: &[Ev<'_>]) -> usize {
    events
        .iter()
        .filter_map(|e| match e {
            Ev::Batch(writes) => writes.iter().map(|&(cell, _)| cell).max(),
            Ev::Query { .. } => None,
        })
        .max()
        .map_or(0, |m| m as usize + 1)
}

/// Sentinel for "never written": safe as long as no trace writes this value.
const UNSET: i64 = i64::MIN;

/// Running state [`simulate_policy`] threads through one trace.
struct SimState {
    model: Model,
    /// The database's value at the current pin (`UNSET` = never written).
    pinned: Vec<i64>,
    /// The latest value written since the pin (valid for cells in `written`).
    cur: Vec<i64>,
    /// Cells written since the pin, once each.
    written: Vec<u32>,
    in_written: Vec<bool>,
    /// Is the cell in the support `supp F`?
    stale: Vec<bool>,
    /// `|supp F|` per touch group, and in total.
    stale_per_group: Vec<u64>,
    stale_total: u64,
    batches_since_pin: u32,
    counts: OpCounts,
    total_cost: u64,
    settled: u64,
    peak: u64,
    pin_moves: u32,
    first_move_at: Option<usize>,
    first_move_query: Option<u32>,
}

impl SimState {
    fn new(model: Model, universe: usize) -> Self {
        Self {
            model,
            pinned: vec![UNSET; universe],
            cur: vec![UNSET; universe],
            written: Vec::new(),
            in_written: vec![false; universe],
            stale: vec![false; universe],
            stale_per_group: vec![0; model.groups()],
            stale_total: 0,
            batches_since_pin: 0,
            counts: OpCounts::default(),
            total_cost: 0,
            settled: 0,
            peak: 0,
            pin_moves: 0,
            first_move_at: None,
            first_move_query: None,
        }
    }

    fn weight(&self) -> u64 {
        u64::from(self.model.weight)
    }

    fn public_staleness(&self) -> PublicStaleness {
        PublicStaleness {
            support: (self.stale_total * self.weight()) as usize,
            lwe_dim: self.model.n,
            batches_since_pin: self.batches_since_pin,
        }
    }

    /// Fold one write into `F` (paper §4's `StalenessUpdate`, restated over
    /// this module's abstract cells): a value equal to the pinned one drops
    /// the entry, any other value sets it.
    fn apply_write(&mut self, cell: u32, value: i64) {
        let i = cell as usize;
        self.cur[i] = value;
        if !self.in_written[i] {
            self.in_written[i] = true;
            self.written.push(cell);
        }
        let g = self.model.group_of_cell(cell);
        let now_stale = self.pinned[i] != value;
        if now_stale && !self.stale[i] {
            self.stale[i] = true;
            self.stale_per_group[g] += 1;
            self.stale_total += 1;
        } else if !now_stale && self.stale[i] {
            self.stale[i] = false;
            self.stale_per_group[g] -= 1;
            self.stale_total -= 1;
        }
        self.peak = self.peak.max(self.stale_total);
    }

    /// Move the pin: pay `n` per stale cell, fold the writes since the pin
    /// into the pinned state, reset `F`.
    fn move_pin(&mut self, boundary: usize, queries: u32, policy: &mut impl PinPolicy) {
        let cells = self.stale_total * self.weight();
        self.total_cost += u64::from(self.model.n) * cells;
        self.counts.patch += u64::from(self.model.n) * cells;
        self.settled += cells;
        for &cell in &self.written {
            let i = cell as usize;
            self.pinned[i] = self.cur[i];
            self.in_written[i] = false;
            self.stale[i] = false;
        }
        self.written.clear();
        self.stale_per_group.fill(0);
        self.stale_total = 0;
        self.batches_since_pin = 0;
        policy.pin_moved();
        self.pin_moves += 1;
        self.first_move_at.get_or_insert(boundary);
        self.first_move_query.get_or_insert(queries);
    }
}

/// Drive `policy` over `events` under the paper's §8.2 cost model: every
/// batch is folded into `F` (`StalenessUpdate`, counted in `maintain` for
/// every policy) and offered to the policy as [`PolicyEvent::Batch`]; every
/// query pays rent for the stale cells it touches (`|supp F|` under
/// [`TouchModel::Full`] or `ℓ = 1`, the stale cells of its residue class
/// under [`TouchModel::Restricted`]), charged before the after-query
/// observation so a move the policy makes *at* that query is priced against
/// the support the query actually paid, bracketed by
/// [`PolicyEvent::BeforeQuery`] and [`PolicyEvent::AfterQuery`]; any
/// [`Decision::MovePin`] pays `n` per stale cell immediately and resets `F`.
/// The policy only ever sees the public `|supp F|`.
pub fn simulate_policy(events: &[Ev<'_>], model: &Model, policy: &mut impl PinPolicy) -> SimResult {
    let mut st = SimState::new(*model, universe(events));
    let w = st.weight();
    let mut queries = 0u32;

    for (i, event) in events.iter().enumerate() {
        let boundary = i + 1;
        match event {
            Ev::Batch(writes) => {
                for &(cell, value) in *writes {
                    st.apply_write(cell, value);
                }
                st.batches_since_pin += 1;
                st.counts.maintain += writes.len() as u64 * w;
                let decision = policy.observe(
                    PolicyEvent::Batch {
                        entries: writes.len() * w as usize,
                    },
                    st.public_staleness(),
                );
                if decision == Decision::MovePin {
                    st.move_pin(boundary, queries, policy);
                }
            }
            Ev::Query { class } => {
                queries += 1;
                let before = policy.observe(PolicyEvent::BeforeQuery, st.public_staleness());
                if before == Decision::MovePin {
                    st.move_pin(boundary, queries, policy);
                }
                let touched = match model.touch {
                    TouchModel::Full => st.stale_total,
                    TouchModel::Restricted => st.stale_per_group[model.group_of_query(*class)],
                };
                let rent = touched * w;
                st.total_cost += rent;
                st.counts.rewind += rent;
                let after = policy.observe(PolicyEvent::AfterQuery, st.public_staleness());
                if after == Decision::MovePin {
                    st.move_pin(boundary, queries, policy);
                }
            }
        }
    }

    SimResult {
        total_cost: st.total_cost,
        counts: st.counts,
        settled_cells: st.settled,
        peak_support: st.peak * w,
        pin_moves: st.pin_moves,
        first_move_at: st.first_move_at,
        first_move_query: st.first_move_query,
        queries,
        guard_settled_cells: 0,
        fresh_hints: 0,
    }
}

/// Inner-loop work of [`opt_dp`] on this event list: candidate boundaries
/// times total writes (a safe upper bound on what the `O(T²)` sweep does),
/// so a caller can refuse to run it where it would not finish.
pub fn opt_dp_work(events: &[Ev<'_>]) -> u64 {
    let writes: u64 = events
        .iter()
        .map(|e| match e {
            Ev::Batch(w) => w.len() as u64,
            Ev::Query { .. } => 0,
        })
        .sum();
    (events.len() as u64 + 1).saturating_mul(writes.max(1))
}

/// The whole-state offline optimum (paper's normative DP, priced): `best[0]
/// = 0`, `best[b] = min_{a<b}(best[a] + rent(a,b) + settle(a,b))`, `OPT =
/// min_{a<=T}(best[a] + rent(a,T))`, where a pin move at boundary `a`
/// settles every cell that differs from the pin, `rent(a,b)` is `π_R ·
/// weight ·` (the stale cells each query in `(a,b]` touches) and the settle
/// of `S` cells costs `π_S · weight · S` (the last segment is never
/// patched). Net semantics (see the module docs): a write back to the
/// pinned value leaves the support. Maintenance (`π_F`) is the same for
/// every strategy that keeps `F` and is not part of the optimum.
///
/// The outer loop over `a` maintains the database state at `a`
/// incrementally; the inner sweep maintains the support and the per-group
/// support relative to `a` incrementally too. Per-cell state is a
/// generation-tagged `Vec`, so a new outer iteration "clears" it in `O(1)`.
pub fn opt_dp(events: &[Ev<'_>], model: &Model, price: &Price) -> f64 {
    let t = events.len();
    let universe = universe(events);
    let w = f64::from(model.weight);
    let groups = model.groups();

    let mut best = vec![f64::INFINITY; t + 1];
    best[0] = 0.0;

    let mut state_at_a = vec![UNSET; universe];
    let mut changed_gen = vec![0u32; universe];
    let mut sweep_id = 0u32;
    let mut support_by_group = vec![0u64; groups];
    let mut opt = f64::INFINITY;

    for a in 0..=t {
        if a > 0
            && let Ev::Batch(writes) = &events[a - 1]
        {
            for &(cell, value) in *writes {
                state_at_a[cell as usize] = value;
            }
        }
        debug_assert!(best[a].is_finite(), "best[a] must already be finalized");

        sweep_id += 1; // O(1) "clear" of changed_gen relative to this a.
        support_by_group.fill(0);
        let mut support: u64 = 0;
        let mut rent: u64 = 0;
        for (b, event) in events.iter().enumerate().skip(a) {
            match event {
                Ev::Batch(writes) => {
                    for &(cell, value) in *writes {
                        let idx = cell as usize;
                        let g = model.group_of_cell(cell);
                        let currently_in_support = changed_gen[idx] == sweep_id;
                        let matches_pin = state_at_a[idx] == value;
                        if matches_pin {
                            if currently_in_support {
                                changed_gen[idx] = 0; // never equals a future sweep_id
                                support_by_group[g] -= 1;
                                support -= 1;
                            }
                        } else if !currently_in_support {
                            changed_gen[idx] = sweep_id;
                            support_by_group[g] += 1;
                            support += 1;
                        }
                    }
                }
                Ev::Query { class } => {
                    rent += match model.touch {
                        TouchModel::Full => support,
                        TouchModel::Restricted => support_by_group[model.group_of_query(*class)],
                    };
                }
            }
            let boundary = b + 1;
            let candidate =
                best[a] + w * (price.rewind * rent as f64 + price.settle * support as f64);
            if candidate < best[boundary] {
                best[boundary] = candidate;
            }
        }
        opt = opt.min(best[a] + w * price.rewind * rent as f64);
    }

    opt
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rrpir_uipir::BreakEven;
    use std::collections::HashMap;

    fn full(n: u32) -> Model {
        Model::full(n)
    }

    fn opt(trace: &Trace, n: u32) -> u64 {
        opt_dp(&trace.view(), &full(n), &Price::madds(n)).round() as u64
    }

    fn sim(trace: &Trace, n: u32, policy: &mut impl PinPolicy) -> SimResult {
        simulate_policy(&trace.view(), &full(n), policy)
    }

    /// Independent reference: materialize every boundary's full snapshot
    /// and enumerate every subset of `{1..=T}` as the move boundaries,
    /// evaluating the cost directly from the definition — a different code
    /// path from `opt_dp`'s incremental sweep. Handles `ℓ`-restricted
    /// touches: a query pays the differing cells of its own class.
    fn brute_force_opt(trace: &Trace, model: &Model, price: &Price) -> f64 {
        let t = trace.events.len();
        assert!(t <= 14, "brute force is exponential in T; keep traces tiny");

        let mut snapshots: Vec<HashMap<u32, i64>> = Vec::with_capacity(t + 1);
        snapshots.push(HashMap::new());
        for event in &trace.events {
            let mut next = snapshots.last().expect("just pushed").clone();
            if let TraceEvent::Batch(writes) = event {
                for &(cell, value) in writes {
                    next.insert(cell, value);
                }
            }
            snapshots.push(next);
        }

        // Cells differing between boundaries a and b, optionally restricted
        // to a touch group.
        let support = |a: usize, b: usize, group: Option<usize>| -> u64 {
            let da = &snapshots[a];
            let db = &snapshots[b];
            db.iter()
                .filter(|&(cell, value)| da.get(cell) != Some(value))
                .filter(|&(cell, _)| group.is_none_or(|g| model.group_of_cell(*cell) == g))
                .count() as u64
        };

        let queries: Vec<(usize, u32)> = trace
            .events
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match e {
                TraceEvent::Query { class } => Some((i + 1, *class)),
                TraceEvent::Batch(_) => None,
            })
            .collect();

        let mut best_overall = f64::INFINITY;
        for mask in 0u32..(1u32 << t) {
            let mut boundaries = vec![0usize];
            for i in 0..t {
                if mask & (1 << i) != 0 {
                    boundaries.push(i + 1);
                }
            }

            let mut cost = 0.0;
            for pair in boundaries.windows(2) {
                cost += price.settle * support(pair[0], pair[1], None) as f64;
            }
            for &(q, class) in &queries {
                let m = boundaries
                    .iter()
                    .rev()
                    .find(|&&b| b < q)
                    .copied()
                    .unwrap_or(0);
                let group = match model.touch {
                    TouchModel::Full => None,
                    TouchModel::Restricted => Some(model.group_of_query(class)),
                };
                cost += price.rewind * support(m, q, group) as f64;
            }
            best_overall = best_overall.min(cost * f64::from(model.weight));
        }
        best_overall
    }

    /// A small, deterministic, mixed-event trace generator for the
    /// property test below: a random interleaving of tiny batches (1-2
    /// cells drawn from a small universe, so some writes revisit and
    /// cancel) and queries, `T <= 14`.
    fn arbitrary_trace(spec: &[(bool, u8)]) -> Trace {
        let events = spec
            .iter()
            .map(|&(is_query, cell_and_value)| {
                if is_query {
                    TraceEvent::Query {
                        class: u32::from(cell_and_value),
                    }
                } else {
                    let cell = u32::from(cell_and_value % 4);
                    let value = i64::from(cell_and_value % 3); // small universe of values too, so reverts happen
                    TraceEvent::Batch(vec![(cell, value)])
                }
            })
            .collect();
        Trace { events }
    }

    proptest! {
        /// `opt_dp` must agree with the independent brute force on every
        /// small, mixed-event trace (batches and queries interleaved, a
        /// small cell/value universe so cancellations are exercised).
        #[test]
        fn opt_dp_matches_brute_force(
            spec in prop::collection::vec((any::<bool>(), any::<u8>()), 1..14),
            n in 1u32..10,
        ) {
            let trace = arbitrary_trace(&spec);
            let want = brute_force_opt(&trace, &full(n), &Price::madds(n));
            prop_assert!((opt_dp(&trace.view(), &full(n), &Price::madds(n)) - want).abs() < 1e-9);
        }

        /// The same with the restricted-touch model (`ℓ = 3`), unit weight
        /// 2, and an arbitrary time-like price triple.
        #[test]
        fn opt_dp_matches_brute_force_restricted_and_weighted(
            spec in prop::collection::vec((any::<bool>(), any::<u8>()), 1..14),
            rent in 1u32..5,
            settle in 1u32..40,
        ) {
            let trace = arbitrary_trace(&spec);
            let model = Model { n: 7, ell: 3, weight: 2, touch: TouchModel::Restricted };
            let price = Price { maintain: 0.0, rewind: f64::from(rent), settle: f64::from(settle) };
            let want = brute_force_opt(&trace, &model, &price);
            prop_assert!((opt_dp(&trace.view(), &model, &price) - want).abs() < 1e-9);
        }
    }

    /// §8.2: for a single changed cell, the break-even rule is exactly
    /// 2-competitive: analytically, `single_cell(q)` never fires before
    /// query `n` (rent reaches `n` only then), so the online cost is
    /// exactly `q` for `q<n` (pure rent, matching the never-patch offline
    /// choice) and exactly `2n` for `q>=n` (one patch at query `n`, then
    /// zero rent forever after); the offline optimum is `min(q,n)` (patch
    /// immediately, or never, whichever is cheaper) — so the ratio is
    /// exactly `1` below `n` and exactly `2` at or above it, not merely
    /// bounded by 2.
    #[test]
    fn single_cell_ratio_is_classical() {
        let n = 7u32;
        for q in [1usize, 3, 6, 7, 8, 20] {
            let trace = single_cell(q);
            let mut policy = BreakEven::new();
            let online = sim(&trace, n, &mut policy).total_cost;
            let opt = opt(&trace, n);
            assert_eq!(opt, (q as u64).min(u64::from(n)), "q={q}");
            let want_ratio = if (q as u32) < n { 1.0 } else { 2.0 };
            assert!(
                (online as f64 / opt as f64 - want_ratio).abs() < 1e-9,
                "q={q}: online={online} opt={opt} ratio != {want_ratio}"
            );
        }
    }

    #[test]
    fn generators_produce_the_expected_event_counts() {
        assert_eq!(single_cell(5).events.len(), 6);
        assert_eq!(one_new_cell_per_query(5).events.len(), 10);
        assert_eq!(random_non_returning(5, 1).events.len(), 10);
        assert_eq!(hot_set_returning(5, 3, 1).events.len(), 10);
        assert_eq!(zipf_changes(5, 50, 3, 1).events.len(), 10);
        // Horizon 12 batches, one query every 3: 4 queries, 16 events.
        assert_eq!(rare_queries(12, 3, 1).events.len(), 16);
    }

    /// The Zipf generator is skewed (rank 0 is far more frequent than rank
    /// 40), seeded, and its batches are canonical (sorted, distinct).
    #[test]
    fn zipf_changes_is_skewed_seeded_and_canonical() {
        let a = zipf_changes(400, 50, 2, 3);
        assert_eq!(a, zipf_changes(400, 50, 2, 3));
        let mut freq = [0u32; 50];
        for e in &a.events {
            if let TraceEvent::Batch(w) = e {
                assert!(w.windows(2).all(|p| p[0].0 < p[1].0));
                for &(c, _) in w {
                    freq[c as usize] += 1;
                }
            }
        }
        assert!(freq[0] > 3 * freq[40].max(1), "{freq:?}");
    }

    /// `first_move_query` counts queries, `first_move_at` events: with one
    /// new cell before every query, the break-even rule first fires at
    /// query `2n-1` (rent `q(q+1)/2` reaches price `n*q`), which is event
    /// `2(2n-1)` of the interleaved trace.
    #[test]
    fn first_move_is_reported_in_queries_and_in_events() {
        let n = 5u32;
        let trace = one_new_cell_per_query(40);
        let result = sim(&trace, n, &mut BreakEven::new());
        assert_eq!(result.first_move_query, Some(2 * n - 1));
        assert_eq!(result.first_move_at, Some(2 * (2 * n as usize - 1)));
    }

    /// On the same change stream, a client querying 16x less often never
    /// reaches the break-even point within a horizon of `4n` batches (it
    /// makes only `n/4` queries, far fewer than the ~`2n` the rule needs).
    #[test]
    fn rare_queries_hardly_ever_fire_within_the_horizon() {
        let n = 64u32;
        let trace = rare_queries(4 * n as usize, 16, 7);
        let result = sim(&trace, n, &mut BreakEven::new());
        assert_eq!(result.queries, n / 4);
        assert_eq!(result.pin_moves, 0);
        assert_eq!(result.first_move_query, None);
    }

    /// With `ℓ = 4` and restricted touches a query pays only the stale
    /// cells of its class; the same trace under full touches pays all.
    #[test]
    fn restricted_touches_charge_only_the_queried_class() {
        // Cells 0..8 change once; then 8 queries, two per class.
        let mut events = vec![TraceEvent::Batch((0..8).map(|c| (c, 1)).collect())];
        for q in 0..8u32 {
            events.push(TraceEvent::Query { class: q % 4 });
        }
        let trace = Trace { events };
        let restricted = Model {
            n: 1_000,
            ell: 4,
            weight: 1,
            touch: TouchModel::Restricted,
        };
        let r = simulate_policy(&trace.view(), &restricted, &mut rrpir_uipir::Never);
        assert_eq!(r.counts.rewind, 8 * 2, "2 stale cells per class, 8 queries");
        let f = simulate_policy(&trace.view(), &Model::full(1_000), &mut rrpir_uipir::Never);
        assert_eq!(f.counts.rewind, 8 * 8);
        assert_eq!(r.peak_support, 8);
        // Weight multiplies every count.
        let heavy = Model {
            weight: 3,
            ..restricted
        };
        let h = simulate_policy(&trace.view(), &heavy, &mut rrpir_uipir::Never);
        assert_eq!(h.counts.rewind, 3 * r.counts.rewind);
        assert_eq!(h.counts.maintain, 3 * 8);
        assert_eq!(h.peak_support, 3 * 8);
    }

    #[test]
    fn query_classes_are_seeded_and_uniform_enough() {
        let t = one_new_cell_per_query(400).with_query_classes(4, 9);
        assert_eq!(t, one_new_cell_per_query(400).with_query_classes(4, 9));
        let mut count = [0u32; 4];
        for e in &t.events {
            if let TraceEvent::Query { class } = e {
                count[*class as usize] += 1;
            }
        }
        assert!(count.iter().all(|&c| c > 60), "{count:?}");
        let flat = one_new_cell_per_query(5).with_query_classes(1, 9);
        assert!(
            flat.events
                .iter()
                .all(|e| !matches!(e, TraceEvent::Query { class } if *class != 0))
        );
    }
}
