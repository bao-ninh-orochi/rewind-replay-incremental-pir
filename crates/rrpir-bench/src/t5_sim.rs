//! The pin-policy simulator and offline optimum (paper §8.2; T5).
//!
//! # Purpose
//!
//! §8.2 casts moving the pin as ski rental: each query pays `Rewind` a rent
//! of at most `|supp F|`, and a local patch buys the staleness down to zero
//! for `n·|supp F|`. This module is a pure, crypto-free implementation of
//! exactly that cost model over an abstract event trace (a sequence of
//! batches — lists of changed "cells", opaque integers standing in for
//! `(record, cell)` — and queries), so T5 can compare the *real*
//! `rrpir_uipir::policy` rule implementations against each other and
//! against the offline optimum by exact counts alone, with no LWE math
//! anywhere in the loop.
//!
//! [`simulate_policy`] drives one [`rrpir_uipir::PinPolicy`] over one
//! [`Trace`] using the model's own accounting (patch = `n·|supp F|` at a
//! move, rent = `|supp F|` at a query) — the same trait object
//! `rrpir-uipir` ships, not a re-implementation of the rule, so a
//! comparison here says something about the real code. [`opt_dp`] is the
//! normative `O(T²)` dynamic program over move boundaries; a brute-force
//! reference (enumerate every subset of boundaries, `T ≤ 14`) lives in this
//! module's test suite as an independent check of the same model.
//!
//! # Design / architecture
//!
//! A cell's value is never actually decoded or bounded by a plaintext
//! modulus here — this is combinatorics, not cryptography — so cell ids
//! and values are both plain integers, and "the database at boundary `b`"
//! is a sparse `HashMap` from cell id to its latest written value (absent =
//! never written, which compares unequal to every real value, so a cell's
//! very first write is always "changed"). A write that lands back on the
//! *pinned* value removes that cell from the current support, exactly
//! mirroring `Staleness`'s own "a delta back to zero drops the entry"
//! behaviour (`crate::staleness::Staleness::set` in `rrpir-uipir`) — this
//! module does not assume supports only grow.
//!
//! # Complexity
//!
//! [`simulate_policy`]: `O(T)` (amortised `HashMap`/`HashSet` operations).
//! [`opt_dp`]: `O(T²)`, per the plan's normative DP: the outer loop over the
//! candidate pin boundary `a` maintains the database state at `a`
//! incrementally (one more event applied per outer step, never
//! recomputed), and the inner sweep over `b` maintains the support and rent
//! relative to `a` incrementally too — no snapshot is ever cloned.
//!
//! # Related files
//!
//! - `benches/t5_pin_policy.rs` — the only consumer.
//! - `rrpir_uipir::policy` — `PinPolicy`, `PublicStaleness`, `PolicyEvent`,
//!   `Decision`, `OpCounts`, and the four rule implementations this module
//!   drives.

use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha20Rng;
use rrpir_uipir::{Decision, OpCounts, PinPolicy, PolicyEvent, PublicStaleness};
use std::collections::{HashMap, HashSet};

/// One event of a [`Trace`]: a batch of cell writes (`(cell id, new
/// value)`, one entry per changed cell — a canonical, deduplicated list,
/// mirroring a real `Transcript`'s own invariant), or a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TraceEvent {
    /// A batch that writes each listed cell to its paired value.
    Batch(Vec<(u32, i64)>),
    /// A query (the client pays `Rewind`'s rent, then may move its pin).
    Query,
}

/// An ordered sequence of [`TraceEvent`]s — the input [`simulate_policy`]
/// and [`opt_dp`] both consume.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trace {
    /// The events, in order. Boundary `b` (the paper's notation) is the
    /// state after `events[0..b]` — i.e. after processing `events[b-1]`.
    pub events: Vec<TraceEvent>,
}

/// One named trace generator's output: `single_cell` (paper §8.2's
/// 2-competitive case), `q` queries after one batch that changes one cell,
/// never touched again.
pub fn single_cell(q: usize) -> Trace {
    let mut events = vec![TraceEvent::Batch(vec![(0, 1)])];
    events.extend(std::iter::repeat_n(TraceEvent::Query, q));
    Trace { events }
}

