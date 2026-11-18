//! Partial settle (N1 R1): `Client::settle_cells` folds chosen cells of `F`
//! into the hint, so `hint = A·(D_now − F)` keeps holding with a hint that
//! describes no single version of the database.
//!
//! (a) the invariant, bit-exact against `compute_hint`, after random
//!     interleavings of batches, queries, partial settles and whole settles;
//! (b) decode correctness across partial settles, fresh and precomputed
//!     queries, and the typed rejection of an in-flight precomputed query;
//! (e) the lazy (secret-side) form after settles;
//! (f) server-side `Rewind` refuses a client that has partially settled.

mod common;

use common::{Oracle, random_records};
use proptest::prelude::*;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{
    Database, Frodo, Layout, LweConfig, LweScheme, PublicMatrix, Simple, compute_hint,
    expand_public_matrix, setup,
};
use rrpir_uipir::{CellId, Client, Server, UipirError, Update};

const PLAINTEXT_BITS: u32 = 8;
const LWE_DIM: u32 = 40;
const RECORD_CELLS: u32 = 2;
const NUM_RECORDS: u32 = 18; // Simple: l = round(sqrt(18/2)) = 3; Frodo: l = 1

/// A tiny deterministic dice (xorshift), independent of `rand`'s API.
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
    let built = setup::<S>(config, db, [seed as u8 ^ 0x5C; 32]).unwrap();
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
    /// One batch of up to three updates to distinct records.
    fn batch(&mut self) {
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
        self.oracle.apply(&batch);
        let trans = self.server.apply_batch(&batch).unwrap();
        self.client.apply_transcript(&trans).unwrap();
    }

    /// A random subset of the stale cells, plus a never-stale cell and a
    /// repeat (both must be ignored).
    fn random_subset(&mut self) -> Vec<CellId> {
        let mut cells: Vec<CellId> = self
            .client
            .staleness()
            .to_cell_deltas()
            .into_iter()
            .filter(|_| self.dice.chance(50))
            .map(|d| CellId {
                record: d.record,
                cell: d.cell,
            })
            .collect();
        cells.push(CellId {
            record: NUM_RECORDS - 1,
            cell: RECORD_CELLS - 1,
        });
        if let Some(first) = cells.first().copied() {
            cells.push(first);
        }
        cells
    }

    /// `hint == compute_hint(D_now − F)`, bit for bit, with `D_now − F` in `[0,p)`.
    fn assert_invariant(&self, what: &str) {
        let mut pinned: Vec<Vec<i64>> = (0..NUM_RECORDS)
            .map(|i| self.oracle.get(i).iter().map(|&c| i64::from(c)).collect())
            .collect();
        for d in self.client.staleness().to_cell_deltas() {
            pinned[d.record as usize][d.cell as usize] -= i64::from(d.delta);
        }
        let flat: Vec<u32> = pinned
            .iter()
            .flatten()
            .map(|&c| {
                assert!(
                    (0..1i64 << PLAINTEXT_BITS).contains(&c),
                    "{what}: D − F left [0,p)"
                );
                c as u32
            })
            .collect();
        let params = self.client.params();
        let db = Database::from_records(params.layout(), &flat, PLAINTEXT_BITS).unwrap();
        assert_eq!(
            *self.client.hint(),
            compute_hint(params, &self.matrix, &db),
            "{what}: hint != A·(D_now − F)"
        );
    }

    /// Query `index`, answer it and decode it with the eager and the lazy
    /// form; both must equal the oracle. `prepared` queries are queued first.
    fn read_all_ways(&mut self, index: u32, prepared: bool, what: &str) {
        if prepared {
            self.client.prepare(1, &mut self.rng);
        }
        let pending = self.client.query(index, &mut self.rng).unwrap();
        let ans = self.server.answer(pending.query()).unwrap();
        let want = self.oracle.get(index).to_vec();
        assert_eq!(
            self.client.finish(&pending, &ans).unwrap(),
            want,
            "{what}: eager, prepared={prepared}, record {index}"
        );
        let (lazy, ops) = self
            .client
            .read_current_lazy_counted(&pending, &ans)
            .unwrap();
        assert_eq!(
            lazy, want,
            "{what}: lazy, prepared={prepared}, record {index}"
        );
        let ell = self.client.params().layout().records_per_row();
        let expected_ops = self
            .client
            .staleness()
            .records()
            .filter(|(r, _)| r % ell == index % ell)
            .map(|(_, cells)| cells.len())
            .sum::<usize>();
        assert_eq!(
            ops, expected_ops,
            "{what}: one multiply-add per stale cell in cols(i)"
        );
    }
}

