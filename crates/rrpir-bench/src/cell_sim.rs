//! The per-cell break-even rule `BE(θ)` and the per-cell offline optimum, as
//! pure counting (N1 R2; T5, T7 ops mode).
//!
//! # Purpose
//!
//! [`crate::t5_sim`] simulates whole-state pin policies by driving the real
//! `rrpir_uipir::PinPolicy` types. The per-cell rule has no such trait (it is
//! part of `Client::finish_counted`), so this module restates it over the
//! same abstract events, and adds the offline optimum for it: the sum over
//! cells of a two-state dynamic program. A test in this module runs the real
//! client (`Client::set_settle_rule` + `finish_counted`) and this simulator
//! on the same event stream and demands identical counts, so the simulator
//! is a claim about the shipped code.
//!
//! # Statement (the cost model, N1 R2)
//!
//! A change makes its cell stale, and it stays stale until it is settled,
//! whatever its net change (the *stale-until-settled* model; a change to an
//! already stale cell does not reset anything). A query touching a stale cell
//! pays rent `π_R` for it;
//! settling a cell costs `π_S` and makes it fresh until its next change; a
//! schedule may settle any cell at any time. `BE(θ)`: a stale cell counts the
//! queries that touched it; when a query would touch it for the `θ`-th time
//! the cell is settled instead, *before* that query's rewind (so a cell is
//! rented `θ − 1` times and then bought). Which cells a query touches is the
//! [`crate::t5_sim::Model`]'s touch model, as in `t5_sim`.
//!
//! **Which model each row uses (explicit).** Every per-cell row (`per-cell-*`,
//! the guarded ones, and the per-cell optimum) is the stale-until-settled
//! model, which the CSV calls `semantics = cancel-free`: every change leaves
//! its cell stale until settled, whatever its value, and a stale cell pays
//! rent on every touch, whether or not its `F` entry has cancelled. Only the
//! whole-state rows (`eager`, `deferred`, `never`, `whole-be`,
//! `crate::t5_sim`) use *net* semantics (a change back to the pinned value
//! leaves `F`; `semantics = net`). There is no per-cell mode that mimics
//! cancellation: the real client's `F` drops cancelled entries, so the real
//! client (`rrpir_uipir::SettleRule`) makes exactly this model's settle
//! decisions but *pays* less, rent only for cells in `F` and nothing for a
//! cancelled cell that falls due (it is retired for free). Its cost is thus
//! at most these rows' cost, with equality whenever no cell returns to a
//! value it already has at its pin. T7's trace model gives every change a
//! fresh pseudorandom balance, so cancellation is negligible there, and the
//! cross-check test below uses such changes (bumps by one) so that the real
//! counts equal the model's. On T5's `hot-set-returning` trace, which cancels
//! on purpose, the per-cell rows are therefore an upper bound on what the
//! real client pays. The competitive guarantee (`2 − 1/θ` against the
//! optimum below) is proved in, and holds for, this model; the real client's
//! cost is dominated by the model's (`rrpir-uipir/tests/break_even.rs`).
//!
//! **The storage guard is outside this model.** [`Guard`] caps `|supp F|` and
//! forces settles (or a fresh hint) that are not paid for by rent, so a
//! guarded run is *not* bounded by the offline optima, which stay those of
//! the unguarded model (`opt_cell`, `crate::t5_sim::opt_dp`); the guarded
//! rows' ratios to them measure what the guard costs. The real client's guard
//! is `rrpir_uipir::StorageGuard`; [`simulate_cell_guarded`] restates it
//! (settle refill) and the cross-check test below demands identical counts.
//!
//! # Design
//!
//! [`simulate_cell_be`] keeps, per touch group, a touch counter and an
//! arrival-ordered FIFO of `(unit, snap)`; a unit's count is `touches −
//! snap`, and arrival order is snap order, so the due cells are the front of
//! the queue (the same structure as `rrpir_uipir`'s tracker). With a guard
//! there is one more global arrival queue; entries carry a per-unit stamp so
//! a settled or re-entered unit leaves a tombstone in whichever queue it is
//! not popped from. State is dense
//! over the id space but only units that change are ever touched.
//!
//! [`opt_cell`] processes the stream once. Per unit it keeps two costs, `fresh`
//! (the unit is settled now) and `stale`. Between two changes of the unit
//! there are `g` touching queries (a per-group prefix count, so `O(1)` per
//! change, not per query): `fresh ← min(fresh, stale + π_S)` (settle at the
//! first one; later settles are dominated), `stale ← stale + g·π_R`. A change
//! sets `stale ← min(fresh, stale)` and `fresh ← ∞`. The unit's optimum is
//! `min(fresh, stale)` after a final flush. For `g` queries after one change
//! this is `min(π_S, g·π_R)`, the ski-rental optimum.
//!
//! # Complexity
//!
//! Both are `O(events + writes)` time and `O(id space)` memory; no cell that
//! never changes is ever materialised beyond one dense slot.