/// `one_new_cell_per_query`: a batch introducing one brand-new, never
/// -reused cell before every one of `q` queries (§8.2: "fires after about
/// `2n` when one new cell changes per query").
pub fn one_new_cell_per_query(q: usize) -> Trace {
    let mut events = Vec::with_capacity(2 * q);
    for i in 0..q {
        events.push(TraceEvent::Batch(vec![(i as u32, 1)]));
        events.push(TraceEvent::Query);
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
        events.push(TraceEvent::Query);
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
        events.push(TraceEvent::Query);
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
        events.push(TraceEvent::Query);
    }
    Trace { events }
}

/// The result of [`simulate_policy`]: online cost and exact counts, in the
/// same shape T1/F1 report so every bench in this crate reads alike.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimResult {
    /// Total cost under the model: `n·|supp F|` at each move, `|supp F|` at
    /// each query.
    pub total_cost: u64,
    /// Exact multiply-add / addition counts (`rrpir_uipir::OpCounts`).
    pub counts: OpCounts,
    /// Number of times the policy moved the pin.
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
}

/// Running state [`simulate_policy`] threads through one trace.
struct SimState {
    /// The database's value at the current pin, for every cell the pin has
    /// ever seen (absent = never written at the pin).
    state_at_pin: HashMap<u32, i64>,
    /// Writes since the pin, latest value per cell — merged into
    /// `state_at_pin` on a move.
    since_pin: HashMap<u32, i64>,
    /// The current support `supp F`: cells whose `since_pin` value differs
    /// from `state_at_pin`.
    changed: HashSet<u32>,
    batches_since_pin: u32,
    counts: OpCounts,
    total_cost: u64,
    pin_moves: u32,
    first_move_at: Option<usize>,
    first_move_query: Option<u32>,
}

impl SimState {
    fn new() -> Self {
        Self {
            state_at_pin: HashMap::new(),
            since_pin: HashMap::new(),
            changed: HashSet::new(),
            batches_since_pin: 0,
            counts: OpCounts::default(),
            total_cost: 0,
            pin_moves: 0,
            first_move_at: None,
            first_move_query: None,
        }
    }

    fn public_staleness(&self, n: u32) -> PublicStaleness {
        PublicStaleness {
            support: self.changed.len(),
            lwe_dim: n,
            batches_since_pin: self.batches_since_pin,
        }
    }

    /// Fold one write into `F` (paper §4's `StalenessUpdate`, restated over
    /// this module's abstract cells): a value equal to the pinned one drops
    /// the entry, any other value sets it.
    fn apply_write(&mut self, cell: u32, value: i64) {
        self.since_pin.insert(cell, value);
        if self.state_at_pin.get(&cell).copied() == Some(value) {
            self.changed.remove(&cell);
        } else {
            self.changed.insert(cell);
        }
    }

    /// Move the pin: pay `n·|supp F|`, fold `since_pin` into `state_at_pin`,
    /// reset `F`.
    fn move_pin(&mut self, boundary: usize, queries: u32, n: u32, policy: &mut impl PinPolicy) {
        let support = self.changed.len() as u64;
        let patch_cost = u64::from(n) * support;
        self.total_cost += patch_cost;
        self.counts.patch += patch_cost;
        for (&cell, &value) in &self.since_pin {
            self.state_at_pin.insert(cell, value);
        }
        self.since_pin.clear();
        self.changed.clear();
        self.batches_since_pin = 0;
        policy.pin_moved();
        self.pin_moves += 1;
        self.first_move_at.get_or_insert(boundary);
        self.first_move_query.get_or_insert(queries);
    }
}

