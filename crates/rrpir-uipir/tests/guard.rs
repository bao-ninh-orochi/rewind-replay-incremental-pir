//! The storage guard (N1 R2 "Remarks"): a cap on `|supp F|`, enforced at the
//! end of `apply_transcript`, settling the oldest stale cells first down to a
//! low-water mark.
//!
//! (a) the hint invariant `hint = A·(D_now − F)` holds bit-exactly with the
//!     guard active, under random interleavings of batches, queries (fresh
//!     and precomputed), the per-cell rule, partial settles and pin moves;
//! (b) the support never exceeds the cap after the guard ran, and every
//!     triggered run lands at most at the low-water mark with exact counts;
//! (c) cap = ∞ behaves exactly like no guard (same `F`, hint, epoch);
//! (d) the settled cells are the oldest ones;
//! (e) decoding stays correct, and a precomputed query in flight across a
//!     triggered run is rejected with a typed error while a fresh one lives.

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{
    Database, Frodo, Layout, LweConfig, LweScheme, PublicMatrix, Simple, compute_hint,
    expand_public_matrix, setup,
};
use rrpir_uipir::{
    CellId, Client, Server, SettleRule, StorageGuard, TouchModel, UipirError, Update,
};

const PLAINTEXT_BITS: u32 = 8;
const LWE_DIM: u32 = 40;
const RECORD_CELLS: u32 = 2;
const NUM_RECORDS: u32 = 18;

struct Dice(u64);

impl Dice {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

struct Fixture<S: LweScheme> {
    server: Server<S>,
    client: Client<S>,
    oracle: Oracle,
    matrix: PublicMatrix,
    rng: ChaCha20Rng,
    dice: Dice,
}

fn fixture<S: LweScheme>(seed: u64) -> Fixture<S> {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, seed | 1);
    let layout = Layout::for_scheme::<S>(NUM_RECORDS, RECORD_CELLS).unwrap();
    let config = LweConfig::new(LWE_DIM, PLAINTEXT_BITS).unwrap();
    let db = Database::from_records(layout, &initial, PLAINTEXT_BITS).unwrap();
    let built = setup::<S>(config, db, [seed as u8 ^ 0x6A; 32]).unwrap();
    let (server, public) = Server::new(built, 0);
    let matrix = expand_public_matrix::<S>(&public.params);
    Fixture {
        server,
        client: Client::<S>::new(&public, 0),
        oracle: Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS),
        matrix,
        rng: ChaCha20Rng::seed_from_u64(seed),
        dice: Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
    }
}

impl<S: LweScheme> Fixture<S> {
    /// A random batch of 1-3 updates to distinct records with fresh values.
    fn random_batch(&mut self) -> Vec<Update> {
        let count = 1 + self.dice.below(3) as usize;
        let mut used = Vec::new();
        let mut batch = Vec::new();
        while batch.len() < count {
            let index = self.dice.below(u64::from(NUM_RECORDS)) as u32;
            if used.contains(&index) {
                continue;
            }
            used.push(index);
            let value = (0..RECORD_CELLS)
                .map(|_| self.dice.below(1 << PLAINTEXT_BITS) as u32)
                .collect();
            batch.push(Update { index, value });
        }
        batch
    }

    /// Apply `batch` through the server to the oracle and the client; return
    /// what the guard did.
    fn apply(&mut self, batch: &[Update]) -> rrpir_uipir::GuardCounts {
        self.oracle.apply(batch);
        let trans = self.server.apply_batch(batch).unwrap();
        self.client.apply_transcript_counted(&trans).unwrap()
    }

    fn assert_invariant(&self, what: &str) {
        let mut pinned: Vec<Vec<i64>> = (0..NUM_RECORDS)
            .map(|i| self.oracle.get(i).iter().map(|&c| i64::from(c)).collect())
            .collect();
        for d in self.client.staleness().to_cell_deltas() {
            pinned[d.record as usize][d.cell as usize] -= i64::from(d.delta);
        }
        let flat: Vec<u32> = pinned.iter().flatten().map(|&c| c as u32).collect();
        let params = self.client.params();
        let db = Database::from_records(params.layout(), &flat, PLAINTEXT_BITS).unwrap();
        assert_eq!(
            *self.client.hint(),
            compute_hint(params, &self.matrix, &db),
            "{what}: hint != A·(D_now − F)"
        );
    }

    fn read(&mut self, index: u32, prepared: bool, what: &str) {
        if prepared {
            self.client.prepare(1, &mut self.rng);
        }
        let pending = self.client.query(index, &mut self.rng).unwrap();
        let ans = self.server.answer(pending.query()).unwrap();
        assert_eq!(
            self.client.finish(&pending, &ans).unwrap(),
            self.oracle.get(index),
            "{what}: record {index}, prepared={prepared}"
        );
    }
}

