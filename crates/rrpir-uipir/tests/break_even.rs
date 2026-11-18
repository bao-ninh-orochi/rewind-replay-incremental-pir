//! The per-cell break-even rule `BE(θ)` (N1 R2) on a real client.
//!
//! The rule counts in the *stale-until-settled* model (see
//! `rrpir_uipir::settle`): a cell's count runs from its first change after
//! its last settle or retirement, through cancellations of its `F` entry; a
//! cell due with a nonzero `F` entry is settled, one due at zero is retired
//! for free.
//!
//! (d1) a reference simulator written straight from that definition
//!      (per-cell explicit counters, no queues, cells compared against their
//!      own baselines) agrees with the library's settle and retire
//!      decisions, exact op counts, `F` and hint (bit for bit) on random
//!      event sequences *with cancellations*, for both touch models and both
//!      schemes;
//! (d2) `θ = ∞` equals never settling, `θ = 1` settles on first touch;
//! (d3) on sequences where no change ever cancels, BE's total
//!      rent-plus-settle cost is at most `(2 − 1/θ)·OPT`, with `OPT` the sum
//!      over cells of an offline dynamic program;
//! (d4) with cancellations, the real client's cost is at most the rule's
//!      cost in the stale-until-settled model on the same sequence, which is
//!      at most `(2 − 1/θ)` times that model's offline optimum;
//! (d5) a retirement is free and leaves the hint alone;
//! plus exact counts with precomputed queries, and rule-less equivalence.

mod common;

use common::Oracle;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{
    Database, Frodo, Layout, LweConfig, LweScheme, PublicMatrix, Simple, compute_hint,
    expand_public_matrix, setup,
};
use rrpir_uipir::{
    Client, FinishCounts, Server, SettleRule, THETA_NEVER, TouchModel, UipirError, Update,
    rewind_restricted,
};
use std::collections::{BTreeMap, BTreeSet};

const PB: u32 = 8;
const W: u32 = 2;
const N_REC: u32 = 18; // Simple: l = 3
const LWE_DIM: u32 = 40;

struct Dice(u64);

impl Dice {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

struct World<S: LweScheme> {
    server: Server<S>,
    client: Client<S>,
    oracle: Oracle,
    matrix: PublicMatrix,
    rng: ChaCha20Rng,
    ell: u32,
}

fn world<S: LweScheme>(seed: u64, domain: u64, rule: Option<SettleRule>) -> World<S> {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let initial: Vec<u32> = (0..N_REC * W).map(|_| dice.below(domain) as u32).collect();
    let layout = Layout::for_scheme::<S>(N_REC, W).unwrap();
    let config = LweConfig::new(LWE_DIM, PB).unwrap();
    let db = Database::from_records(layout, &initial, PB).unwrap();
    let built = setup::<S>(config, db, [seed as u8 ^ 0x21; 32]).unwrap();
    let (server, public) = Server::new(built, 0);
    let mut client = Client::<S>::new(&public, 0);
    client.set_settle_rule(rule);
    World {
        matrix: expand_public_matrix::<S>(&public.params),
        ell: layout.records_per_row(),
        server,
        client,
        oracle: Oracle::new(&initial, N_REC, W),
        rng: ChaCha20Rng::from_seed([seed as u8 ^ 0x6A; 32]),
    }
}

impl<S: LweScheme> World<S> {
    fn change(&mut self, batch: Vec<Update>) {
        self.oracle.apply(&batch);
        let t = self.server.apply_batch(&batch).unwrap();
        self.client.apply_transcript(&t).unwrap();
    }

    /// Query `index` through the rule, check the decode, return the counts.
    fn query(&mut self, index: u32) -> FinishCounts {
        let mut pending = self.client.query(index, &mut self.rng).unwrap();
        let ans = self.server.answer(pending.query()).unwrap();
        let done = self.client.finish_counted(&mut pending, &ans).unwrap();
        assert_eq!(
            done.record,
            self.oracle.get(index),
            "decode of record {index}"
        );
        done.counts
    }

