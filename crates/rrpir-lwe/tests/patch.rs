//! Paper Eq. (2), the entry-level hint patch — the incremental baseline
//! `rrpir-uipir`'s Rewind is measured against.

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{
    CellDelta, Database, Frodo, Layout, LweConfig, LweScheme, PublicParams, Simple, answer,
    compute_hint, expand_public_matrix, patch_hint, prepare, query, query_prepared, recover,
    recover_prepared, repair_prepared,
};

fn tiny_setup<S: LweScheme>(
    ell: u32,
    lwe_dim: u32,
) -> (
    PublicParams<S>,
    rrpir_lwe::PublicMatrix,
    Database,
    rrpir_lwe::Hint,
) {
    let layout = Layout::new(8, 3, ell).unwrap();
    let config = LweConfig::new(lwe_dim, 8).unwrap();
    let records: Vec<u32> = (0..24u32).map(|x| (x * 7) % 200).collect();
    let db = Database::from_records(layout, &records, 8).unwrap();
    let params = PublicParams::<S>::new(config, layout, [5u8; 32]);
    let matrix = expand_public_matrix(&params);
    let hint = compute_hint(&params, &matrix, &db);
    (params, matrix, db, hint)
}

/// Eq. (2): patching the hint equals running `Setup` on the mutated
/// database with the same seed, bit for bit — for both a
/// single-record-per-row (`ℓ=1`, FrodoPIR-shaped) and a
/// multi-record-per-row (`ℓ=2`, SimplePIR-shaped) layout, with negative
/// and repeated-cell deltas.
#[test]
fn patch_equals_setup_on_mutated_db() {
    let deltas = [
        CellDelta {
            record: 0,
            cell: 0,
            delta: 5,
        },
        CellDelta {
            record: 0,
            cell: 0,
            delta: -2,
        }, // repeated cell, same record
        CellDelta {
            record: 3,
            cell: 2,
            delta: -7,
        },
        CellDelta {
            record: 6,
            cell: 1,
            delta: 9,
        },
        CellDelta {
            record: 7,
            cell: 0,
            delta: -1,
        },
    ];

    for ell in [1u32, 2] {
        let (params, matrix, mut db, mut hint) = tiny_setup::<Frodo>(ell, 40);
        patch_hint(&params, &matrix, &mut hint, &deltas).unwrap();

        for d in deltas {
            let cell = &mut db.record_mut(d.record)[d.cell as usize];
            *cell = cell.wrapping_add(d.delta as u32) & 0xFF;
        }
        let expected = compute_hint(&params, &matrix, &db);
        assert_eq!(hint.as_slice(), expected.as_slice(), "ell={ell}");
    }
}

#[test]
fn patch_zero_delta_is_noop() {
    let (params, matrix, _db, mut hint) = tiny_setup::<Simple>(2, 40);
    let before = hint.as_slice().to_vec();
    let deltas = [CellDelta {
        record: 2,
        cell: 1,
        delta: 0,
    }];
    patch_hint(&params, &matrix, &mut hint, &deltas).unwrap();
    assert_eq!(hint.as_slice(), &before[..]);
}

/// After patching a record's cell, a fresh query/answer/recover against
/// the *patched* hint and the *mutated* database (both updated together,
/// as a server must) returns the new value — the whole point of a hint
/// patch, as opposed to inspecting `H` directly like the test above.
#[test]
fn decode_after_patch_returns_new_value() {
    let (params, matrix, mut db, mut hint) = tiny_setup::<Frodo>(1, 48);
    let target = 3u32;
    let cell = 1u32;
    let delta = 40i32;

    let old_value = db.record(target)[cell as usize];
    patch_hint(
        &params,
        &matrix,
        &mut hint,
        &[CellDelta {
            record: target,
            cell,
            delta,
        }],
    )
    .unwrap();
    {
        let c = &mut db.record_mut(target)[cell as usize];
        *c = c.wrapping_add(delta as u32) & 0xFF;
    }
    let new_value = db.record(target)[cell as usize];
    assert_ne!(
        old_value, new_value,
        "test delta must actually change the cell"
    );

    let mut rng = ChaCha20Rng::from_seed([0x99; 32]);
    let (q, st) = query(&params, &matrix, target, &mut rng).unwrap();
    let ans = answer(&db, &q).unwrap();
    let decoded = recover(&params, &hint, &st, &ans).unwrap();
    assert_eq!(decoded[cell as usize], new_value);
}

/// `repair_prepared` on an already-queued `PreparedQuery` matches a fresh
/// `prepare` issued with the *same randomness* against the *already
/// patched* hint: same query bytes, same decode.
#[test]
fn repair_prepared_equals_fresh_prepare_with_same_randomness() {
    let (params, matrix, mut db, mut hint) = tiny_setup::<Frodo>(1, 48);
    let deltas = [
        CellDelta {
            record: 4,
            cell: 0,
            delta: 17,
        },
        CellDelta {
            record: 4,
            cell: 2,
            delta: -5,
        },
    ];
    let target = 4u32;

    let mut rng1 = ChaCha20Rng::from_seed([0x77; 32]);
    let mut queued = prepare(&params, &matrix, &hint, &mut rng1);

    // Apply the same mutation to the server's database, the hint, and the
    // already-queued prepared pair.
    patch_hint(&params, &matrix, &mut hint, &deltas).unwrap();
    for d in deltas {
        let c = &mut db.record_mut(d.record)[d.cell as usize];
        *c = c.wrapping_add(d.delta as u32) & 0xFF;
    }
    repair_prepared(&params, &mut queued, &deltas);

    // A fresh prepare with the same randomness, against the hint that is
    // already patched.
    let mut rng2 = ChaCha20Rng::from_seed([0x77; 32]);
    let fresh = prepare(&params, &matrix, &hint, &mut rng2);

    let (q_repaired, st_repaired) = query_prepared(&params, queued, target).unwrap();
    let (q_fresh, st_fresh) = query_prepared(&params, fresh, target).unwrap();
    assert_eq!(
        q_repaired.as_slice(),
        q_fresh.as_slice(),
        "same s,e ⇒ same b0 ⇒ same query bytes"
    );

    let ans = answer(&db, &q_repaired).unwrap();
    let decoded_repaired = recover_prepared(&params, &st_repaired, &ans).unwrap();
    let decoded_fresh = recover_prepared(&params, &st_fresh, &ans).unwrap();
    assert_eq!(decoded_repaired, decoded_fresh);
    assert_eq!(decoded_repaired, db.record(target));
}