/// One random interleaving of every kind of step, checking the invariant
/// after each and decoding after the reads.
/// Returns how many partial settles (leaving no single-version pin) happened.
fn drive<S: LweScheme>(seed: u64, steps: usize) -> usize {
    let mut fx = fixture::<S>(seed);
    fx.assert_invariant("start");
    let mut partial_settles = 0;
    for step in 0..steps {
        let what = format!("seed {seed} step {step}");
        match fx.dice.below(6) {
            0 | 1 => fx.batch(),
            2 => {
                let index = fx.dice.below(u64::from(NUM_RECORDS)) as u32;
                let prepared = fx.dice.chance(50);
                fx.read_all_ways(index, prepared, &what);
            }
            3 | 4 => {
                let before = fx.client.hint_epoch().generation();
                let support = fx.client.staleness().support();
                let cells = fx.random_subset();
                let spent = fx.client.settle_cells(&cells).unwrap();
                let settled = support - fx.client.staleness().support();
                let n = LWE_DIM as usize;
                let queued = fx.client.prepared_len();
                assert_eq!(spent, settled * (n + queued), "{what}: exact settle count");
                let bumped = fx.client.hint_epoch().generation() != before;
                assert_eq!(
                    bumped,
                    settled > 0,
                    "{what}: epoch bumps iff something settled"
                );
                if settled > 0 && !fx.client.staleness().is_empty() {
                    assert_eq!(fx.client.pin(), None, "{what}");
                    partial_settles += 1;
                }
            }
            _ => {
                if fx.dice.chance(30) {
                    fx.client.prepare(2, &mut fx.rng);
                }
                fx.client.move_pin_by_patch().unwrap();
                assert!(fx.client.staleness().is_empty());
                assert_eq!(fx.client.pin(), Some(fx.client.version()));
            }
        }
        fx.assert_invariant(&what);
    }
    partial_settles
}