    fn stale(&self) -> BTreeSet<(u32, u32)> {
        self.client
            .staleness()
            .to_cell_deltas()
            .iter()
            .map(|d| (d.record, d.cell))
            .collect()
    }
}

/// The rule, straight from its definition, one explicit counter per cell.
struct Sim {
    theta: u64,
    full: bool,
    ell: u32,
    /// The value the hint holds for each cell.
    baseline: Vec<Vec<u32>>,
    /// The current database.
    value: Vec<Vec<u32>>,
    /// Model touches so far of every cell changed since its last settle or
    /// retirement (cancelled or not).
    count: BTreeMap<(u32, u32), u64>,
}

/// What one simulated query paid.
#[derive(Default)]
struct SimQuery {
    rent: usize,
    settled: usize,
    retired: usize,
}

impl Sim {
    fn new(rule: SettleRule, ell: u32, initial: &Oracle) -> Self {
        let rows: Vec<Vec<u32>> = (0..N_REC).map(|i| initial.get(i).to_vec()).collect();
        Self {
            theta: rule.theta.max(1),
            full: rule.touch == TouchModel::Full,
            ell,
            baseline: rows.clone(),
            value: rows,
            count: BTreeMap::new(),
        }
    }

    /// A change to `record`: every cell whose value changes starts a count
    /// if it has none; a count already running is neither reset nor stopped.
    fn change(&mut self, record: u32, new: &[u32]) {
        for (c, &v) in new.iter().enumerate() {
            if self.value[record as usize][c] != v {
                self.value[record as usize][c] = v;
                self.count.entry((record, c as u32)).or_insert(0);
            }
        }
    }

    fn in_f(&self, r: u32, c: u32) -> bool {
        self.value[r as usize][c as usize] != self.baseline[r as usize][c as usize]
    }

    /// The cells in `F`: those whose value differs from the hint's.
    fn stale_set(&self) -> BTreeSet<(u32, u32)> {
        let mut out = BTreeSet::new();
        for r in 0..N_REC {
            for c in 0..W {
                if self.in_f(r, c) {
                    out.insert((r, c));
                }
            }
        }
        out
    }