/// One random interleaving with the guard (and optionally the per-cell
/// rule). Returns how many guard runs happened.
fn drive<S: LweScheme>(seed: u64, steps: usize, cap: usize, low: usize, rule: bool) -> usize {
    let mut fx = fixture::<S>(seed);
    let guard = StorageGuard::new(cap).with_low_water(low);
    fx.client.set_storage_guard(Some(guard));
    if rule {
        fx.client
            .set_settle_rule(Some(SettleRule::new(3, TouchModel::Restricted)));
    }
    let mut runs = 0;
    let mut totals = rrpir_uipir::GuardCounts::default();
    for step in 0..steps {
        let what = format!("seed {seed} step {step} cap {cap} low {low} rule {rule}");
        match fx.dice.below(8) {
            0..=3 => {
                let batch = fx.random_batch();
                let before = fx.client.hint_epoch().generation();
                let queued = fx.client.prepared_len();
                let counts = fx.apply(&batch);
                assert!(fx.client.staleness().support() <= cap, "{what}: over cap");
                if counts.runs == 1 {
                    runs += 1;
                    assert!(fx.client.staleness().support() <= low, "{what}: above low");
                    assert!(counts.settled_cells > 0);
                    assert_eq!(
                        counts.settle_madds,
                        counts.settled_cells * (LWE_DIM as usize + queued),
                        "{what}: exact madds"
                    );
                    assert_ne!(fx.client.hint_epoch().generation(), before);
                } else {
                    assert_eq!(counts, rrpir_uipir::GuardCounts::default(), "{what}");
                    assert_eq!(fx.client.hint_epoch().generation(), before, "{what}");
                }
                totals = totals.plus(counts);
            }
            4 | 5 => {
                let index = fx.dice.below(u64::from(NUM_RECORDS)) as u32;
                let prepared = fx.dice.chance(50);
                fx.read(index, prepared, &what);
                if rule {
                    // finish_counted may settle through the rule; the guard
                    // order must stay consistent with F afterwards.
                    let mut p = fx.client.query(index, &mut fx.rng).unwrap();
                    let ans = fx.server.answer(p.query()).unwrap();
                    let done = fx.client.finish_counted(&mut p, &ans).unwrap();
                    assert_eq!(done.record, fx.oracle.get(index), "{what}: counted");
                }
            }
            6 => {
                let cells: Vec<CellId> = fx
                    .client
                    .staleness()
                    .to_cell_deltas()
                    .into_iter()
                    .filter(|_| fx.dice.chance(40))
                    .map(|d| CellId {
                        record: d.record,
                        cell: d.cell,
                    })
                    .collect();
                fx.client.settle_cells(&cells).unwrap();
            }
            _ => {
                if fx.dice.chance(30) {
                    fx.client.prepare(2, &mut fx.rng);
                }
                fx.client.move_pin_by_patch().unwrap();
            }
        }
        fx.assert_invariant(&what);
    }
    assert_eq!(fx.client.guard_totals(), totals, "seed {seed}: totals");
    runs
}

#[test]
fn invariant_cap_and_exact_counts_under_random_interleavings() {
    let mut runs = 0;
    for seed in 1..=5u64 {
        for (cap, low) in [(3usize, 1usize), (6, 3), (10, 10), (0, 0)] {
            for rule in [false, true] {
                runs += drive::<Frodo>(seed, 40, cap, low, rule);
                runs += drive::<Simple>(seed, 40, cap, low, rule);
            }
        }
    }
    assert!(runs >= 100, "non-vacuity: only {runs} guard runs");
}

/// (c) With `cap = ∞` two clients driven by the same stream stay identical.
#[test]
fn unbounded_guard_behaves_like_no_guard() {
    fn run<S: LweScheme>(seed: u64) {
        let mut a = fixture::<S>(seed);
        let mut b = fixture::<S>(seed);
        b.client.set_storage_guard(Some(StorageGuard::unbounded()));
        for step in 0..40 {
            let batch = a.random_batch();
            let _ = b.random_batch(); // keep b's dice in step
            let ca = a.apply(&batch);
            let cb = b.apply(&batch);
            assert_eq!(ca, rrpir_uipir::GuardCounts::default());
            assert_eq!(cb, rrpir_uipir::GuardCounts::default());
            if step % 7 == 3 {
                let cells: Vec<CellId> = a
                    .client
                    .staleness()
                    .to_cell_deltas()
                    .iter()
                    .take(2)
                    .map(|d| CellId {
                        record: d.record,
                        cell: d.cell,
                    })
                    .collect();
                assert_eq!(
                    a.client.settle_cells(&cells).unwrap(),
                    b.client.settle_cells(&cells).unwrap()
                );
            }
            assert_eq!(a.client.hint(), b.client.hint());
            assert_eq!(a.client.staleness().to_cell_deltas(), {
                b.client.staleness().to_cell_deltas()
            });
            assert_eq!(a.client.hint_epoch(), b.client.hint_epoch());
            assert_eq!(a.client.pin(), b.client.pin());
        }
        assert_eq!(b.client.guard_totals(), rrpir_uipir::GuardCounts::default());
        b.assert_invariant("unbounded");
    }
    for seed in 1..=3 {
        run::<Frodo>(seed);
        run::<Simple>(seed);
    }
}