/// Drive `policy` over `trace` under the paper's §8.2 cost model: every
/// batch is folded into `F` (`StalenessUpdate`, always paid, by every
/// policy) and offered to the policy as [`PolicyEvent::Batch`]; every query
/// pays rent `|supp F|` (charged before the after-query observation, so a
/// move the policy makes *at* that query is priced against the support the
/// query actually paid), bracketed by [`PolicyEvent::BeforeQuery`] and
/// [`PolicyEvent::AfterQuery`]; any [`Decision::MovePin`] pays
/// `n·|supp F|` immediately and resets `F`.
pub fn simulate_policy(trace: &Trace, n: u32, policy: &mut impl PinPolicy) -> SimResult {
    let mut st = SimState::new();
    let mut queries = 0u32;

    for (i, event) in trace.events.iter().enumerate() {
        let boundary = i + 1;
        match event {
            TraceEvent::Batch(writes) => {
                for &(cell, value) in writes {
                    st.apply_write(cell, value);
                }
                st.batches_since_pin += 1;
                st.counts.maintain += writes.len() as u64;
                let decision = policy.observe(
                    PolicyEvent::Batch {
                        entries: writes.len(),
                    },
                    st.public_staleness(n),
                );
                if decision == Decision::MovePin {
                    st.move_pin(boundary, queries, n, policy);
                }
            }
            TraceEvent::Query => {
                queries += 1;
                let before = policy.observe(PolicyEvent::BeforeQuery, st.public_staleness(n));
                if before == Decision::MovePin {
                    st.move_pin(boundary, queries, n, policy);
                }
                let rent = st.changed.len() as u64;
                st.total_cost += rent;
                st.counts.rewind += rent;
                let after = policy.observe(PolicyEvent::AfterQuery, st.public_staleness(n));
                if after == Decision::MovePin {
                    st.move_pin(boundary, queries, n, policy);
                }
            }
        }
    }

    SimResult {
        total_cost: st.total_cost,
        counts: st.counts,
        pin_moves: st.pin_moves,
        first_move_at: st.first_move_at,
        first_move_query: st.first_move_query,
        queries,
    }
}

