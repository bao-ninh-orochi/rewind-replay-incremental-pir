//! The lazy, secret-side correction (audit E1): `recover_lazy` /
//! `recover_prepared_lazy` decode `D_k[i]` directly from an answer to the
//! *current* database and a hint of `D_k − F`, by subtracting `(sA)·F`
//! instead of rewinding the answer with the public `qu·F`.
//!
//! The reference path is written out here from the paper's definitions
//! (`Rewind` = subtract `qu[row(j)]·γ` from column `col(j,κ)`, then
//! `Recover`, then `Replay` = add `F[i]` mod `p`), so these tests do not
//! depend on `rrpir-uipir`. Both schemes (`ℓ = 1` and `ℓ > 1`), fresh and
//! precomputed queries, empty `F`, and a patched-then-repaired state.

use proptest::prelude::*;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{
    Answer, CellDelta, Database, Frodo, Hint, Layout, LweConfig, LweScheme, PublicMatrix,
    PublicParams, Simple, answer, compute_hint, expand_public_matrix, patch_hint, prepare, query,
    query_prepared, recover, recover_lazy, recover_prepared, recover_prepared_lazy,
    repair_prepared, repair_prepared_state,
};

const PB: u32 = 8;
const W: u32 = 3;

struct World<S> {
    params: PublicParams<S>,
    matrix: PublicMatrix,
    /// `D̄ = D_k − F`, the database the hint describes.
    pinned: Vec<Vec<u32>>,
    /// `D_k`.
    now: Vec<Vec<u32>>,
    hint: Hint,
    f: Vec<CellDelta>,
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn flat(records: &[Vec<u32>]) -> Vec<u32> {
    records.iter().flatten().copied().collect()
}

/// A random `D̄`, and `D_k = D̄ + F` with `stale` changed cells (values
/// re-drawn in `[0,p)`, so `F` stays in `(−p,p)`).
fn world<S: LweScheme>(
    lwe_dim: u32,
    num_records: u32,
    stale: usize,
    seed: u64,
    ell: Option<u32>,
) -> World<S> {
    let layout = match ell {
        Some(ell) => Layout::new(num_records, W, ell).unwrap(),
        None => Layout::for_scheme::<S>(num_records, W).unwrap(),
    };
    let config = LweConfig::new(lwe_dim, PB).unwrap();
    let mut state = seed | 1;
    let modulus = 1u64 << PB;
    let pinned: Vec<Vec<u32>> = (0..num_records)
        .map(|_| {
            (0..W)
                .map(|_| (xorshift(&mut state) % modulus) as u32)
                .collect()
        })
        .collect();
    let mut now = pinned.clone();
    let mut f = Vec::new();
    for _ in 0..stale {
        let record = (xorshift(&mut state) % u64::from(num_records)) as u32;
        let cell = (xorshift(&mut state) % u64::from(W)) as u32;
        let new = (xorshift(&mut state) % modulus) as u32;
        now[record as usize][cell as usize] = new;
    }
    for (record, (old, new)) in pinned.iter().zip(&now).enumerate() {
        for (cell, (o, n)) in old.iter().zip(new).enumerate() {
            if o != n {
                f.push(CellDelta {
                    record: record as u32,
                    cell: cell as u32,
                    delta: *n as i32 - *o as i32,
                });
            }
        }
    }
    let params = PublicParams::<S>::new(config, layout, [0x31; 32]);
    let matrix = expand_public_matrix(&params);
    let db = Database::from_records(layout, &flat(&pinned), PB).unwrap();
    let hint = compute_hint(&params, &matrix, &db);
    World {
        params,
        matrix,
        pinned,
        now,
        hint,
        f,
    }
}

fn now_answer<S: LweScheme>(w: &World<S>, q: &rrpir_lwe::Query) -> Answer {
    let layout = w.params.layout();
    let db = Database::from_records(layout, &flat(&w.now), PB).unwrap();
    answer(&db, q).unwrap()
}

/// `Rewind` (restricted to `cols(index)`), written from the definition.
fn reference_rewind<S: LweScheme>(w: &World<S>, qu: &[u32], ans: &mut Answer, index: u32) -> usize {
    let layout = w.params.layout();
    let ell = layout.records_per_row();
    let mut ops = 0;
    for d in &w.f {
        if d.record % ell != index % ell {
            continue;
        }
        let col = layout.col(d.record, d.cell) as usize;
        let row = layout.row(d.record) as usize;
        let slot = &mut ans.as_mut_slice()[col];
        *slot = slot.wrapping_sub(qu[row].wrapping_mul(d.delta as u32));
        ops += 1;
    }
    ops
}

/// `Replay`: `D̄[i] + F[i] (mod p)`.
fn reference_replay<S: LweScheme>(w: &World<S>, v: &[u32], index: u32) -> Vec<u32> {
    let mut out = v.to_vec();
    for d in w.f.iter().filter(|d| d.record == index) {
        let o = &mut out[d.cell as usize];
        *o = (i64::from(*o) + i64::from(d.delta)).rem_euclid(1 << PB) as u32;
    }
    out
}

fn check_fresh<S: LweScheme>(w: &World<S>, rng: &mut ChaCha20Rng) {
    for index in 0..w.params.layout().num_records() {
        let (q, st) = query(&w.params, &w.matrix, index, rng).unwrap();
        let ans = now_answer(w, &q);

        let mut rewound = ans.clone();
        let rewind_ops = reference_rewind(w, q.as_slice(), &mut rewound, index);
        let v = recover(&w.params, &w.hint, &st, &rewound).unwrap();
        let eager = reference_replay(w, &v, index);

        let (lazy, ops) = recover_lazy(&w.params, &w.hint, &st, &ans, w.f.iter().copied()).unwrap();
        assert_eq!(lazy, eager, "fresh, record {index}");
        assert_eq!(lazy, w.now[index as usize], "fresh, record {index}");
        assert_eq!(
            ops, rewind_ops,
            "one multiply-add per stale cell in cols(i)"
        );
    }
}

fn check_prepared<S: LweScheme>(w: &World<S>, rng: &mut ChaCha20Rng) {
    for index in 0..w.params.layout().num_records() {
        let pq = prepare(&w.params, &w.matrix, &w.hint, rng);
        let (q, st) = query_prepared(&w.params, pq, index).unwrap();
        let ans = now_answer(w, &q);

        let mut rewound = ans.clone();
        let rewind_ops = reference_rewind(w, q.as_slice(), &mut rewound, index);
        let v = recover_prepared(&w.params, &st, &rewound).unwrap();
        let eager = reference_replay(w, &v, index);

        let (lazy, ops) = recover_prepared_lazy(&w.params, &st, &ans, w.f.iter().copied()).unwrap();
        assert_eq!(lazy, eager, "prepared, record {index}");
        assert_eq!(lazy, w.now[index as usize], "prepared, record {index}");
        assert_eq!(ops, rewind_ops);
    }
}

fn both<S: LweScheme>(lwe_dim: u32, ell: Option<u32>) {
    for (stale, seed) in [(0usize, 1u64), (1, 2), (6, 3), (40, 4)] {
        let w = world::<S>(lwe_dim, 11, stale, seed, ell);
        assert_eq!(w.f.is_empty(), stale == 0 || w.f.is_empty());
        let mut rng = ChaCha20Rng::from_seed([seed as u8; 32]);
        check_fresh(&w, &mut rng);
        check_prepared(&w, &mut rng);
    }
}

#[test]
fn lazy_equals_rewind_recover_replay_frodo() {
    both::<Frodo>(48, None);
}

#[test]
fn lazy_equals_rewind_recover_replay_simple_several_records_per_row() {
    both::<Simple>(40, Some(2));
    both::<Simple>(40, Some(3));
}

#[test]
fn lazy_with_empty_f_is_plain_recover() {
    let w = world::<Frodo>(48, 7, 0, 9, None);
    assert!(w.f.is_empty());
    let mut rng = ChaCha20Rng::from_seed([5u8; 32]);
    let (q, st) = query(&w.params, &w.matrix, 3, &mut rng).unwrap();
    let ans = now_answer(&w, &q);
    let (lazy, ops) = recover_lazy(&w.params, &w.hint, &st, &ans, std::iter::empty()).unwrap();
    assert_eq!(ops, 0);
    assert_eq!(lazy, recover(&w.params, &w.hint, &st, &ans).unwrap());
}

/// A prepared state that is repaired after a hint patch (the in-hand case
/// of a settle-before-finish) decodes lazily against the patched hint.
#[test]
fn lazy_after_a_patch_and_repair_of_the_issued_state() {
    let mut w = world::<Simple>(40, 9, 12, 21, Some(2));
    let mut rng = ChaCha20Rng::from_seed([8u8; 32]);
    let index = 4u32;
    let pq = prepare(&w.params, &w.matrix, &w.hint, &mut rng);
    let mut queued = pq.clone();
    let (q, mut st) = query_prepared(&w.params, pq, index).unwrap();
    let ans = now_answer(&w, &q);

    // Settle the first half of F into the hint.
    let half = w.f.len() / 2;
    let settled: Vec<CellDelta> = w.f.drain(..half).collect();
    patch_hint(&w.params, &w.matrix, &mut w.hint, &settled).unwrap();
    repair_prepared_state(&w.params, &mut st, &settled);
    repair_prepared(&w.params, &mut queued, &settled);

    let (lazy, _) = recover_prepared_lazy(&w.params, &st, &ans, w.f.iter().copied()).unwrap();
    assert_eq!(lazy, w.now[index as usize]);
    // The repaired queued twin, issued afterwards, agrees too.
    let (q2, st2) = query_prepared(&w.params, queued, index).unwrap();
    let ans2 = now_answer(&w, &q2);
    let (lazy2, _) = recover_prepared_lazy(&w.params, &st2, &ans2, w.f.iter().copied()).unwrap();
    assert_eq!(lazy2, w.now[index as usize]);
    // And the hint is exactly A·(D_k − F_remaining).
    let mut partially_settled = w.pinned.clone();
    for d in &settled {
        let cell = &mut partially_settled[d.record as usize][d.cell as usize];
        *cell = (i64::from(*cell) + i64::from(d.delta)) as u32;
    }
    let db = Database::from_records(w.params.layout(), &flat(&partially_settled), PB).unwrap();
    assert_eq!(w.hint, compute_hint(&w.params, &w.matrix, &db));
}

/// Out-of-range stale cells and a query secret from before a row growth
/// are typed errors, not panics.
#[test]
fn lazy_rejects_bad_stale_cells() {
    let w = world::<Frodo>(48, 5, 2, 33, None);
    let mut rng = ChaCha20Rng::from_seed([6u8; 32]);
    let (q, st) = query(&w.params, &w.matrix, 1, &mut rng).unwrap();
    let ans = now_answer(&w, &q);
    let bad_record = CellDelta {
        record: 99,
        cell: 0,
        delta: 1,
    };
    assert!(recover_lazy(&w.params, &w.hint, &st, &ans, [bad_record]).is_err());
    let bad_cell = CellDelta {
        record: 0,
        cell: W,
        delta: 1,
    };
    assert!(recover_lazy(&w.params, &w.hint, &st, &ans, [bad_cell]).is_err());

    let grown_layout = w
        .params
        .layout()
        .with_rows(w.params.layout().rows() + 2)
        .unwrap();
    let grown = w.params.with_layout(grown_layout);
    let mut grown_matrix = w.matrix.clone();
    grown_matrix.extend_to(&grown);
    assert!(recover_lazy(&grown, &w.hint, &st, &ans, std::iter::empty()).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Random shapes, staleness and targets: lazy decode equals the
    /// ground truth `D_k[i]` for both schemes, fresh and precomputed.
    #[test]
    fn lazy_decodes_the_current_record(
        seed in 1u64..u64::MAX,
        stale in 0usize..30,
        num_records in 2u32..14,
        ell in 1u32..4,
        simple in any::<bool>(),
    ) {
        let mut rng = ChaCha20Rng::from_seed([seed as u8; 32]);
        if simple {
            let w = world::<Simple>(32, num_records, stale, seed, Some(ell));
            check_fresh(&w, &mut rng);
            check_prepared(&w, &mut rng);
        } else {
            let w = world::<Frodo>(32, num_records, stale, seed, Some(1));
            check_fresh(&w, &mut rng);
            check_prepared(&w, &mut rng);
        }
    }
}