use crate::t5_sim::{Ev, Model, Price, SimResult, simulate_policy, universe};
use rrpir_uipir::{
    BeforeEachQuery, BreakEven, EveryBatch, Never, OpCounts, THETA_NEVER, TouchModel,
};
use std::collections::VecDeque;

/// How the storage guard empties `F` once it triggers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refill {
    /// Settle the oldest stale cells down to the low-water mark: `n`
    /// multiply-adds per cell (`rrpir_uipir::StorageGuard`).
    Settle,
    /// Take a fresh hint: `F` is emptied at zero multiply-adds and one
    /// `fresh_hints` is counted (its bytes are the layout's hint size).
    Hint,
}

/// The storage guard of N1 R2's remarks: when `|supp F|` exceeds `cap` cells
/// after a batch, refill down to `low_water` cells (settle) or to zero (hint).
/// Outside the competitive model: the offline optima of the unguarded model
/// do not bound a guarded run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guard {
    /// The cap on `|supp F|`, in cells.
    pub cap: u64,
    /// The support a settle run goes down to, in cells (`<= cap`; unused by
    /// [`Refill::Hint`], which empties `F`).
    pub low_water: u64,
    /// How the guard refills.
    pub refill: Refill,
}

impl Guard {
    /// A guard with `low_water = floor(cap * fraction)` (`fraction` clamped
    /// to `[0, 1]`).
    pub fn new(cap: u64, low_water_fraction: f64, refill: Refill) -> Self {
        let f = if low_water_fraction.is_finite() {
            low_water_fraction.clamp(0.0, 1.0)
        } else {
            0.5
        };
        Self {
            cap,
            low_water: ((cap as f64 * f).floor() as u64).min(cap),
            refill,
        }
    }
}

/// A policy the simulator can run: the four whole-state rules
/// (`rrpir_uipir::policy`), the per-cell `BE(θ)` and the per-cell rule with a
/// storage guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// Prior work: settle every cell as its batch arrives, keep no `F`.
    Eager,
    /// Deferred: settle everything stale right before each query.
    Deferred,
    /// Never settle (a fixed pin).
    Never,
    /// The whole-state break-even rule (`rrpir_uipir::BreakEven`).
    WholeBreakEven,
    /// The per-cell rule `BE(θ)`.
    CellBreakEven(u64),
    /// The per-cell rule `BE(θ)` (`θ = ` [`THETA_NEVER`] is "never settle on
    /// rent") with a storage guard.
    Guarded {
        /// The threshold of the per-cell rule under the guard.
        theta: u64,
        /// The guard.
        guard: Guard,
    },
}

impl Rule {
    /// Stable name for the CSV `policy` column (θ goes in its own column).
    pub fn name(&self) -> &'static str {
        match self {
            Rule::Eager => "eager",
            Rule::Deferred => "deferred",
            Rule::Never => "never",
            Rule::WholeBreakEven => "whole-be",
            Rule::CellBreakEven(_) => "per-cell-be",
            Rule::Guarded { theta, guard } => match (*theta == THETA_NEVER, guard.refill) {
                (false, Refill::Settle) => "per-cell-be+guard-settle",
                (false, Refill::Hint) => "per-cell-be+guard-hint",
                (true, Refill::Settle) => "per-cell-never+guard-settle",
                (true, Refill::Hint) => "per-cell-never+guard-hint",
            },
        }
    }

    /// The threshold, or `None` for a whole-state rule.
    pub fn theta(&self) -> Option<u64> {
        match self {
            Rule::CellBreakEven(t) | Rule::Guarded { theta: t, .. } => Some(*t),
            _ => None,
        }
    }

    /// The storage guard, if the rule has one.
    pub fn guard(&self) -> Option<Guard> {
        match self {
            Rule::Guarded { guard, .. } => Some(*guard),
            _ => None,
        }
    }

    /// Does this rule use the net-change semantics of the whole-state engine
    /// (`true`) or the stale-until-settled ("cancel-free") per-cell model
    /// (`false`)?
    pub fn net_semantics(&self) -> bool {
        !matches!(self, Rule::CellBreakEven(_) | Rule::Guarded { .. })
    }
}