/// The offline optimum (paper's normative DP, restated in this crate's
/// plan): `best[0] = 0`, `best[b] = min_{a<b}(best[a] + rent(a,b) +
/// n·S(a,b))`, `OPT = min_{a<=T}(best[a] + rent(a,T))` (the last segment is
/// never patched). The outer loop over `a` maintains the database state at
/// `a` incrementally (one more event folded in per outer step, never
/// recomputed); the inner sweep over `b` maintains `S(a,b)`/`rent(a,b)`
/// incrementally too.
///
/// # Performance
///
/// `S(a,b)`'s cell universe is small integers assigned by this crate's own
/// trace generators, so the inner sweep's per-cell state (`support`: is
/// this cell currently in `supp F` relative to `a`?) is a generation
/// -tagged `Vec` rather than a `HashMap`/`HashSet`: `changed_gen[cell] ==
/// sweep_id` means "in the support for the sweep currently running",
/// letting a new outer iteration "clear" the whole structure in `O(1)` (one
/// counter bump) instead of `O(universe)` — at `T` in the tens of thousands
/// (paper-scale traces), the `O(T²)` DP would otherwise spend most of its
/// time hashing. `state_at_a` (the persistent database state, which is
/// never cleared, only ever extended) stays a plain sentinelled `Vec` for
/// the same reason.
pub fn opt_dp(trace: &Trace, n: u32) -> u64 {
    let t = trace.events.len();
    let universe = trace
        .events
        .iter()
        .filter_map(|e| match e {
            TraceEvent::Batch(writes) => writes.iter().map(|&(cell, _)| cell).max(),
            TraceEvent::Query => None,
        })
        .max()
        .map(|m| m as usize + 1)
        .unwrap_or(0);

    /// Sentinel for "never written" in `state_at_a` — safe as long as no
    /// trace ever legitimately writes this value (this crate's generators
    /// only ever write small non-negative values).
    const UNSET: i64 = i64::MIN;

    let mut best = vec![u64::MAX; t + 1];
    best[0] = 0;

    let mut state_at_a = vec![UNSET; universe];
    let mut changed_gen = vec![0u32; universe];
    let mut sweep_id = 0u32;
    let mut opt = u64::MAX;

    for a in 0..=t {
        if a > 0
            && let TraceEvent::Batch(writes) = &trace.events[a - 1]
        {
            for &(cell, value) in writes {
                state_at_a[cell as usize] = value;
            }
        }
        debug_assert_ne!(best[a], u64::MAX, "best[a] must already be finalized");

        sweep_id += 1; // O(1) "clear" of changed_gen relative to this a.
        let mut support: u64 = 0;
        let mut rent: u64 = 0;
        for (b, event) in trace.events.iter().enumerate().skip(a) {
            match event {
                TraceEvent::Batch(writes) => {
                    for &(cell, value) in writes {
                        let idx = cell as usize;
                        let currently_in_support = changed_gen[idx] == sweep_id;
                        let matches_pin = state_at_a[idx] == value;
                        if matches_pin {
                            if currently_in_support {
                                changed_gen[idx] = 0; // never equals a future sweep_id
                                support -= 1;
                            }
                        } else if !currently_in_support {
                            changed_gen[idx] = sweep_id;
                            support += 1;
                        }
                    }
                }
                TraceEvent::Query => {
                    rent += support;
                }
            }
            let boundary = b + 1;
            let candidate = best[a] + rent + u64::from(n) * support;
            if candidate < best[boundary] {
                best[boundary] = candidate;
            }
        }
        opt = opt.min(best[a] + rent);
    }

    opt
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rrpir_uipir::BreakEven;

    /// Independent reference: materialize every boundary's full snapshot
    /// and enumerate every subset of `{1..=T}` as the move boundaries,
    /// evaluating the cost directly from the definition — a different code
    /// path from `opt_dp`'s incremental sweep, per the plan's requirement
    /// for a brute force that is not just `opt_dp` restated.
    fn brute_force_opt(trace: &Trace, n: u32) -> u64 {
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

        let support = |a: usize, b: usize| -> u64 {
            let da = &snapshots[a];
            let db = &snapshots[b];
            db.iter()
                .filter(|&(cell, value)| da.get(cell) != Some(value))
                .count() as u64
        };

        let query_boundaries: Vec<usize> = trace
            .events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, TraceEvent::Query))
            .map(|(i, _)| i + 1)
            .collect();

        let mut best_overall = u64::MAX;
        for mask in 0u32..(1u32 << t) {
            let mut boundaries = vec![0usize];
            for i in 0..t {
                if mask & (1 << i) != 0 {
                    boundaries.push(i + 1);
                }
            }

            let mut cost = 0u64;
            for pair in boundaries.windows(2) {
                cost += u64::from(n) * support(pair[0], pair[1]);
            }
            for &q in &query_boundaries {
                let m = boundaries
                    .iter()
                    .rev()
                    .find(|&&b| b < q)
                    .copied()
                    .unwrap_or(0);
                cost += support(m, q);
            }
            best_overall = best_overall.min(cost);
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
                    TraceEvent::Query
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
            prop_assert_eq!(opt_dp(&trace, n), brute_force_opt(&trace, n));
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
            let online = simulate_policy(&trace, n, &mut policy).total_cost;
            let opt = opt_dp(&trace, n);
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
        // Horizon 12 batches, one query every 3: 4 queries, 16 events.
        assert_eq!(rare_queries(12, 3, 1).events.len(), 16);
    }

    /// `first_move_query` counts queries, `first_move_at` events: with one
    /// new cell before every query, the break-even rule first fires at
    /// query `2n-1` (rent `q(q+1)/2` reaches price `n*q`), which is event
    /// `2(2n-1)` of the interleaved trace.
    #[test]
    fn first_move_is_reported_in_queries_and_in_events() {
        let n = 5u32;
        let trace = one_new_cell_per_query(40);
        let result = simulate_policy(&trace, n, &mut BreakEven::new());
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
        let result = simulate_policy(&trace, n, &mut BreakEven::new());
        assert_eq!(result.queries, n / 4);
        assert_eq!(result.pin_moves, 0);
        assert_eq!(result.first_move_query, None);
    }
}