/// (a) the invariant after random interleavings, both schemes.
#[test]
fn hint_equals_a_times_d_now_minus_f_after_random_interleavings() {
    let mut partial = 0;
    for seed in 1..=6u64 {
        partial += drive::<Frodo>(seed, 60);
        partial += drive::<Simple>(seed, 60);
    }
    assert!(
        partial >= 20,
        "non-vacuity: only {partial} partial settles happened"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn invariant_proptest(seed in 1u64..u64::MAX, simple in any::<bool>()) {
        if simple { drive::<Simple>(seed, 30); } else { drive::<Frodo>(seed, 30); }
    }
}

/// (b) a fresh query in flight survives a settle (its `Recover` reads the
/// live hint); a precomputed one is rejected with a typed error; queued
/// precomputed pairs are repaired and decode correctly afterwards.
fn in_flight_across_a_settle<S: LweScheme>() {
    let mut fx = fixture::<S>(77);
    for _ in 0..3 {
        fx.batch();
    }
    assert!(
        fx.client.staleness().support() > 1,
        "need a proper subset to settle"
    );

    // A fresh and a precomputed query, both in flight; two more queued.
    let fresh = fx.client.query(4, &mut fx.rng).unwrap();
    fx.client.prepare(3, &mut fx.rng);
    let in_flight = fx.client.query(5, &mut fx.rng).unwrap();
    let ans_fresh = fx.server.answer(fresh.query()).unwrap();
    let ans_prepared = fx.server.answer(in_flight.query()).unwrap();
    assert_eq!(fx.client.prepared_len(), 2);
    let gen_before = fx.client.hint_epoch().generation();

    let first = fx.client.staleness().to_cell_deltas()[0];
    let spent = fx
        .client
        .settle_cells(&[CellId {
            record: first.record,
            cell: first.cell,
        }])
        .unwrap();
    assert_eq!(
        spent,
        LWE_DIM as usize + 2,
        "n for the patch, one repair per queued pair"
    );
    assert_eq!(fx.client.hint_epoch().generation(), gen_before + 1);
    assert_eq!(fx.client.pin(), None);

    assert_eq!(
        fx.client.finish(&fresh, &ans_fresh).unwrap(),
        fx.oracle.get(4),
        "a fresh query survives a settle"
    );
    for result in [
        fx.client.finish(&in_flight, &ans_prepared),
        fx.client.read_at_pin(&in_flight, &ans_prepared),
        fx.client.read_current_lazy(&in_flight, &ans_prepared),
    ] {
        assert!(
            matches!(
                result,
                Err(UipirError::PreparedQueryStale {
                    issued_at_pin: Some(0),
                    current_pin: None
                })
            ),
            "{result:?}"
        );
    }

    // The two queued pairs were repaired by the settle: they decode.
    for index in [6u32, 7] {
        let pending = fx.client.query(index, &mut fx.rng).unwrap();
        let ans = fx.server.answer(pending.query()).unwrap();
        assert_eq!(
            fx.client.finish(&pending, &ans).unwrap(),
            fx.oracle.get(index)
        );
        assert_eq!(
            fx.client.read_current_lazy(&pending, &ans).unwrap(),
            fx.oracle.get(index)
        );
    }

    // A second partial settle while a pair issued *after* the first one is
    // in flight: also rejected, now as an epoch change (pin None -> None).
    fx.client.prepare(1, &mut fx.rng);
    let in_flight = fx.client.query(1, &mut fx.rng).unwrap();
    let ans = fx.server.answer(in_flight.query()).unwrap();
    let second = fx.client.staleness().to_cell_deltas();
    if second.len() > 1 {
        fx.client
            .settle_cells(&[CellId {
                record: second[0].record,
                cell: second[0].cell,
            }])
            .unwrap();
        assert_eq!(fx.client.pin(), None);
        assert!(matches!(
            fx.client.finish(&in_flight, &ans),
            Err(UipirError::HintEpochChanged { .. })
        ));
    }
}

#[test]
fn in_flight_queries_across_a_partial_settle() {
    in_flight_across_a_settle::<Frodo>();
    in_flight_across_a_settle::<Simple>();
}

/// A settle that names nothing stale is a no-op: no hint write, no epoch
/// bump, pin unchanged; settling everything is the old pin move.
#[test]
fn empty_and_total_settles() {
    let mut fx = fixture::<Frodo>(5);
    fx.batch();
    fx.batch();
    let epoch = fx.client.hint_epoch();
    let hint = fx.client.hint().clone();
    assert_eq!(
        fx.client
            .settle_cells(&[
                CellId {
                    record: NUM_RECORDS - 1,
                    cell: 0
                },
                CellId {
                    record: 0,
                    cell: 99
                }
            ])
            .unwrap(),
        0
    );
    assert_eq!(fx.client.hint_epoch(), epoch);
    assert_eq!(*fx.client.hint(), hint);
    assert_eq!(fx.client.pin(), Some(0));

    // Settling every stale cell empties F: pinned at the current version.
    let all: Vec<CellId> = fx
        .client
        .staleness()
        .to_cell_deltas()
        .iter()
        .map(|d| CellId {
            record: d.record,
            cell: d.cell,
        })
        .collect();
    let support = all.len();
    assert_eq!(
        fx.client.settle_cells(&all).unwrap(),
        support * LWE_DIM as usize
    );
    assert!(fx.client.staleness().is_empty());
    assert_eq!(fx.client.pin(), Some(fx.client.version()));
    assert_eq!(fx.client.public_staleness().batches_since_pin, 0);
    fx.assert_invariant("after settling everything");
}

/// `batches_since_pin` counts from the last whole-state event and is not
/// moved by a partial settle (it is public; a partial settle is not).
#[test]
fn public_staleness_ignores_partial_settles() {
    let mut fx = fixture::<Frodo>(9);
    for _ in 0..3 {
        fx.batch();
    }
    assert_eq!(fx.client.public_staleness().batches_since_pin, 3);
    let first = fx.client.staleness().to_cell_deltas()[0];
    fx.client
        .settle_cells(&[CellId {
            record: first.record,
            cell: first.cell,
        }])
        .unwrap();
    let s = fx.client.public_staleness();
    assert_eq!(s.batches_since_pin, 3);
    assert_eq!(s.support, fx.client.staleness().support());
    fx.batch();
    assert_eq!(fx.client.public_staleness().batches_since_pin, 4);
    fx.client.move_pin_by_patch().unwrap();
    assert_eq!(fx.client.public_staleness().batches_since_pin, 0);
}

/// (f) A server-rewound answer cannot be decoded by a client whose hint is
/// at no single version: the server cannot know the client's per-cell `F`.
/// The client has no pin to name to the server, and both server-rewound
/// finishing paths refuse with a typed error; after a whole-state move the
/// path works again.
#[test]
fn server_side_rewind_refuses_a_partially_settled_client() {
    let mut fx = fixture::<Frodo>(31);
    fx.server.track_pin(0).unwrap();
    for _ in 0..3 {
        fx.batch();
    }
    // Before any settle the server-rewound path works.
    let pending = fx.client.query(2, &mut fx.rng).unwrap();
    let rewound = fx.server.answer_rewound(pending.query(), 0).unwrap();
    assert_eq!(
        fx.client.finish_rewound(&pending, &rewound).unwrap(),
        fx.oracle.get(2)
    );

    let first = fx.client.staleness().to_cell_deltas()[0];
    fx.client
        .settle_cells(&[CellId {
            record: first.record,
            cell: first.cell,
        }])
        .unwrap();
    assert_eq!(fx.client.pin(), None);

    // Even a perfectly good answer the server rewound to the old pin 0 is
    // refused, on every server-rewound path.
    let pending = fx.client.query(2, &mut fx.rng).unwrap();
    let rewound = fx.server.answer_rewound(pending.query(), 0).unwrap();
    assert_eq!(
        fx.client.finish_rewound(&pending, &rewound),
        Err(UipirError::NoSingleVersionPin)
    );
    assert_eq!(
        fx.client.read_at_pin_rewound(&pending, &rewound),
        Err(UipirError::NoSingleVersionPin)
    );
    // The client-rewound path on a plain answer is unaffected.
    let plain = fx.server.answer(pending.query()).unwrap();
    assert_eq!(
        fx.client.finish(&pending, &plain).unwrap(),
        fx.oracle.get(2)
    );

    // Whole-state move: a pin again, and server-side Rewind at that pin.
    fx.client.move_pin_by_patch().unwrap();
    let pin = fx
        .client
        .pin()
        .expect("a whole-state move restores the pin");
    fx.server.track_pin(pin).unwrap();
    let pending = fx.client.query(2, &mut fx.rng).unwrap();
    let rewound = fx.server.answer_rewound(pending.query(), pin).unwrap();
    assert_eq!(
        fx.client.finish_rewound(&pending, &rewound).unwrap(),
        fx.oracle.get(2)
    );
}