    /// One query for `index`: a model touch of every counted cell in scope.
    /// A cell on its `θ`-th touch is settled if in `F`, else retired; any
    /// other is rented (paid only if in `F`) and counts the touch.
    fn query(&mut self, index: u32) -> SimQuery {
        let mut out = SimQuery::default();
        let keys: Vec<(u32, u32)> = self.count.keys().copied().collect();
        for (r, c) in keys {
            if !self.full && r % self.ell != index % self.ell {
                continue;
            }
            let count = self.count[&(r, c)];
            if count + 1 >= self.theta {
                if self.in_f(r, c) {
                    self.baseline[r as usize][c as usize] = self.value[r as usize][c as usize];
                    out.settled += 1;
                } else {
                    out.retired += 1;
                }
                self.count.remove(&(r, c));
            } else {
                if self.in_f(r, c) {
                    out.rent += 1;
                }
                self.count.insert((r, c), count + 1);
            }
        }
        out
    }
}

fn assert_hint_is_baseline<S: LweScheme>(w: &World<S>, baseline: &[Vec<u32>], what: &str) {
    let flat: Vec<u32> = baseline.iter().flatten().copied().collect();
    let params = w.client.params();
    let db = Database::from_records(params.layout(), &flat, PB).unwrap();
    assert_eq!(
        *w.client.hint(),
        compute_hint(params, &w.matrix, &db),
        "{what}: hint != A·(baseline)"
    );
}

/// Returns `(cancellations, retirements)` seen: how many times a change
/// cancelled a cell back to clean, and how many cells the rule retired.
fn simulate<S: LweScheme>(
    theta: u64,
    touch: TouchModel,
    seed: u64,
    events: usize,
) -> (usize, usize) {
    let rule = SettleRule::new(theta, touch);
    let mut w = world::<S>(seed, 3, Some(rule));
    let mut sim = Sim::new(rule, w.ell, &w.oracle);
    let mut dice = Dice(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1);
    let (mut settles, mut rents, mut cancels, mut retires) = (0usize, 0usize, 0usize, 0usize);
    for step in 0..events {
        let what = format!("theta={theta} {touch:?} seed={seed} step={step}");
        if dice.below(10) < 4 {
            // A batch of 1-2 record updates, values from a tiny domain so
            // that nets cancel often.
            let mut batch = Vec::new();
            let first = dice.below(u64::from(N_REC)) as u32;
            let second = (first + 1 + dice.below(u64::from(N_REC) - 1) as u32) % N_REC;
            for index in [first, second].into_iter().take(1 + dice.below(2) as usize) {
                let value: Vec<u32> = (0..W).map(|_| dice.below(3) as u32).collect();
                sim.change(index, &value);
                batch.push(Update { index, value });
            }
            let before = w.stale().len();
            w.change(batch);
            cancels += usize::from(w.stale().len() < before);
        } else {
            let index = dice.below(u64::from(N_REC)) as u32;
            let counts = w.query(index);
            let q = sim.query(index);
            assert_eq!(counts.rewind_madds, q.rent, "{what}: rent");
            assert_eq!(counts.settled_cells, q.settled, "{what}: settles");
            assert_eq!(counts.retired_cells, q.retired, "{what}: retirements");
            assert_eq!(
                counts.settle_madds,
                q.settled * LWE_DIM as usize,
                "{what}: settle madds"
            );
            settles += q.settled;
            retires += q.retired;
            rents += q.rent;
        }
        assert_eq!(w.stale(), sim.stale_set(), "{what}: stale set");
        assert_hint_is_baseline(&w, &sim.baseline, &what);
    }
    // Non-vacuity (θ = ∞ never settles; θ = 1 never rents).
    if theta != THETA_NEVER {
        assert!(settles > 0, "theta={theta} {touch:?}: no settle happened");
    }
    if theta > 1 {
        assert!(rents > 0, "theta={theta} {touch:?}: no rent was paid");
    }
    (cancels, retires)
}

#[test]
fn be_agrees_with_the_reference_simulator() {
    let (mut cancels, mut retires) = (0, 0);
    for touch in [TouchModel::Full, TouchModel::Restricted] {
        for theta in [1u64, 2, 3, 5, 40, THETA_NEVER] {
            for seed in 1..=3u64 {
                let events = if theta == 40 { 600 } else { 70 };
                for (c, r) in [
                    simulate::<Frodo>(theta, touch, seed, events),
                    simulate::<Simple>(theta, touch, seed + 10, events),
                ] {
                    cancels += c;
                    retires += r;
                }
            }
        }
    }
    assert!(
        cancels > 10,
        "non-vacuity: cells must cancel back to clean ({cancels})"
    );
    assert!(
        retires > 10,
        "non-vacuity: cancelled cells must fall due and be retired ({retires})"
    );
}

/// `θ = ∞` is "never settle": same hint and `F` as a rule-less client, no
/// cell ever settled, and `rewind_madds` is what the Rewind it runs costs.
#[test]
fn theta_infinity_equals_never_settling() {
    for touch in [TouchModel::Full, TouchModel::Restricted] {
        let mut a = world::<Simple>(5, 3, Some(SettleRule::never(touch)));
        let mut b = world::<Simple>(5, 3, None);
        let mut dice = Dice(77);
        for step in 0..60 {
            if dice.below(10) < 4 {
                let index = dice.below(u64::from(N_REC)) as u32;
                let value: Vec<u32> = (0..W).map(|_| dice.below(3) as u32).collect();
                for w in [&mut a, &mut b] {
                    w.change(vec![Update {
                        index,
                        value: value.clone(),
                    }]);
                }
            } else {
                let index = dice.below(u64::from(N_REC)) as u32;
                // Expected Rewind cost on the rule-less twin, before it runs.
                let layout = b.client.params().layout();
                let mut probe = b
                    .server
                    .answer(b.client.query(index, &mut b.rng).unwrap().query())
                    .unwrap();
                let q = b.client.query(index, &mut b.rng).unwrap();
                let expected = match touch {
                    TouchModel::Restricted => rewind_restricted(
                        &layout,
                        q.query().as_slice(),
                        b.client.staleness(),
                        probe.answer.as_mut_slice(),
                        index,
                    )
                    .unwrap(),
                    TouchModel::Full => b.client.staleness().support(),
                };
                let counts = a.query(index);
                assert_eq!(counts.settled_cells, 0, "step {step}");
                assert_eq!(counts.settle_madds, 0);
                assert_eq!(counts.rewind_madds, expected, "step {step} {touch:?}");
                let ans = b.server.answer(q.query()).unwrap();
                assert_eq!(b.client.finish(&q, &ans).unwrap(), b.oracle.get(index));
            }
            assert_eq!(a.client.hint(), b.client.hint(), "step {step}");
            assert_eq!(a.stale(), b.stale(), "step {step}");
        }
    }
}

/// `θ = 1`: every touched stale cell is settled on its first touch, so a
/// Rewind has nothing left to rent.
#[test]
fn theta_one_settles_each_touched_cell_on_first_touch() {
    for touch in [TouchModel::Full, TouchModel::Restricted] {
        let mut w = world::<Simple>(9, 200, Some(SettleRule::new(1, touch)));
        let mut dice = Dice(5);
        for _ in 0..40 {
            let index = dice.below(u64::from(N_REC)) as u32;
            let value: Vec<u32> = (0..W).map(|_| dice.below(200) as u32).collect();
            w.change(vec![Update { index, value }]);
            let q = dice.below(u64::from(N_REC)) as u32;
            let counts = w.query(q);
            assert_eq!(counts.rewind_madds, 0, "{touch:?}");
            let left_in_group = w
                .stale()
                .iter()
                .filter(|(r, _)| touch == TouchModel::Full || r % w.ell == q % w.ell)
                .count();
            assert_eq!(left_in_group, 0, "{touch:?}");
        }
    }
}

/// Offline optimum of one cell: states clean/stale; a change makes it
/// stale; a touching query costs 1 if stale; a settle (stale -> clean) costs
/// `theta`, allowed at any moment.
fn opt_one_cell(events: &[CellEvent], theta: u64) -> u64 {
    const INF: u64 = u64::MAX / 4;
    let (mut clean, mut stale) = (0u64, INF);
    for e in events {
        clean = clean.min(stale + theta);
        match e {
            CellEvent::Change => {
                stale = clean.min(stale);
                clean = INF;
            }
            CellEvent::Touch => stale = stale.saturating_add(1),
        }
    }
    clean.min(stale)
}

#[derive(Clone, Copy)]
enum CellEvent {
    Change,
    Touch,
}

/// (d3) BE(θ) is `(2 − 1/θ)`-competitive: `θ·cost ≤ (2θ − 1)·OPT`, on
/// sequences where changes never cancel (so the library's `F` and the DP's
/// "a change makes it stale" coincide), both touch models.
#[test]
fn be_is_competitive_against_the_per_cell_offline_optimum() {
    let mut worst_num_den = (0u64, 1u64);
    for touch in [TouchModel::Full, TouchModel::Restricted] {
        for theta in [1u64, 2, 3, 4, 7] {
            for seed in 1..=8u64 {
                let rule = SettleRule::new(theta, touch);
                let mut w = world::<Simple>(seed, 100, Some(rule));
                let mut dice = Dice(seed.wrapping_mul(0xA24B_AED4_963E_E407) | 1);
                // Per-cell event logs, in time order.
                let mut log: BTreeMap<(u32, u32), Vec<CellEvent>> = BTreeMap::new();
                let mut queries: Vec<u32> = Vec::new();
                let mut total_cost = 0u64;
                for step in 0..45 {
                    if dice.below(10) < 4 {
                        // Increment a nonempty subset of one record's cells.
                        let index = dice.below(u64::from(N_REC)) as u32;
                        let mut value = w.oracle.get(index).to_vec();
                        let mask = 1 + dice.below(3);
                        for c in 0..W {
                            if mask & (1 << c) != 0 {
                                value[c as usize] += 1;
                                log.entry((index, c)).or_default().push(CellEvent::Change);
                            }
                        }
                        w.change(vec![Update { index, value }]);
                    } else {
                        let index = dice.below(u64::from(N_REC)) as u32;
                        queries.push(index);
                        for ((r, _), events) in log.iter_mut() {
                            if touch == TouchModel::Full || r % w.ell == index % w.ell {
                                events.push(CellEvent::Touch);
                            }
                        }
                        let counts = w.query(index);
                        total_cost +=
                            counts.rewind_madds as u64 + theta * counts.settled_cells as u64;
                    }
                    let _ = step;
                }
                // A cell's log starts at its first change, which is where
                // the DP must start too (touches before it cost nothing).
                let opt: u64 = log
                    .values()
                    .map(|events| {
                        let first = events
                            .iter()
                            .position(|e| matches!(e, CellEvent::Change))
                            .unwrap();
                        opt_one_cell(&events[first..], theta)
                    })
                    .sum();
                assert!(opt > 0 && !queries.is_empty());
                assert!(
                    theta * total_cost <= (2 * theta - 1) * opt,
                    "{touch:?} theta={theta} seed={seed}: cost {total_cost} vs OPT {opt}"
                );
                assert!(total_cost >= opt, "BE cannot beat the offline optimum");
                if total_cost * worst_num_den.1 > worst_num_den.0 * opt {
                    worst_num_den = (total_cost, opt);
                }
            }
        }
    }
    assert!(
        worst_num_den.0 > worst_num_den.1,
        "no instance was ever suboptimal"
    );
}

/// Precomputed queries: the in-hand pair and every queued pair are repaired
/// by a rule settle, the count says so, the decode is right, and another
/// in-flight precomputed query is rejected.
#[test]
fn counted_finish_with_precomputed_queries() {
    let mut w = world::<Frodo>(13, 200, Some(SettleRule::new(1, TouchModel::Restricted)));
    for index in 0..4 {
        w.change(vec![Update {
            index,
            value: vec![150 + index, 9],
        }]);
    }
    let stale_before = w.client.staleness().support();
    assert!(stale_before > 4);
    w.client.prepare(4, &mut w.rng);
    let mut bystander = w.client.query(10, &mut w.rng).unwrap(); // prepared, in flight
    let bystander_ans = w.server.answer(bystander.query()).unwrap();
    let mut pending = w.client.query(1, &mut w.rng).unwrap(); // prepared, in hand
    let ans = w.server.answer(pending.query()).unwrap();
    assert_eq!(w.client.prepared_len(), 2);

    let done = w.client.finish_counted(&mut pending, &ans).unwrap();
    assert_eq!(done.record, w.oracle.get(1));
    // Frodo has l = 1: theta = 1 settled everything stale.
    assert_eq!(done.counts.settled_cells, stale_before);
    assert_eq!(
        done.counts.settle_madds,
        stale_before * (LWE_DIM as usize + 2 + 1),
        "n per cell, one repair per queued pair, one for the pair in hand"
    );
    assert_eq!(done.counts.rewind_madds, 0);
    assert!(w.client.staleness().is_empty());
    assert!(matches!(
        w.client.finish_counted(&mut bystander, &bystander_ans),
        Err(UipirError::PreparedQueryStale { .. } | UipirError::HintEpochChanged { .. })
    ));
    // The pair finished in hand stays finishable (adopted the new epoch).
    assert_eq!(w.client.finish(&pending, &ans).unwrap(), w.oracle.get(1));
    // The two queued pairs were repaired.
    for index in [2u32, 3] {
        let mut p = w.client.query(index, &mut w.rng).unwrap();
        let a = w.server.answer(p.query()).unwrap();
        assert_eq!(
            w.client.finish_counted(&mut p, &a).unwrap().record,
            w.oracle.get(index)
        );
    }
}

/// With no rule, `finish_counted` is `finish` plus the restricted Rewind's
/// count, and changes nothing.
#[test]
fn rule_less_counted_finish_equals_finish() {
    let mut w = world::<Simple>(21, 200, None);
    for index in 0..8 {
        w.change(vec![Update {
            index,
            value: vec![index + 100, 7],
        }]);
    }
    let hint = w.client.hint().clone();
    let epoch = w.client.hint_epoch();
    for index in 0..N_REC {
        let mut p = w.client.query(index, &mut w.rng).unwrap();
        let a = w.server.answer(p.query()).unwrap();
        let plain = w.client.finish(&p, &a).unwrap();
        let done = w.client.finish_counted(&mut p, &a).unwrap();
        assert_eq!(done.record, plain);
        assert_eq!(done.counts.settled_cells + done.counts.settle_madds, 0);
    }
    assert_eq!(*w.client.hint(), hint);
    assert_eq!(w.client.hint_epoch(), epoch);
    assert_eq!(w.client.settle_rule(), None);
}

/// A rule survives a whole-state move (F is cleared, counts restart) and
/// can be switched on mid-run, counting existing stale cells from then.
#[test]
fn rule_survives_pin_moves_and_can_be_enabled_late() {
    let mut w = world::<Frodo>(31, 200, None);
    for index in 0..5 {
        w.change(vec![Update {
            index,
            value: vec![120 + index, 3],
        }]);
    }
    w.client
        .set_settle_rule(Some(SettleRule::new(2, TouchModel::Full)));
    let c1 = w.query(0);
    assert_eq!(
        (c1.settled_cells, c1.rewind_madds),
        (0, w.client.staleness().support())
    );
    let support = w.client.staleness().support();
    let c2 = w.query(1);
    assert_eq!(c2.settled_cells, support, "second touch is the theta-th");
    assert!(w.client.staleness().is_empty());

    w.change(vec![Update {
        index: 7,
        value: vec![1, 2],
    }]);
    w.client.move_pin_by_patch().unwrap();
    assert!(w.client.staleness().is_empty());
    w.change(vec![Update {
        index: 8,
        value: vec![5, 6],
    }]);
    let c3 = w.query(2);
    assert_eq!(c3.settled_cells, 0, "a fresh count after the move");
    assert_eq!(c3.rewind_madds, 2);
}

/// The rule in the stale-until-settled model, priced like the competitive
/// test (rent 1, settle `θ`): a cell is stale from its first change after its
/// last settle until it is settled, whatever its net change; every model
/// touch of a stale cell pays rent, and the `θ`-th pays the settle price
/// instead, even if the real `F` entry is zero. Also logs each cell's events
/// for the offline dynamic program.
struct ModelRule {
    theta: u64,
    full: bool,
    ell: u32,
    value: Vec<Vec<u32>>,
    stale: BTreeMap<(u32, u32), u64>,
    log: BTreeMap<(u32, u32), Vec<CellEvent>>,
    cost: u64,
}

impl ModelRule {
    fn new(rule: SettleRule, ell: u32, initial: &Oracle) -> Self {
        Self {
            theta: rule.theta.max(1),
            full: rule.touch == TouchModel::Full,
            ell,
            value: (0..N_REC).map(|i| initial.get(i).to_vec()).collect(),
            stale: BTreeMap::new(),
            log: BTreeMap::new(),
            cost: 0,
        }
    }