/// (d) Oldest first: one record changed per batch, cap 6 cells (3 records),
/// low-water 2 (1 record). After the fourth record's batch the support is 8
/// > 6, so the guard settles down to 2: only the newest record stays stale.
#[test]
fn settles_the_oldest_cells_first() {
    for_scheme::<Frodo>();
    for_scheme::<Simple>();

    fn for_scheme<S: LweScheme>() {
        let mut fx = fixture::<S>(9);
        fx.client
            .set_storage_guard(Some(StorageGuard::new(6).with_low_water(2)));
        // Records that are certain to differ from the initial ones.
        let order = [5u32, 11, 2, 16, 7];
        for (k, &r) in order.iter().enumerate() {
            let value: Vec<u32> = fx
                .oracle
                .get(r)
                .iter()
                .map(|&c| (c + 1 + k as u32) % 256)
                .collect();
            let counts = fx.apply(&[Update { index: r, value }]);
            let stale: Vec<u32> = {
                let mut v: Vec<u32> = fx.client.staleness().records().map(|(r, _)| r).collect();
                v.sort_unstable();
                v
            };
            match k {
                0..=2 => {
                    assert_eq!(counts.runs, 0);
                    let mut want = order[..=k].to_vec();
                    want.sort_unstable();
                    assert_eq!(stale, want);
                }
                3 => {
                    assert_eq!(counts.runs, 1);
                    assert_eq!(counts.settled_cells, 6, "8 stale -> 2");
                    assert_eq!(stale, vec![16], "only the newest record stays");
                }
                _ => {
                    assert_eq!(counts.runs, 0, "4 cells <= cap");
                    assert_eq!(stale, vec![7, 16]);
                }
            }
            fx.assert_invariant("oldest first");
        }
        assert_eq!(fx.client.guard_totals().settled_cells, 6);
    }
}

/// (e) A precomputed query in flight across a triggered run is rejected
/// with a typed error, a fresh one still decodes; queued pairs are repaired
/// (counted in the madds) and decode correctly afterwards.
#[test]
fn in_flight_queries_across_a_triggered_run() {
    let mut fx = fixture::<Frodo>(21);
    fx.client.set_storage_guard(Some(StorageGuard::new(0)));
    let fresh = fx.client.query(3, &mut fx.rng).unwrap(); // queue empty: fresh
    fx.client.prepare(2, &mut fx.rng);
    let prepared = fx.client.query(4, &mut fx.rng).unwrap();
    let ans_fresh = fx.server.answer(fresh.query()).unwrap();
    let ans_prepared = fx.server.answer(prepared.query()).unwrap();

    let batch = fx.random_batch();
    let counts = fx.apply(&batch);
    assert_eq!(counts.runs, 1);
    assert_eq!(fx.client.prepared_len(), 1);
    assert_eq!(
        counts.settle_madds,
        counts.settled_cells * (LWE_DIM as usize + 1)
    );
    assert!(fx.client.staleness().is_empty());
    assert_eq!(fx.client.pin(), Some(fx.client.version()));
    // The answers are for version 0 and the client is at 1 now, so a decode
    // is refused either way; the epoch check of the stale *prepared* query
    // comes first and is typed.
    assert!(fx.client.finish(&fresh, &ans_fresh).is_err());
    let err = fx.client.finish(&prepared, &ans_prepared).unwrap_err();
    assert!(
        matches!(
            err,
            UipirError::PreparedQueryStale { .. } | UipirError::HintEpochChanged { .. }
        ),
        "{err:?}"
    );
    fx.assert_invariant("after run");
    // A new fresh and a new prepared query decode correctly.
    fx.read(5, false, "fresh after run");
    fx.read(6, true, "prepared after run");
}