/// Run `rule` over `events`. `Eager` keeps no `F` (prior work's baseline), so
/// its `maintain` count is `0`; every other rule maintains `F` and counts
/// every entry.
pub fn simulate_rule(events: &[Ev<'_>], model: &Model, rule: Rule) -> SimResult {
    match rule {
        Rule::Eager => {
            let mut r = simulate_policy(events, model, &mut EveryBatch);
            r.counts.maintain = 0;
            r
        }
        Rule::Deferred => simulate_policy(events, model, &mut BeforeEachQuery),
        Rule::Never => simulate_policy(events, model, &mut Never),
        Rule::WholeBreakEven => simulate_policy(events, model, &mut BreakEven::new()),
        Rule::CellBreakEven(theta) => simulate_cell_be(events, model, theta),
        Rule::Guarded { theta, guard } => simulate_cell_guarded(events, model, theta, Some(guard)),
    }
}

/// `BE(θ)` over `events`, per unit, in the stale-until-settled (cancel-free)
/// model of the module docs. `θ = ` [`THETA_NEVER`] never settles, `θ ≤ 1` settles a cell
/// at its first touch. Counts are in cells (`× weight`); `pin_moves` is `0`.
pub fn simulate_cell_be(events: &[Ev<'_>], model: &Model, theta: u64) -> SimResult {
    simulate_cell_guarded(events, model, theta, None)
}

/// [`simulate_cell_be`] with an optional storage guard ([`Guard`]).
///
/// The guard runs after every batch (as `Client::apply_transcript` does):
/// if `live × weight > cap` it settles the oldest stale *units* (a unit's
/// `weight` cells arrive together, so they are settled together) until
/// `live × weight ≤ low_water` ([`Refill::Settle`], `n` per cell), or empties
/// `F` ([`Refill::Hint`], one fresh hint, no multiply-adds). With
/// `weight = 1` this is cell-exact and equals the real client
/// (`simulator_agrees_with_the_real_client`); with `weight = k` the settle
/// stops at a unit boundary, so it may end below the low-water mark by up to
/// `k − 1` cells. `peak_support` is the largest support *after* the guard
/// ran (what is stored between operations; a batch is applied before the
/// guard, so a single batch can transiently exceed the cap).
pub fn simulate_cell_guarded(
    events: &[Ev<'_>],
    model: &Model,
    theta: u64,
    guard: Option<Guard>,
) -> SimResult {
    let universe = universe(events);
    let groups = model.groups();
    let w = u64::from(model.weight);
    let due_after = theta.max(1) - 1;

    let mut stale = vec![false; universe];
    let mut snap = vec![0u64; universe];
    // Entry stamps: a queue entry `(cell, stamp)` is live iff the cell is
    // stale and its current stamp is `stamp` (a settled or re-entered cell
    // leaves a tombstone behind).
    let mut stamp = vec![0u32; universe];
    let mut touches = vec![0u64; groups];
    let mut queues: Vec<VecDeque<(u32, u32)>> = vec![VecDeque::new(); groups];
    let mut order: VecDeque<(u32, u32)> = VecDeque::new(); // guard only
    let mut live = vec![0u64; groups];
    let mut live_total = 0u64;
    let mut peak = 0u64;

    let mut counts = OpCounts::default();
    let mut settled = 0u64;
    let mut guard_settled = 0u64;
    let mut fresh_hints = 0u64;
    let mut queries = 0u32;

    for event in events {
        match event {
            Ev::Batch(writes) => {
                counts.maintain += writes.len() as u64 * w;
                for &(cell, _) in *writes {
                    let i = cell as usize;
                    if !stale[i] {
                        let g = model.group_of_cell(cell);
                        stale[i] = true;
                        snap[i] = touches[g];
                        stamp[i] = stamp[i].wrapping_add(1);
                        queues[g].push_back((cell, stamp[i]));
                        if guard.is_some() {
                            order.push_back((cell, stamp[i]));
                        }
                        live[g] += 1;
                        live_total += 1;
                    }
                }
                if let Some(gd) = guard
                    && live_total * w > gd.cap
                {
                    match gd.refill {
                        Refill::Settle => {
                            while live_total * w > gd.low_water {
                                let Some((cell, st)) = order.pop_front() else {
                                    break;
                                };
                                let i = cell as usize;
                                if !(stale[i] && stamp[i] == st) {
                                    continue; // tombstone
                                }
                                stale[i] = false;
                                live[model.group_of_cell(cell)] -= 1;
                                live_total -= 1;
                                settled += w;
                                guard_settled += w;
                            }
                        }
                        Refill::Hint => {
                            for (cell, st) in order.drain(..) {
                                let i = cell as usize;
                                if stale[i] && stamp[i] == st {
                                    stale[i] = false;
                                }
                            }
                            for q in &mut queues {
                                q.clear();
                            }
                            live.fill(0);
                            live_total = 0;
                            fresh_hints += 1;
                        }
                    }
                }
                peak = peak.max(live_total);
            }
            Ev::Query { class } => {
                queries += 1;
                let g = model.group_of_query(*class);
                // Settle every cell this query would touch for the θ-th time.
                while let Some(&(cell, st)) = queues[g].front() {
                    let i = cell as usize;
                    if !(stale[i] && stamp[i] == st) {
                        queues[g].pop_front(); // tombstone
                        continue;
                    }
                    if touches[g].wrapping_sub(snap[i]) < due_after {
                        break; // younger entries have larger snaps
                    }
                    queues[g].pop_front();
                    stale[i] = false;
                    live[g] -= 1;
                    live_total -= 1;
                    settled += w;
                }
                counts.rewind += live[g] * w;
                touches[g] += 1;
            }
        }
    }

    counts.patch = u64::from(model.n) * settled;
    SimResult {
        total_cost: counts.rewind + counts.patch,
        counts,
        settled_cells: settled,
        peak_support: peak * w,
        pin_moves: 0,
        first_move_at: None,
        first_move_query: None,
        queries,
        guard_settled_cells: guard_settled,
        fresh_hints,
    }
}

/// The per-cell offline optimum of the module docs, priced with `price`
/// (`π_R`, `π_S`; `π_F` is common to every schedule that keeps `F` and is not
/// part of it), summed over units and scaled by [`Model::weight`]. A query
/// touches the stale units of its touch group, as in
/// [`simulate_cell_be`].
pub fn opt_cell(events: &[Ev<'_>], model: &Model, price: &Price) -> f64 {
    let universe = universe(events);
    let groups = model.groups();
    let mut fresh = vec![0.0f64; universe];
    let mut stale = vec![f64::INFINITY; universe];
    let mut mark = vec![0u64; universe];
    let mut seen = vec![false; universe];
    let mut order: Vec<u32> = Vec::new();
    let mut group_queries = vec![0u64; groups];

    // The effect of `g` touching queries on one unit's two costs.
    let gap = |f: f64, s: f64, g: u64| -> (f64, f64) {
        if g == 0 {
            (f, s)
        } else {
            (f.min(s + price.settle), s + g as f64 * price.rewind)
        }
    };

    for event in events {
        match event {
            Ev::Batch(writes) => {
                for &(cell, _) in *writes {
                    let i = cell as usize;
                    let gr = model.group_of_cell(cell);
                    let (f, s) = gap(fresh[i], stale[i], group_queries[gr] - mark[i]);
                    stale[i] = f.min(s);
                    fresh[i] = f64::INFINITY;
                    mark[i] = group_queries[gr];
                    if !seen[i] {
                        seen[i] = true;
                        order.push(cell);
                    }
                }
            }
            Ev::Query { class } => group_queries[model.group_of_query(*class)] += 1,
        }
    }

    let mut total = 0.0;
    for cell in order {
        let i = cell as usize;
        let gr = model.group_of_cell(cell);
        let (f, s) = gap(fresh[i], stale[i], group_queries[gr] - mark[i]);
        total += f.min(s);
    }
    total * f64::from(model.weight)
}

/// `θ = ⌈b/r⌉` for a time price pair, at least `1` (a settle never costs
/// less than a rent in the model's regime; `0` and `1` behave alike).
/// Non-finite or non-positive inputs give [`THETA_NEVER`] when `r` is `0`
/// and `1` otherwise.
pub fn theta_from_prices(rewind: f64, settle: f64) -> u64 {
    if !(rewind.is_finite() && settle.is_finite()) || rewind <= 0.0 {
        return THETA_NEVER;
    }
    if settle <= 0.0 {
        return 1;
    }
    ((settle / rewind).ceil() as u64).max(1)
}

/// The touch model a CLI flag value names (`full` | `restricted`).
pub fn parse_touch(s: &str) -> Option<TouchModel> {
    match s {
        "full" => Some(TouchModel::Full),
        "restricted" => Some(TouchModel::Restricted),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::t5_sim::{Trace, TraceEvent, one_new_cell_per_query, single_cell};
    use proptest::prelude::*;

    fn model(n: u32, ell: u32, touch: TouchModel) -> Model {
        Model {
            n,
            ell,
            weight: 1,
            touch,
        }
    }

    /// Exhaustive per-cell optimum by brute force: choose, for each cell
    /// independently, any subset of its touching-query positions to settle
    /// before (settling elsewhere is dominated).
    fn brute_force_cell(trace: &Trace, m: &Model, price: &Price) -> f64 {
        use std::collections::BTreeMap;
        // Per cell: its time-ordered events: Change or Touch.
        let mut per_cell: BTreeMap<u32, Vec<bool>> = BTreeMap::new(); // true = change
        for e in &trace.events {
            if let TraceEvent::Batch(w) = e {
                for &(c, _) in w {
                    per_cell.entry(c).or_default();
                }
            }
        }
        for e in &trace.events {
            match e {
                TraceEvent::Batch(w) => {
                    for &(c, _) in w {
                        per_cell.get_mut(&c).expect("seeded").push(true);
                    }
                }
                TraceEvent::Query { class } => {
                    let g = m.group_of_query(*class);
                    for (&c, evs) in per_cell.iter_mut() {
                        if m.group_of_cell(c) == g {
                            evs.push(false);
                        }
                    }
                }
            }
        }
        let mut total = 0.0;
        for evs in per_cell.values() {
            let touches: Vec<usize> = (0..evs.len()).filter(|&i| !evs[i]).collect();
            let mut best = f64::INFINITY;
            for mask in 0u32..(1 << touches.len()) {
                let mut stale = false;
                let mut cost = 0.0;
                for (i, &is_change) in evs.iter().enumerate() {
                    if is_change {
                        stale = true;
                    } else {
                        let k = touches.iter().position(|&t| t == i).unwrap();
                        if mask & (1 << k) != 0 && stale {
                            cost += price.settle;
                            stale = false;
                        }
                        if stale {
                            cost += price.rewind;
                        }
                    }
                }
                best = best.min(cost);
            }
            total += best;
        }
        total * f64::from(m.weight)
    }

    fn arbitrary_trace(spec: &[(bool, u8)]) -> Trace {
        let mut next = 1i64;
        let events = spec
            .iter()
            .map(|&(is_query, x)| {
                if is_query {
                    TraceEvent::Query {
                        class: u32::from(x),
                    }
                } else {
                    next += 1; // fresh value: cancel-free
                    TraceEvent::Batch(vec![(u32::from(x % 4), next)])
                }
            })
            .collect();
        Trace { events }
    }

    proptest! {
        /// The two-state DP equals the exhaustive per-cell optimum, for both
        /// touch models and arbitrary prices.
        #[test]
        fn opt_cell_matches_brute_force(
            spec in prop::collection::vec((any::<bool>(), any::<u8>()), 1..16),
            rent in 1u32..4,
            settle in 1u32..12,
            restricted in any::<bool>(),
        ) {
            let trace = arbitrary_trace(&spec);
            let touch = if restricted { TouchModel::Restricted } else { TouchModel::Full };
            let m = Model { n: 5, ell: 2, weight: 3, touch };
            let price = Price { maintain: 0.0, rewind: f64::from(rent), settle: f64::from(settle) };
            let want = brute_force_cell(&trace, &m, &price);
            let got = opt_cell(&trace.view(), &m, &price);
            prop_assert!((got - want).abs() < 1e-9, "got {got} want {want}");
        }

        /// N1 R2's theorem: BE(θ) with θ = ⌈b/r⌉ costs at most (2 − r/b)
        /// times the optimum on every cancel-free sequence, and never less.
        #[test]
        fn be_is_two_minus_r_over_b_competitive(
            spec in prop::collection::vec((any::<bool>(), any::<u8>()), 1..60),
            theta in 1u32..9,
            restricted in any::<bool>(),
        ) {
            let trace = arbitrary_trace(&spec);
            let touch = if restricted { TouchModel::Restricted } else { TouchModel::Full };
            let m = Model { n: theta, ell: 3, weight: 1, touch };
            let price = Price::madds(theta);
            let online = simulate_cell_be(&trace.view(), &m, u64::from(theta)).priced(&price);
            let opt = opt_cell(&trace.view(), &m, &price);
            prop_assert!(opt <= online + 1e-9, "opt {opt} > online {online}");
            let bound = 2.0 - 1.0 / f64::from(theta);
            prop_assert!(online <= bound * opt + 1e-9, "online {online} > {bound} * {opt}");
        }
    }

    /// Single changed cell: the ratio is exactly 1 below θ queries and
    /// 2 − 1/θ from θ queries on (the lower bound of the theorem).
    #[test]
    fn single_cell_hits_the_lower_bound() {
        let n = 8u32;
        let price = Price::madds(n);
        for q in [1usize, 5, 7, 8, 9, 30] {
            let t = single_cell(q);
            let m = model(n, 1, TouchModel::Full);
            let online = simulate_cell_be(&t.view(), &m, u64::from(n)).priced(&price);
            let opt = opt_cell(&t.view(), &m, &price);
            assert_eq!(opt, (q as f64).min(f64::from(n)));
            let want = if (q as u32) < n {
                q as f64 // pure rent
            } else {
                f64::from(n - 1) + f64::from(n) // θ−1 rents, then the settle
            };
            assert_eq!(online, want, "q={q}");
        }
    }

    /// The strong test: the real client (`set_settle_rule` +
    /// `finish_counted`, real LWE at a tiny shape) and `simulate_cell_be`
    /// see the same event stream, and agree on the rent and the settled
    /// cells, for both backends (`ℓ = 1` and `ℓ = 3`), both touch models and
    /// several thresholds. Changes bump a cell by one, so no change cancels:
    /// the real client's counts then equal the stale-until-settled model's
    /// exactly (with cancellations the real client only pays less, which
    /// `rrpir-uipir/tests/break_even.rs` checks against its own model).
    fn cross_check<S: rrpir_lwe::LweScheme>(
        seed: u64,
        theta: u64,
        touch: TouchModel,
        guard: Option<Guard>,
    ) {
        use rand::SeedableRng;
        use rrpir_lwe::{Database, Layout, LweConfig, setup};
        use rrpir_uipir::{Client, Server, SettleRule, Update};

        const PB: u32 = 8;
        const N_REC: u32 = 18;
        const W: u32 = 2;
        const DIM: u32 = 24;
        let layout = Layout::for_scheme::<S>(N_REC, W).unwrap();
        let ell = layout.records_per_row();
        let mut values: Vec<u32> = (0..N_REC * W)
            .map(|i| (i * 7 + seed as u32) % 200)
            .collect();
        let db = Database::from_records(layout, &values, PB).unwrap();
        let built = setup::<S>(LweConfig::new(DIM, PB).unwrap(), db, [seed as u8; 32]).unwrap();
        let (mut server, public) = Server::new(built, 0);
        let mut client = Client::<S>::new(&public, 0);
        client.set_settle_rule(Some(SettleRule::new(theta, touch)));
        if let Some(g) = guard
            && g.refill == Refill::Settle
        {
            client.set_storage_guard(Some(
                rrpir_uipir::StorageGuard::new(g.cap as usize).with_low_water(g.low_water as usize),
            ));
        }
        let mut rng = rand_chacha::ChaCha20Rng::seed_from_u64(seed);

        let mut dice = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut roll = move |bound: u64| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            dice % bound
        };

        let mut events: Vec<TraceEvent> = Vec::new();
        let (mut rewind, mut settled) = (0u64, 0u64);
        let (mut guard_settled, mut fresh, mut peak) = (0u64, 0u64, 0u64);
        for _ in 0..60 {
            if roll(3) != 0 {
                // A batch of 1-3 distinct records, every cell bumped by one.
                let mut recs: Vec<u32> = Vec::new();
                while recs.len() < 1 + roll(3) as usize {
                    let r = roll(u64::from(N_REC)) as u32;
                    if !recs.contains(&r) {
                        recs.push(r);
                    }
                }
                let mut batch = Vec::new();
                let mut writes = Vec::new();
                for &r in &recs {
                    let cells: Vec<u32> = (0..W)
                        .map(|c| (values[(r * W + c) as usize] + 1) % 250)
                        .collect();
                    for (c, &v) in cells.iter().enumerate() {
                        values[(r * W) as usize + c] = v;
                        // Unit id u = cell * N_REC + record, so u % ell == record % ell.
                        writes.push((c as u32 * N_REC + r, i64::from(v)));
                    }
                    batch.push(Update {
                        index: r,
                        value: cells,
                    });
                }
                // Arrival order inside a batch is the transcript's: (record, cell).
                writes.sort_unstable_by_key(|&(u, _)| (u % N_REC, u / N_REC));
                let t = server.apply_batch(&batch).unwrap();
                let counts = client.apply_transcript_counted(&t).unwrap();
                guard_settled += counts.settled_cells as u64;
                if let Some(g) = guard
                    && g.refill == Refill::Hint
                    && client.staleness().support() as u64 > g.cap
                {
                    // A fresh hint empties F; the equivalent local state is a
                    // whole-state patch (its multiply-adds are not compared).
                    client.move_pin_by_patch().unwrap();
                    fresh += 1;
                }
                peak = peak.max(client.staleness().support() as u64);
                events.push(TraceEvent::Batch(writes));
            } else {
                let index = roll(u64::from(N_REC)) as u32;
                let mut pending = client.query(index, &mut rng).unwrap();
                let ans = server.answer(pending.query()).unwrap();
                let done = client.finish_counted(&mut pending, &ans).unwrap();
                assert_eq!(
                    done.record,
                    values[(index * W) as usize..((index + 1) * W) as usize]
                );
                rewind += done.counts.rewind_madds as u64;
                settled += done.counts.settled_cells as u64;
                assert_eq!(
                    done.counts.settle_madds as u64,
                    u64::from(DIM) * done.counts.settled_cells as u64
                );
                events.push(TraceEvent::Query { class: index % ell });
            }
        }
        let trace = Trace { events };
        let m = Model {
            n: DIM,
            ell,
            weight: 1,
            touch,
        };
        let sim = simulate_cell_guarded(&trace.view(), &m, theta, guard);
        // The settles of the rule (in `finish_counted`) and of the guard
        // (in `apply_transcript`) both count as settled cells.
        settled += guard_settled;
        assert_eq!(
            sim.guard_settled_cells, guard_settled,
            "guard settled, seed {seed} theta {theta} {touch:?} {guard:?}"
        );
        assert_eq!(sim.fresh_hints, fresh, "fresh hints");
        assert_eq!(sim.peak_support, peak, "peak, seed {seed} {guard:?}");
        if let Some(g) = guard {
            assert!(peak <= g.cap);
        }
        assert_eq!(
            sim.counts.rewind, rewind,
            "rent, seed {seed} theta {theta} {touch:?}"
        );
        assert_eq!(
            sim.settled_cells, settled,
            "settled, seed {seed} theta {theta} {touch:?}"
        );
        // The comparison is not vacuous.
        match guard {
            None => {
                if theta == 1 {
                    assert!(settled > 0, "theta 1 must settle something");
                }
                if theta == THETA_NEVER {
                    assert!(settled == 0 && rewind > 0);
                }
            }
            Some(g) => {
                // A small cap is hit in 60 steps; a settle refill settles
                // cells, a hint refill takes hints.
                if g.cap <= 4 {
                    assert!(guard_settled + fresh > 0, "the guard never ran");
                }
                if theta == THETA_NEVER && g.refill == Refill::Settle {
                    assert_eq!(settled, guard_settled, "only the guard settles");
                }
            }
        }
    }

    #[test]
    fn simulator_agrees_with_the_real_client() {
        for seed in [1u64, 2, 3] {
            for theta in [1u64, 2, 4, 9, THETA_NEVER] {
                for touch in [TouchModel::Full, TouchModel::Restricted] {
                    cross_check::<rrpir_lwe::Frodo>(seed, theta, touch, None);
                    cross_check::<rrpir_lwe::Simple>(seed, theta, touch, None);
                }
            }
        }
    }

    /// The same cross-check with the storage guard, both refills, for the
    /// rule `BE(θ)` and for `θ = ∞` (nothing but the guard settles).
    #[test]
    fn simulator_agrees_with_the_real_client_under_the_guard() {
        for seed in [1u64, 2, 3] {
            for theta in [1u64, 4, THETA_NEVER] {
                for touch in [TouchModel::Full, TouchModel::Restricted] {
                    for refill in [Refill::Settle, Refill::Hint] {
                        for (cap, low) in [(4u64, 2u64), (9, 3), (0, 0)] {
                            let g = Guard {
                                cap,
                                low_water: low,
                                refill,
                            };
                            cross_check::<rrpir_lwe::Frodo>(seed, theta, touch, Some(g));
                            cross_check::<rrpir_lwe::Simple>(seed, theta, touch, Some(g));
                        }
                    }
                }
            }
        }
    }

    /// A guard whose cap is never reached changes nothing; a guard-hint
    /// run costs no multiply-adds for the refill and counts hints; a
    /// guard-settle run pays `n` per cell and stops at the low-water mark.
    #[test]
    fn guard_basics() {
        let t = one_new_cell_per_query(20);
        let m = model(4, 1, TouchModel::Full);
        let plain = simulate_cell_be(&t.view(), &m, THETA_NEVER);
        let loose = Guard::new(1000, 0.5, Refill::Settle);
        let same = simulate_cell_guarded(&t.view(), &m, THETA_NEVER, Some(loose));
        assert_eq!(same, plain);

        // One new cell per query, never settling on rent: F grows by one.
        let settle = Guard::new(6, 0.5, Refill::Settle); // 7 > 6 -> down to 3
        let r = simulate_cell_guarded(&t.view(), &m, THETA_NEVER, Some(settle));
        assert!(r.peak_support <= 6);
        assert_eq!(r.settled_cells, r.guard_settled_cells);
        assert_eq!(r.counts.patch, 4 * r.settled_cells);
        assert_eq!(r.fresh_hints, 0);
        assert_eq!(r.settled_cells, 16, "7 -> 3, four times in 20 arrivals");
    }

    /// θ = ∞ never settles; θ = 1 settles on the first touch.
    #[test]
    fn theta_extremes() {
        let t = one_new_cell_per_query(10);
        let m = model(4, 1, TouchModel::Full);
        let never = simulate_cell_be(&t.view(), &m, THETA_NEVER);
        assert_eq!(never.settled_cells, 0);
        assert_eq!(never.counts.rewind, (1..=10).sum::<u64>());
        let eager_ish = simulate_cell_be(&t.view(), &m, 1);
        assert_eq!(eager_ish.counts.rewind, 0);
        assert_eq!(eager_ish.settled_cells, 10);
        assert_eq!(eager_ish.counts.patch, 40);
    }

    #[test]
    fn eager_keeps_no_f_and_others_do() {
        let t = one_new_cell_per_query(6);
        let m = model(4, 1, TouchModel::Full);
        assert_eq!(simulate_rule(&t.view(), &m, Rule::Eager).counts.maintain, 0);
        assert_eq!(
            simulate_rule(&t.view(), &m, Rule::Deferred).counts.maintain,
            6
        );
    }

    #[test]
    fn theta_from_prices_rounds_up() {
        assert_eq!(theta_from_prices(2.0, 5.0), 3);
        assert_eq!(theta_from_prices(2.0, 4.0), 2);
        assert_eq!(theta_from_prices(2.0, 0.5), 1);
        assert_eq!(theta_from_prices(0.0, 5.0), THETA_NEVER);
        assert_eq!(theta_from_prices(f64::NAN, 5.0), THETA_NEVER);
    }
}
