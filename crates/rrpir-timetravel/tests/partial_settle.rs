//! Time travel with partial settles in the window (N1 R3): an as-of read is
//! `D_t[i] = D̄[i] + F[i] − F_{t→k}[i]`, where `D̄` is whatever the hint
//! describes (no single version once cells were settled individually), `F`
//! is the client's live staleness (which a settle shrinks in step with `D̄`)
//! and `F_{t→k}` comes from the archive, which no settle touches.
//!
//! These tests settle random subsets of the stale cells *between batches*
//! and re-verify **every record at every version of the window** after each
//! settle, over the plain construction (both schemes, fresh and precomputed
//! queries) and over the incremental one (slots, `⊥`, inserts and deletes).
//! The workload changes every record every round, so a sign error in the
//! combination cannot hide behind unchanged data; each test asserts the
//! fraction of checked pairs that differ from the current version, and that
//! partial settles that left no single-version pin actually happened.

mod common;

use common::Oracle;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_iipir::{IncClient, IncOp, IncServer, ResizeMode};
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, LweScheme, Simple, setup};
use rrpir_timetravel::{TimeTravelClient, TtError};
use rrpir_uipir::{CellId, Client, IndexReader, Server, UipirError, Update};

const PLAINTEXT_BITS: u32 = 8;
const RECORD_CELLS: u32 = 2;

struct Dice(u64);