/// A cell that was settled and changed again re-enters at the back of the
/// arrival order, not at its old place.
#[test]
fn a_re_entered_cell_is_young_again() {
    let mut fx = fixture::<Frodo>(33);
    // Cap 5 cells, low-water 4: a run settles two cells, one record.
    fx.client
        .set_storage_guard(Some(StorageGuard::new(5).with_low_water(4)));
    let bump = |fx: &Fixture<Frodo>, r: u32, by: u32| Update {
        index: r,
        value: fx.oracle.get(r).iter().map(|&c| (c + by) % 256).collect(),
    };
    // Every cell of each record changes (+1/+2), so 2 cells per record.
    let b = bump(&fx, 5, 1);
    fx.apply(&[b]);
    let b = bump(&fx, 11, 1);
    fx.apply(&[b]);
    let cells = [CellId { record: 5, cell: 0 }, CellId { record: 5, cell: 1 }];
    fx.client.settle_cells(&cells).unwrap();
    let b = bump(&fx, 5, 2); // record 5 re-enters, younger than record 11
    fx.apply(&[b]);
    assert_eq!(fx.client.staleness().support(), 4);
    let b = bump(&fx, 2, 1);
    let counts = fx.apply(&[b]); // 6 > 5: settle the 2 oldest cells
    assert_eq!((counts.runs, counts.settled_cells), (1, 2));
    let mut stale: Vec<u32> = fx.client.staleness().records().map(|(r, _)| r).collect();
    stale.sort_unstable();
    assert_eq!(stale, vec![2, 5], "record 11 was oldest and is settled");
    fx.assert_invariant("re-entry");
}

/// The guard's order is the rule's queue: a cell keeps its place when its `F`
/// entry cancels and comes back (it is still "stale since its first change"),
/// unlike a cell that was settled.
#[test]
fn a_cancelled_and_returned_cell_keeps_its_place() {
    let mut fx = fixture::<Frodo>(34);
    fx.client
        .set_storage_guard(Some(StorageGuard::new(5).with_low_water(4)));
    let home5 = fx.oracle.get(5).to_vec();
    let bump = |fx: &Fixture<Frodo>, r: u32, by: u32| Update {
        index: r,
        value: fx.oracle.get(r).iter().map(|&c| (c + by) % 256).collect(),
    };
    let b = bump(&fx, 5, 1);
    fx.apply(&[b]); // record 5 is oldest
    let b = bump(&fx, 11, 1);
    fx.apply(&[b]);
    fx.apply(&[Update {
        index: 5,
        value: home5,
    }]); // 5 cancels: F holds only record 11
    assert_eq!(fx.client.staleness().support(), 2);
    let b = bump(&fx, 5, 2);
    fx.apply(&[b]); // 5 returns, in its old place, before 11
    let b = bump(&fx, 2, 1);
    let counts = fx.apply(&[b]); // 6 > 5: settle the 2 oldest cells
    assert_eq!((counts.runs, counts.settled_cells), (1, 2));
    let mut stale: Vec<u32> = fx.client.staleness().records().map(|(r, _)| r).collect();
    stale.sort_unstable();
    assert_eq!(stale, vec![2, 11], "record 5 kept its place and is settled");
    fx.assert_invariant("cancel and return");
}

/// A cancelled cell holds no storage: the guard retires it for free when it
/// meets it at the front of the order (nothing to settle, no multiply-adds),
/// and settles the oldest cells that are in `F` instead.
#[test]
fn the_guard_retires_cancelled_cells_and_settles_stale_ones() {
    let mut fx = fixture::<Frodo>(35);
    fx.client
        .set_storage_guard(Some(StorageGuard::new(5).with_low_water(4)));
    let home5 = fx.oracle.get(5).to_vec();
    let bump = |fx: &Fixture<Frodo>, r: u32, by: u32| Update {
        index: r,
        value: fx.oracle.get(r).iter().map(|&c| (c + by) % 256).collect(),
    };
    let b = bump(&fx, 5, 1);
    fx.apply(&[b]); // oldest, will cancel
    let b = bump(&fx, 11, 1);
    fx.apply(&[b]);
    fx.apply(&[Update {
        index: 5,
        value: home5,
    }]);
    let b = bump(&fx, 2, 1);
    fx.apply(&[b]);
    assert_eq!(fx.client.staleness().support(), 4);
    let b = bump(&fx, 7, 1);
    let counts = fx.apply(&[b]); // 6 > 5: down to 4; record 5 is skipped
    assert_eq!((counts.runs, counts.settled_cells), (1, 2));
    assert_eq!(counts.settle_madds, 2 * LWE_DIM as usize, "n per cell");
    let mut stale: Vec<u32> = fx.client.staleness().records().map(|(r, _)| r).collect();
    stale.sort_unstable();
    assert_eq!(stale, vec![2, 7], "record 11 was the oldest cell in F");
    fx.assert_invariant("guard retired a cancelled cell");
}
