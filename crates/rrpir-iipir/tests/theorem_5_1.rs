//! Theorem 5.1 (incremental from updatable): the `IncServer`/`IncClient`
//! reduction agrees with a plain-Rust reference model — a `Vec<Option<Vec<u32>>>`
//! with no crypto — for every slot, after every batch, over random
//! sequences of `Insert`/`InsertAt`/`Update`/`Delete` (including re-inserts
//! into freed slots). Proptest runs at a toy LWE dimension for both
//! schemes; a fixed sequence additionally runs at each scheme's deployed
//! dimension (small capacity, to stay fast).

mod common;

use common::{Oracle, random_value};
use proptest::prelude::*;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_iipir::{IncClient, IncOp, ResizeMode};
use rrpir_lwe::{DEFAULT_KAPPA, Frodo, LweScheme, Simple};

const TOY_LWE_DIM: u32 = 16;
const CAPACITY: u32 = 8;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 4; // p = 16, toy: no realistic budget is feasible here.

/// Interpret raw `(kind, pick, value_seed)` triples into a batch of
/// already-valid `IncOp`s, deciding each op's target from the oracle's
/// *current* state (so no generated op is ever discarded for invalidity),
/// and drive the oracle in lock-step so it stays the ground truth.
fn build_valid_batch(raw: &[(u8, u32, u64)], oracle: &mut Oracle) -> Vec<IncOp> {
    let mut batch = Vec::new();
    for &(kind, pick, value_seed) in raw {
        let value = random_value(RECORD_CELLS, PLAINTEXT_BITS, value_seed);
        let op = match kind % 4 {
            0 => Some(IncOp::Insert { value }),
            1 => {
                let live = oracle.live_slots();
                (!live.is_empty()).then(|| IncOp::Update {
                    slot: live[pick as usize % live.len()],
                    value,
                })
            }
            2 => {
                let live = oracle.live_slots();
                (!live.is_empty()).then(|| IncOp::Delete {
                    slot: live[pick as usize % live.len()],
                })
            }
            _ => {
                let free = oracle.free_slots_within(CAPACITY);
                (!free.is_empty()).then(|| IncOp::InsertAt {
                    slot: free[pick as usize % free.len()],
                    value,
                })
            }
        };
        if let Some(op) = op {
            oracle.apply_one(&op);
            batch.push(op);
        }
    }
    batch
}

/// Run one batch through a fresh `IncServer<S>`/`IncClient<S>` pair and
/// check every slot's decoded value against `oracle` after the resulting
/// stream has been folded in.
fn run_case<S: LweScheme>(raw: &[(u8, u32, u64)], scheme_tag: u8) {
    let mut oracle = Oracle::new(vec![None; CAPACITY as usize]);
    let batch = build_valid_batch(raw, &mut oracle);
    if batch.is_empty() {
        return;
    }

    let initial = vec![None; CAPACITY as usize];
    let (mut server, public) = common::setup_iipir::<S>(
        TOY_LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        None, // toy n: no realistic budget is feasible here.
        [scheme_tag; 32],
    );
    let mut client = IncClient::<S>::new(&public, 0);

    let mut apply_rng = ChaCha20Rng::from_seed([scheme_tag ^ 0x5A; 32]);
    let outcome = server.apply(&batch, &mut apply_rng).unwrap();
    for item in &outcome.items {
        client.apply(item).unwrap();
    }
    assert_eq!(outcome.assigned.len(), batch.len());

    let mut query_rng = ChaCha20Rng::from_seed([scheme_tag ^ 0xA5; 32]);
    for slot in 0..oracle.len().max(server.capacity()) {
        let want = oracle.get(slot);
        let pending = client.query(slot, &mut query_rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let got = client.finish(&pending, &ans).unwrap();
        assert_eq!(got, want, "slot {slot}");
    }
}

proptest! {
    /// Both schemes, toy LWE dimension: every slot decodes exactly as the
    /// reference model says, after any sequence of valid ops including
    /// deletes freeing a slot a later insert reuses.
    #[test]
    fn theorem_5_1_matches_reference_model(
        raw in prop::collection::vec((0u8..4, 0u32..8, any::<u64>()), 0..16),
    ) {
        run_case::<Frodo>(&raw, 11);
        run_case::<Simple>(&raw, 22);
    }
}

/// A fixed, hand-picked sequence (insert, insert, insert, delete, re-insert
/// into the freed slot, update, insert-at) at each scheme's *deployed* LWE
/// dimension, small capacity so the run stays fast. Complements the toy-`n`
/// proptest above: correctness established only at a toy LWE dimension
/// would leave `n`-dependent bugs unfound.
#[test]
fn theorem_5_1_matches_reference_model_deployed_n() {
    run_deployed::<Frodo>(Frodo::DEFAULT_LWE_DIM);
    run_deployed::<Simple>(Simple::DEFAULT_LWE_DIM);
}

fn run_deployed<S: LweScheme>(lwe_dim: u32) {
    const DEPLOYED_CAPACITY: u32 = 8;
    const DEPLOYED_RECORD_CELLS: u32 = 4;
    const DEPLOYED_PLAINTEXT_BITS: u32 = 8;

    let initial = vec![None; DEPLOYED_CAPACITY as usize];
    let (mut server, public) = common::setup_iipir::<S>(
        lwe_dim,
        DEPLOYED_CAPACITY,
        DEPLOYED_RECORD_CELLS,
        DEPLOYED_PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        Some(DEFAULT_KAPPA),
        [77u8; 32],
    );
    let mut client = IncClient::<S>::new(&public, 0);
    let mut oracle = Oracle::new(vec![None; DEPLOYED_CAPACITY as usize]);

    let v = |seed: u64| random_value(DEPLOYED_RECORD_CELLS, DEPLOYED_PLAINTEXT_BITS, seed);
    let ops = vec![
        IncOp::Insert { value: v(1) }, // -> slot 0
        IncOp::Insert { value: v(2) }, // -> slot 1
        IncOp::Insert { value: v(3) }, // -> slot 2
        IncOp::Delete { slot: 1 },
        IncOp::Insert { value: v(4) }, // reuses slot 1
        IncOp::Update {
            slot: 0,
            value: v(5),
        },
        IncOp::InsertAt {
            slot: 5,
            value: v(6),
        },
    ];
    for op in &ops {
        oracle.apply_one(op);
    }

    let mut rng = ChaCha20Rng::from_seed([78u8; 32]);
    let outcome = server.apply(&ops, &mut rng).unwrap();
    for item in &outcome.items {
        client.apply(item).unwrap();
    }

    let mut query_rng = ChaCha20Rng::from_seed([79u8; 32]);
    for slot in 0..server.capacity() {
        let want = oracle.get(slot);
        let pending = client.query(slot, &mut query_rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let got = client.finish(&pending, &ans).unwrap();
        assert_eq!(got, want, "slot {slot}");
    }
}