impl Dice {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

/// Every record gets a new, never-repeating value each round (an odd
/// multiplier is a bijection mod `2^8`).
fn dense_value(round: u32, record: u32) -> Vec<u32> {
    (0..RECORD_CELLS)
        .map(|cell| {
            (round.wrapping_mul(37) + record.wrapping_mul(11) + cell)
                .wrapping_mul(13)
                .wrapping_add(5)
                % (1 << PLAINTEXT_BITS)
        })
        .collect()
}

/// A random subset (about half) of the client's currently stale cells.
fn random_subset<C: IndexReader>(inner: &C, dice: &mut Dice) -> Vec<CellId> {
    inner
        .staleness()
        .to_cell_deltas()
        .into_iter()
        .filter(|_| dice.below(2) == 0)
        .map(|d| CellId {
            record: d.record,
            cell: d.cell,
        })
        .collect()
}

#[derive(Default)]
struct Coverage {
    checked: u32,
    differing: u32,
    no_single_pin: u32,
}

// ---- plain construction ---------------------------------------------------

fn uipir_check_all<S: LweScheme>(
    tt: &mut TimeTravelClient<Client<S>>,
    server: &Server<S>,
    oracle: &Oracle,
    num_records: u32,
    rng: &mut ChaCha20Rng,
    cov: &mut Coverage,
) {
    let cur = tt.inner().version();
    for record in 0..num_records {
        // Alternate fresh and precomputed queries.
        if record % 2 == 1 {
            tt.prepare(1, rng);
        }
        let pending = tt.query(record, rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        for t in *tt.reach().start()..=*tt.reach().end() {
            let got = tt.finish_as_of(&pending, &ans, t).unwrap();
            assert_eq!(got, oracle.at(t, record), "record={record} t={t}");
            cov.checked += 1;
            if oracle.at(t, record) != oracle.at(cur, record) {
                cov.differing += 1;
            }
        }
        // `history` (one query, the whole retained history) agrees too.
        let history = tt.history(&pending, &ans).unwrap();
        for (t, value) in history {
            assert_eq!(
                value,
                oracle.at(t, record),
                "history: record={record} t={t}"
            );
        }
    }
}

fn uipir_run<S: LweScheme>(num_records: u32, seed: u64) -> Coverage {
    let layout = Layout::for_scheme::<S>(num_records, RECORD_CELLS).unwrap();
    let config = LweConfig::new(40, PLAINTEXT_BITS).unwrap();
    let initial: Vec<u32> = (0..num_records)
        .flat_map(|r| dense_value(100 + r, r))
        .collect();
    let db = Database::from_records(layout, &initial, PLAINTEXT_BITS).unwrap();
    let built = setup::<S>(config, db, [seed as u8; 32]).unwrap();
    let (mut server, public) = Server::new(built, 0);
    let mut oracle = Oracle::new(&initial, num_records, RECORD_CELLS);
    let mut tt = TimeTravelClient::new(Client::<S>::new(&public, 0));
    let mut rng = ChaCha20Rng::from_seed([seed as u8 ^ 0x3C; 32]);
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut cov = Coverage::default();

    for round in 1..=9u32 {
        // Dense rounds, with some records skipped so cells do not all move.
        let batch: Vec<Update> = (0..num_records)
            .filter(|r| (r + round) % 4 != 0)
            .map(|index| Update {
                index,
                value: dense_value(round, index),
            })
            .collect();
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        tt.apply_transcript(&trans).unwrap();

        match round % 3 {
            // Settle a random proper-ish subset; the window keeps growing.
            1 | 2 => {
                let cells = random_subset(tt.inner(), &mut dice);
                tt.settle_cells(&cells).unwrap();
                if tt.inner().pin().is_none() {
                    cov.no_single_pin += 1;
                }
            }
            // And a whole-state move now and then.
            _ => {
                tt.move_pin_by_patch().unwrap();
                assert_eq!(tt.inner().pin(), Some(tt.inner().version()));
            }
        }
        uipir_check_all(&mut tt, &server, &oracle, num_records, &mut rng, &mut cov);
    }
    cov
}

#[test]
fn as_of_is_correct_at_every_version_with_partial_settles_both_schemes() {
    for (name, cov) in [
        ("frodo", uipir_run::<Frodo>(8, 1)),
        ("simple", uipir_run::<Simple>(18, 2)),
    ] {
        assert!(
            cov.no_single_pin >= 3,
            "{name}: too few partial settles ({})",
            cov.no_single_pin
        );
        assert!(cov.checked > 0);
        let fraction = f64::from(cov.differing) / f64::from(cov.checked);
        assert!(
            fraction >= 0.6,
            "{name}: only {fraction:.2} of the checked pairs differ from cur"
        );
    }
}

/// A precomputed query in flight across a settle is rejected through the
/// time-travel client too (typed, never a wrong value), a fresh one is not;
/// and the version never moves.
#[test]
fn in_flight_queries_across_a_settle_through_the_time_travel_client() {
    let num_records = 8u32;
    let layout = Layout::new(num_records, RECORD_CELLS, 1).unwrap();
    let config = LweConfig::new(32, PLAINTEXT_BITS).unwrap();
    let initial: Vec<u32> = (0..num_records).flat_map(|r| dense_value(50, r)).collect();
    let db = Database::from_records(layout, &initial, PLAINTEXT_BITS).unwrap();
    let (mut server, public) = Server::new(setup::<Frodo>(config, db, [7u8; 32]).unwrap(), 0);
    let mut oracle = Oracle::new(&initial, num_records, RECORD_CELLS);
    let mut tt = TimeTravelClient::new(Client::<Frodo>::new(&public, 0));
    let mut rng = ChaCha20Rng::from_seed([8u8; 32]);
    for round in 1..=3u32 {
        let batch: Vec<Update> = (0..num_records)
            .map(|index| Update {
                index,
                value: dense_value(round, index),
            })
            .collect();
        oracle.apply(&batch);
        tt.apply_transcript(&server.apply_batch(&batch).unwrap())
            .unwrap();
    }
    let fresh = tt.query(1, &mut rng).unwrap();
    tt.prepare(1, &mut rng);
    let prepared = tt.query(2, &mut rng).unwrap();
    let ans_fresh = server.answer(fresh.query()).unwrap();
    let ans_prepared = server.answer(prepared.query()).unwrap();

    let all = tt.inner().staleness().to_cell_deltas();
    tt.settle_cells(&[CellId {
        record: all[0].record,
        cell: all[0].cell,
    }])
    .unwrap();
    assert_eq!(tt.inner().version(), 3);
    assert_eq!(tt.reach(), 0..=3);
    for t in 0..=3 {
        assert_eq!(
            tt.finish_as_of(&fresh, &ans_fresh, t).unwrap(),
            oracle.at(t, 1)
        );
        assert!(matches!(
            tt.finish_as_of(&prepared, &ans_prepared, t),
            Err(TtError::Uipir(UipirError::PreparedQueryStale {
                issued_at_pin: Some(0),
                current_pin: None
            }))
        ));
    }
}

// ---- incremental construction ---------------------------------------------

struct IncOracle {
    slots: Vec<Option<Vec<u32>>>,
    snaps: Vec<Vec<Option<Vec<u32>>>>,
}

impl IncOracle {
    fn new(initial: Vec<Option<Vec<u32>>>) -> Self {
        Self {
            snaps: vec![initial.clone()],
            slots: initial,
        }
    }

    fn apply(&mut self, batch: &[IncOp]) {
        for op in batch {
            match op {
                IncOp::Insert { value } => {
                    let slot = self.slots.iter().position(Option::is_none).unwrap();
                    self.slots[slot] = Some(value.clone());
                }
                IncOp::InsertAt { slot, value } | IncOp::Update { slot, value } => {
                    self.slots[*slot as usize] = Some(value.clone());
                }
                IncOp::Delete { slot } => self.slots[*slot as usize] = None,
            }
        }
        self.snaps.push(self.slots.clone());
    }

    fn at(&self, t: u32, slot: u32) -> Option<Vec<u32>> {
        self.snaps[t as usize][slot as usize].clone()
    }
}

fn iipir_run<S: LweScheme>(seed: u64) -> Coverage {
    let capacity = 8u32;
    let config = LweConfig::new(32, PLAINTEXT_BITS).unwrap();
    let mut initial: Vec<Option<Vec<u32>>> = (0..5).map(|s| Some(dense_value(70, s))).collect();
    initial.resize(capacity as usize, None);
    let mut setup_rng = ChaCha20Rng::from_seed([seed as u8; 32]);
    let (mut server, public) = IncServer::<S>::setup(
        config,
        capacity,
        RECORD_CELLS,
        &initial,
        ResizeMode::Rebuild,
        None,
        &mut setup_rng,
    )
    .unwrap();
    let mut oracle = IncOracle::new(initial);
    let mut tt = TimeTravelClient::new(IncClient::<S>::new(&public, 0));
    let mut rng = ChaCha20Rng::from_seed([seed as u8 ^ 0x77; 32]);
    let mut dice = Dice(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1);
    let mut cov = Coverage::default();

    for round in 1..=9u32 {
        let live: Vec<u32> = (0..capacity)
            .filter(|&s| oracle.slots[s as usize].is_some())
            .collect();
        let mut batch: Vec<IncOp> = Vec::new();
        for &slot in &live {
            // Slot 0 dies at round 3, slot 6 is born at round 5; the rest churn.
            if slot == 0 && round == 3 {
                batch.push(IncOp::Delete { slot });
            } else {
                batch.push(IncOp::Update {
                    slot,
                    value: dense_value(round, slot),
                });
            }
        }
        if round == 5 {
            batch.push(IncOp::InsertAt {
                slot: 6,
                value: dense_value(round, 6),
            });
        }
        oracle.apply(&batch);
        let outcome = server.apply(&batch, &mut rng).unwrap();
        for item in &outcome.items {
            match item.clone().into_layout_event() {
                Ok(event) => tt.apply_layout_event(&event).unwrap(),
                Err(trans) => tt.apply_transcript(&trans).unwrap(),
            }
        }

        if round % 3 == 0 {
            tt.move_pin_by_patch().unwrap();
        } else {
            let cells = random_subset(tt.inner(), &mut dice);
            tt.settle_cells(&cells).unwrap();
            if tt.inner().pin().is_none() {
                cov.no_single_pin += 1;
            }
        }

        let cur = tt.inner().version();
        for slot in 0..capacity {
            let pending = tt.query(slot, &mut rng).unwrap();
            let ans = server.answer(pending.query()).unwrap();
            for t in *tt.reach().start()..=*tt.reach().end() {
                let got = tt.finish_as_of(&pending, &ans, t).unwrap();
                assert_eq!(got, oracle.at(t, slot), "slot={slot} t={t} round={round}");
                cov.checked += 1;
                if oracle.at(t, slot) != oracle.at(cur, slot) {
                    cov.differing += 1;
                }
            }
        }
    }
    cov
}

#[test]
fn as_of_over_the_incremental_construction_with_partial_settles() {
    for (name, cov) in [
        ("frodo", iipir_run::<Frodo>(3)),
        ("simple", iipir_run::<Simple>(4)),
    ] {
        assert!(
            cov.no_single_pin >= 3,
            "{name}: too few partial settles ({})",
            cov.no_single_pin
        );
        let fraction = f64::from(cov.differing) / f64::from(cov.checked);
        assert!(
            fraction >= 0.5,
            "{name}: only {fraction:.2} of the checked pairs differ"
        );
    }
}
