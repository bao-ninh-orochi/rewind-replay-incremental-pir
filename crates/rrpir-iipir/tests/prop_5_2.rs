//! Proposition 5.2 (resizing): the least `m` with `2^m·N̂ ≥ R`, every
//! existing slot's index and value kept across a resize, inserts filling
//! free slots in increasing order, clients following a resize as a
//! scheduled pin move, amortized `O(nw)` server work per insert, capacity
//! never shrinking, `Simple`'s row-packing factor re-squared at the new
//! capacity, and the noise-budget check that bounds unbounded resizing.

mod common;

use common::random_value;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_iipir::{IipirError, IncClient, IncOp, IncServer, ResizeMode, StreamItem};
use rrpir_lwe::{Frodo, LweConfig, LweScheme, Simple};

const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 4; // p = 16
const LWE_DIM: u32 = 16;

fn empty_server<S: LweScheme>(
    capacity: u32,
    seed: [u8; 32],
) -> (IncServer<S>, rrpir_uipir::SetupPublic<S>) {
    let initial = vec![None; capacity as usize];
    common::setup_iipir::<S>(
        LWE_DIM,
        capacity,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        None,
        seed,
    )
}

/// From an empty capacity-4 deployment, 5 inserts overflow by exactly 1
/// slot (`R = 5`): the least `m ≥ 1` with `4·2^m ≥ 5` is `m = 1`, so the
/// new capacity must be exactly `8`, never more, and every one of the 5
/// inserted values must still be readable at the slot it was assigned.
#[test]
fn prop_5_2_least_m_and_slots_kept() {
    let (mut server, public) = empty_server::<Frodo>(4, [10u8; 32]);
    let mut client = IncClient::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([11u8; 32]);

    let values: Vec<Vec<u32>> = (0..5)
        .map(|i| random_value(RECORD_CELLS, PLAINTEXT_BITS, i))
        .collect();
    let batch: Vec<IncOp> = values
        .iter()
        .cloned()
        .map(|value| IncOp::Insert { value })
        .collect();
    let outcome = server.apply(&batch, &mut rng).unwrap();

    assert_eq!(server.capacity(), 8, "least m=1: 4*2^1=8 >= R=5");
    assert_eq!(outcome.assigned, vec![0, 1, 2, 3, 4]);
    assert!(matches!(outcome.items[0], StreamItem::Resize { .. }));

    for item in &outcome.items {
        client.apply(item).unwrap();
    }
    let mut query_rng = ChaCha20Rng::from_seed([12u8; 32]);
    for (slot, value) in values.iter().enumerate() {
        let pending = client.query(slot as u32, &mut query_rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        assert_eq!(client.finish(&pending, &ans).unwrap(), Some(value.clone()));
    }
}

/// Inserts fill free slots in increasing order, whether or not a resize is
/// needed, and whether the free slots pre-exist or were freed earlier in
/// the same batch.
#[test]
fn prop_5_2_inserts_fill_smallest_free_slot_first() {
    let (mut server, _public) = empty_server::<Frodo>(4, [13u8; 32]);
    let mut rng = ChaCha20Rng::from_seed([14u8; 32]);

    // From empty: fills 0,1,2,3, then overflows to 4,5 (resize to 8).
    let batch: Vec<IncOp> = (0..6)
        .map(|i| IncOp::Insert {
            value: random_value(RECORD_CELLS, PLAINTEXT_BITS, i),
        })
        .collect();
    let outcome = server.apply(&batch, &mut rng).unwrap();
    assert_eq!(outcome.assigned, vec![0, 1, 2, 3, 4, 5]);

    // Free slot 2, then two inserts must take 2 before continuing at 6, 7.
    let batch2 = vec![
        IncOp::Delete { slot: 2 },
        IncOp::Insert {
            value: random_value(RECORD_CELLS, PLAINTEXT_BITS, 100),
        },
        IncOp::Insert {
            value: random_value(RECORD_CELLS, PLAINTEXT_BITS, 101),
        },
    ];
    let outcome2 = server.apply(&batch2, &mut rng).unwrap();
    assert_eq!(outcome2.assigned, vec![2, 2, 6]);
}

/// A client that folds a resize's `StreamItem`s in ends up agreeing with
/// the server on every slot, old and newly created — a resize is a
/// scheduled pin move (paper §6.3), not a special case a client must know
/// about beyond `IncClient::apply`.
#[test]
fn prop_5_2_clients_follow_resize() {
    let (mut server, public) = empty_server::<Frodo>(4, [15u8; 32]);
    let mut client = IncClient::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([16u8; 32]);

    let values: Vec<Vec<u32>> = (0..5)
        .map(|i| random_value(RECORD_CELLS, PLAINTEXT_BITS, i))
        .collect();
    let batch: Vec<IncOp> = values
        .iter()
        .cloned()
        .map(|value| IncOp::Insert { value })
        .collect();
    let outcome = server.apply(&batch, &mut rng).unwrap();
    for item in &outcome.items {
        client.apply(item).unwrap();
    }

    assert_eq!(client.inner().version(), server.version());
    assert_eq!(
        client.inner().pin(),
        Some(0),
        "resize's version, before the batch bumped it"
    );

    let mut query_rng = ChaCha20Rng::from_seed([17u8; 32]);
    for slot in 0..server.capacity() {
        let pending = client.query(slot, &mut query_rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let got = client.finish(&pending, &ans).unwrap();
        let want = values.get(slot as usize).cloned();
        assert_eq!(got, want, "slot {slot}");
    }
}

/// All resizes together cost `O(nw)` server work per insert (Proposition
/// 5.2's proof: capacities at least double, so the geometric sum telescopes
/// to `O(n·N̂_last·w)`, and `N̂_last` is at most a constant factor times the
/// number of inserts). Measured directly via `MutationOutcome::setup_work`
/// over a long run of single-insert batches that repeatedly overflows.
#[test]
fn prop_5_2_amortized_setup_work_is_o_nw_per_insert() {
    const N: u32 = 32;
    const W: u32 = 4;
    const NUM_INSERTS: u32 = 60;

    let initial = vec![None; 2];
    let (mut server, _public) = common::setup_iipir::<Frodo>(
        N,
        2,
        W,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        None,
        [18u8; 32],
    );
    let mut rng = ChaCha20Rng::from_seed([19u8; 32]);

    let mut total_setup_work = 0u64;
    for i in 0..NUM_INSERTS {
        let outcome = server
            .apply(
                &[IncOp::Insert {
                    value: random_value(W, PLAINTEXT_BITS, u64::from(i)),
                }],
                &mut rng,
            )
            .unwrap();
        total_setup_work += outcome.setup_work;
    }

    assert!(
        total_setup_work > 0,
        "this run must have triggered at least one resize"
    );
    let bound = 4u64 * u64::from(N) * u64::from(W) * u64::from(NUM_INSERTS);
    assert!(
        total_setup_work <= bound,
        "total setup work {total_setup_work} exceeds the O(nw)-per-insert bound {bound}"
    );
}

/// Capacity only ever grows: deletes free slots for reuse but never
/// shrink it, and inserts that fit in existing free slots leave it
/// unchanged.
#[test]
fn capacity_never_shrinks() {
    let (mut server, _public) = empty_server::<Frodo>(4, [20u8; 32]);
    let mut rng = ChaCha20Rng::from_seed([21u8; 32]);
    let mut last_capacity = server.capacity();

    let insert_batch: Vec<IncOp> = (0..5)
        .map(|i| IncOp::Insert {
            value: random_value(RECORD_CELLS, PLAINTEXT_BITS, i),
        })
        .collect();
    server.apply(&insert_batch, &mut rng).unwrap();
    assert!(server.capacity() >= last_capacity);
    assert_eq!(server.capacity(), 8);
    last_capacity = server.capacity();

    server
        .apply(
            &[
                IncOp::Delete { slot: 0 },
                IncOp::Delete { slot: 1 },
                IncOp::Delete { slot: 2 },
            ],
            &mut rng,
        )
        .unwrap();
    assert_eq!(
        server.capacity(),
        last_capacity,
        "deletes must not shrink capacity"
    );

    server
        .apply(
            &[IncOp::Insert {
                value: random_value(RECORD_CELLS, PLAINTEXT_BITS, 999),
            }],
            &mut rng,
        )
        .unwrap();
    assert_eq!(
        server.capacity(),
        last_capacity,
        "reusing a freed slot must not resize"
    );
}

/// `Simple`'s row-packing factor `ℓ` is re-squared at the new capacity, not
/// carried over from the old one (paper §4.1 footnote / Proposition 5.2:
/// "SimplePIR re-squares `ℓ`").
#[test]
fn simple_resize_resquares_layout() {
    let (mut server, _public) = empty_server::<Simple>(4, [22u8; 32]);
    let initial_ell = server.params().layout().records_per_row();
    assert_eq!(initial_ell, Simple::records_per_row(4, RECORD_CELLS));

    let mut rng = ChaCha20Rng::from_seed([23u8; 32]);
    let batch: Vec<IncOp> = (0..5)
        .map(|i| IncOp::Insert {
            value: random_value(RECORD_CELLS, PLAINTEXT_BITS, i),
        })
        .collect();
    server.apply(&batch, &mut rng).unwrap();

    assert_eq!(server.capacity(), 8);
    let resized_ell = server.params().layout().records_per_row();
    assert_eq!(
        resized_ell,
        Simple::records_per_row(8, RECORD_CELLS),
        "ell must be recomputed for the new capacity, not kept from the old one"
    );
}

/// A resize that would leave the fixed `plaintext_bits` without enough
/// noise margin at the new row count is rejected
/// (`CapacityExceedsParameters`), leaving the server exactly as it was —
/// the designed limit of unbounded resizing (docs/math.md), not a bug.
///
/// Uses a wider capacity jump (`4 -> 1024`, forced by 513 inserts in one
/// batch: the least `m` with `4·2^m ≥ 513` is `8`) than elsewhere in this
/// file, and its own `plaintext_bits = 8`: at the tiny `p = 16` used by the
/// rest of this file, Frodo's noise-tail bound barely moves between small
/// row counts (its constant term dominates), so no `κ` in a reasonable
/// range discriminates a one-doubling step. A bigger jump and a less tiny
/// `p` make the two geometries' bounds far enough apart to find a `κ`
/// between them quickly.
#[test]
fn resize_respects_noise_budget() {
    const PB: u32 = 8; // p = 256
    const OLD_CAPACITY: u32 = 4;
    const NEW_CAPACITY: u32 = 1024; // least m=8: 4*2^8 = 1024
    const NUM_INSERTS: u32 = 513; // R=513 needs m=8 (4*2^7=512 < 513)

    // At the old capacity (rows=4) this kappa is met; at the resize target
    // (rows=1024) it is not (found, not hand-derived, from the same
    // `meets_budget` the code under test calls).
    let kappa =
        common::find_discriminating_kappa::<Frodo>(PB, RECORD_CELLS, OLD_CAPACITY, NEW_CAPACITY);

    let config = LweConfig::new(LWE_DIM, PB).unwrap();
    let initial = vec![None; OLD_CAPACITY as usize];
    let mut setup_rng = ChaCha20Rng::from_seed([24u8; 32]);
    let (mut server, _public) = IncServer::<Frodo>::setup(
        config,
        OLD_CAPACITY,
        RECORD_CELLS,
        &initial,
        ResizeMode::Rebuild,
        Some(kappa),
        &mut setup_rng,
    )
    .unwrap();

    let before_capacity = server.capacity();
    let before_live = server.live();
    let before_version = server.version();

    let mut rng = ChaCha20Rng::from_seed([25u8; 32]);
    let batch: Vec<IncOp> = (0..NUM_INSERTS)
        .map(|i| IncOp::Insert {
            value: random_value(RECORD_CELLS, PB, u64::from(i)),
        })
        .collect();
    let err = server.apply(&batch, &mut rng).unwrap_err();
    assert_eq!(
        err,
        IipirError::CapacityExceedsParameters {
            capacity: NEW_CAPACITY
        }
    );

    assert_eq!(server.capacity(), before_capacity);
    assert_eq!(server.live(), before_live);
    assert_eq!(server.version(), before_version);
}