    fn change(&mut self, record: u32, new: &[u32]) {
        for (c, &v) in new.iter().enumerate() {
            if self.value[record as usize][c] != v {
                self.value[record as usize][c] = v;
                self.stale.entry((record, c as u32)).or_insert(0);
                self.log
                    .entry((record, c as u32))
                    .or_default()
                    .push(CellEvent::Change);
            }
        }
    }

    fn query(&mut self, index: u32) {
        let in_scope = |r: u32, full: bool, ell: u32| full || r % ell == index % ell;
        for ((r, _), events) in self.log.iter_mut() {
            if in_scope(*r, self.full, self.ell) {
                events.push(CellEvent::Touch);
            }
        }
        let keys: Vec<(u32, u32)> = self.stale.keys().copied().collect();
        for (r, c) in keys {
            if !in_scope(r, self.full, self.ell) {
                continue;
            }
            let count = self.stale[&(r, c)];
            if count + 1 >= self.theta {
                self.cost += self.theta;
                self.stale.remove(&(r, c));
            } else {
                self.cost += 1;
                self.stale.insert((r, c), count + 1);
            }
        }
    }

    /// The per-cell offline optimum of the logged events.
    fn opt(&self) -> u64 {
        self.log
            .values()
            .map(|events| opt_one_cell(events, self.theta))
            .sum()
    }
}

/// (d4) Domination, on sequences with cancellations: the real client's
/// rent-plus-settle cost (rent `1`, settle `θ`, as in (d3)) never exceeds
/// the rule's cost in the stale-until-settled model on the same sequence,
/// at every step, and the model's cost is within `(2 − 1/θ)` of the model's
/// offline optimum. So the real client is `(2 − 1/θ)`-competitive against
/// the best schedule of the model, cancellations or not.
#[test]
fn real_cost_is_dominated_by_the_model_and_the_model_is_competitive() {
    let (mut cancels, mut strictly_cheaper) = (0usize, 0usize);
    for touch in [TouchModel::Full, TouchModel::Restricted] {
        for theta in [1u64, 2, 3, 5, 7] {
            for seed in 1..=8u64 {
                let rule = SettleRule::new(theta, touch);
                let mut w = world::<Simple>(seed, 3, Some(rule));
                let mut model = ModelRule::new(rule, w.ell, &w.oracle);
                let mut dice = Dice(seed.wrapping_mul(0xC2B2_AE3D_27D4_EB4F) | 1);
                let mut real = 0u64;
                for step in 0..90 {
                    let what = format!("{touch:?} theta={theta} seed={seed} step={step}");
                    if dice.below(10) < 4 {
                        let first = dice.below(u64::from(N_REC)) as u32;
                        let second = (first + 1 + dice.below(u64::from(N_REC) - 1) as u32) % N_REC;
                        let mut batch = Vec::new();
                        for index in [first, second].into_iter().take(1 + dice.below(2) as usize) {
                            let value: Vec<u32> = (0..W).map(|_| dice.below(3) as u32).collect();
                            model.change(index, &value);
                            batch.push(Update { index, value });
                        }
                        let before = w.stale().len();
                        w.change(batch);
                        cancels += usize::from(w.stale().len() < before);
                    } else {
                        let index = dice.below(u64::from(N_REC)) as u32;
                        let counts = w.query(index);
                        real += counts.rewind_madds as u64 + theta * counts.settled_cells as u64;
                        model.query(index);
                    }
                    assert!(
                        real <= model.cost,
                        "{what}: real {real} > model {}",
                        model.cost
                    );
                }
                strictly_cheaper += usize::from(real < model.cost);
                let opt = model.opt();
                assert!(
                    theta * model.cost <= (2 * theta - 1) * opt,
                    "{touch:?} theta={theta} seed={seed}: model {} vs OPT {opt}",
                    model.cost
                );
                assert!(model.cost >= opt, "the rule cannot beat the optimum");
            }
        }
    }
    assert!(cancels > 50, "non-vacuity: cancellations ({cancels})");
    assert!(
        strictly_cheaper > 10,
        "non-vacuity: a cancelled cell must sometimes cost the client less ({strictly_cheaper})"
    );
}

/// (d5) A cell that cancels while counted is retired, not settled, when due:
/// no multiply-add, no hint rewrite, no epoch bump; its next change starts a
/// new count.
#[test]
fn a_cancelled_cell_is_retired_for_free_and_restarts_after() {
    let mut w = world::<Frodo>(41, 200, Some(SettleRule::new(3, TouchModel::Full)));
    let home = w.oracle.get(2).to_vec();
    let away: Vec<u32> = home.iter().map(|c| c + 1).collect();
    w.change(vec![Update {
        index: 2,
        value: away.clone(),
    }]);
    let (hint, epoch) = (w.client.hint().clone(), w.client.hint_epoch());
    let c1 = w.query(0); // first touch: both cells in F, rented
    assert_eq!(
        (c1.rewind_madds, c1.settled_cells, c1.retired_cells),
        (2, 0, 0)
    );
    w.change(vec![Update {
        index: 2,
        value: home,
    }]); // both cells cancel: F is empty, the counts run on
    assert!(w.client.staleness().is_empty());
    let c2 = w.query(0); // second touch, nothing in F to rent
    assert_eq!(
        (c2.rewind_madds, c2.settled_cells, c2.retired_cells),
        (0, 0, 0)
    );
    let c3 = w.query(0); // third touch: due, but at zero: retired
    assert_eq!(
        (
            c3.rewind_madds,
            c3.settled_cells,
            c3.settle_madds,
            c3.retired_cells
        ),
        (0, 0, 0, 2)
    );
    assert_eq!(*w.client.hint(), hint, "a retirement patches nothing");
    assert_eq!(w.client.hint_epoch(), epoch, "and invalidates nothing");

    // The next change starts a new count: rented twice, settled on the third.
    w.change(vec![Update {
        index: 2,
        value: away,
    }]);
    let d1 = w.query(0);
    let d2 = w.query(0);
    assert_eq!((d1.rewind_madds, d1.settled_cells), (2, 0));
    assert_eq!((d2.rewind_madds, d2.settled_cells), (2, 0));
    let d3 = w.query(0);
    assert_eq!(
        (d3.rewind_madds, d3.settled_cells, d3.retired_cells),
        (0, 2, 0)
    );
    assert_eq!(d3.settle_madds, 2 * LWE_DIM as usize);
    assert!(w.client.staleness().is_empty());
}
