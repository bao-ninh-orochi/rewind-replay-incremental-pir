//! ONR-005 "trust nothing across a boundary": every `LweError` path,
//! reached through the public API alone, returns an error rather than
//! panicking, and leaves no partial state.

use rrpir_lwe::{
    CellDelta, Database, Frodo, Layout, LweConfig, LweError, Simple, answer, index_pir_params,
    patch_hint, prepare, query, query_prepared, recover, recover_prepared, setup,
};

#[test]
fn zero_lwe_dim_is_rejected() {
    assert_eq!(LweConfig::new(0, 8), Err(LweError::ZeroLweDim));
}

#[test]
fn plaintext_bits_out_of_range_is_rejected() {
    assert_eq!(
        LweConfig::new(64, 0),
        Err(LweError::PlaintextBitsOutOfRange { got: 0, max: 16 })
    );
    assert_eq!(
        LweConfig::new(64, 17),
        Err(LweError::PlaintextBitsOutOfRange { got: 17, max: 16 })
    );
}

#[test]
fn zero_record_cells_is_rejected() {
    assert_eq!(Layout::new(4, 0, 1), Err(LweError::ZeroRecordCells));
    assert_eq!(
        Layout::for_scheme::<Simple>(4, 0),
        Err(LweError::ZeroRecordCells)
    );
}

#[test]
fn zero_records_per_row_is_rejected() {
    assert_eq!(Layout::new(4, 2, 0), Err(LweError::ZeroRecordsPerRow));
}

#[test]
fn shape_overflow_is_rejected() {
    // 100_000 * 100_000 overflows u32 (ω = ℓ·w).
    assert_eq!(
        Layout::new(4, 100_000, 100_000),
        Err(LweError::ShapeOverflow)
    );
    // with_rows(rows) computes rows*records_per_row; 100_000*100_000
    // overflows u32 the same way.
    let layout = Layout::new(4, 2, 100_000).unwrap();
    assert_eq!(layout.with_rows(100_000), Err(LweError::ShapeOverflow));
}

#[test]
fn records_length_mismatch_is_rejected() {
    let layout = Layout::new(4, 2, 1).unwrap();
    let err = Database::from_records(layout, &[1, 2, 3], 8).unwrap_err();
    assert_eq!(
        err,
        LweError::RecordsLengthMismatch {
            expected: 8,
            got: 3
        }
    );
}

#[test]
fn cell_out_of_range_is_rejected() {
    let layout = Layout::new(2, 1, 1).unwrap();
    let err = Database::from_records(layout, &[0, 256], 8).unwrap_err();
    assert_eq!(
        err,
        LweError::CellOutOfRange {
            value: 256,
            modulus: 256
        }
    );
    // Database::from_records also validates plaintext_bits itself.
    let err = Database::from_records(layout, &[0, 0], 0).unwrap_err();
    assert_eq!(err, LweError::PlaintextBitsOutOfRange { got: 0, max: 16 });
}

fn tiny_deployment(num_records: u32) -> rrpir_lwe::Setup<Frodo> {
    tiny_deployment_with_w(num_records, 2)
}

fn tiny_deployment_with_w(num_records: u32, w: u32) -> rrpir_lwe::Setup<Frodo> {
    let layout = Layout::new(num_records, w, 1).unwrap();
    let config = LweConfig::new(48, 8).unwrap();
    let records: Vec<u32> = (0..num_records * w).map(|x| x % 200).collect();
    let db = Database::from_records(layout, &records, 8).unwrap();
    setup::<Frodo>(config, db, [4u8; 32]).unwrap()
}

#[test]
fn index_out_of_range_in_query_is_rejected() {
    let dep = tiny_deployment(5);
    let err = query(&dep.params, &dep.matrix, 5, &mut rand::rng()).unwrap_err();
    assert_eq!(
        err,
        LweError::IndexOutOfRange {
            what: "record index",
            index: 5,
            bound: 5
        }
    );
}

#[test]
fn index_out_of_range_in_query_prepared_is_rejected() {
    let dep = tiny_deployment(5);
    let prepared = prepare(&dep.params, &dep.matrix, &dep.hint, &mut rand::rng());
    let err = query_prepared(&dep.params, prepared, 5).unwrap_err();
    assert_eq!(
        err,
        LweError::IndexOutOfRange {
            what: "record index",
            index: 5,
            bound: 5
        }
    );
}

/// `recover` defends against a `QueryState`/`PublicParams` mismatch: a
/// state whose index is valid for the deployment it came from can still be
/// out of range for a *different* (smaller) deployment's params.
#[test]
fn index_out_of_range_in_recover_is_rejected() {
    let big = tiny_deployment(10);
    let small = tiny_deployment(5);
    let mut rng = rand::rng();
    let (q, st) = query(&big.params, &big.matrix, 8, &mut rng).unwrap();
    let ans = answer(&big.db, &q).unwrap();
    let err = recover(&small.params, &small.hint, &st, &ans).unwrap_err();
    assert_eq!(
        err,
        LweError::IndexOutOfRange {
            what: "record index",
            index: 8,
            bound: 5
        }
    );
}

/// `patch_hint` rejects an out-of-range record or cell, atomically: a
/// batch with one valid and one invalid delta leaves the hint completely
/// untouched (validate all, then apply).
#[test]
fn patch_hint_rejects_out_of_range_deltas_atomically() {
    let mut dep = tiny_deployment(5);
    let before = dep.hint.as_slice().to_vec();

    let err = patch_hint(
        &dep.params,
        &dep.matrix,
        &mut dep.hint,
        &[
            CellDelta {
                record: 0,
                cell: 0,
                delta: 1,
            },
            CellDelta {
                record: 99,
                cell: 0,
                delta: 1,
            },
        ],
    )
    .unwrap_err();
    assert_eq!(
        err,
        LweError::IndexOutOfRange {
            what: "record",
            index: 99,
            bound: 5
        }
    );
    assert_eq!(
        dep.hint.as_slice(),
        &before[..],
        "no delta applied on rejection"
    );

    let err = patch_hint(
        &dep.params,
        &dep.matrix,
        &mut dep.hint,
        &[CellDelta {
            record: 0,
            cell: 7,
            delta: 1,
        }],
    )
    .unwrap_err();
    assert_eq!(
        err,
        LweError::IndexOutOfRange {
            what: "cell",
            index: 7,
            bound: 2
        }
    );
    assert_eq!(dep.hint.as_slice(), &before[..]);
}

#[test]
fn vector_length_mismatch_in_answer_is_rejected() {
    let a = tiny_deployment(4);
    let b = tiny_deployment(9);
    let mut rng = rand::rng();
    let (q, _st) = query(&a.params, &a.matrix, 1, &mut rng).unwrap();
    // `q` is sized for `a`'s layout (4 rows); answering it against `b`'s
    // database (9 rows) is a length mismatch.
    let err = answer(&b.db, &q).unwrap_err();
    assert_eq!(
        err,
        LweError::VectorLengthMismatch {
            what: "query",
            expected: 9,
            got: 4
        }
    );
}

#[test]
fn vector_length_mismatch_in_recover_is_rejected() {
    let a = tiny_deployment_with_w(5, 2); // cols=2
    let b = tiny_deployment_with_w(5, 6); // cols=6

    let mut rng = rand::rng();
    // a's query/state/answer are all cols=2-shaped; b's params/hint are
    // cols=6-shaped, so recovering a's answer against b's deployment must
    // be rejected (whether the mismatch is caught on the hint or the
    // answer is an implementation-order detail, not the contract).
    let (q, st) = query(&a.params, &a.matrix, 2, &mut rng).unwrap();
    let ans = answer(&a.db, &q).unwrap();
    let err = recover(&b.params, &b.hint, &st, &ans).unwrap_err();
    assert!(matches!(err, LweError::VectorLengthMismatch { .. }));
}

#[test]
fn vector_length_mismatch_in_recover_prepared_is_rejected() {
    let a = tiny_deployment_with_w(5, 2); // cols=2
    let b = tiny_deployment_with_w(5, 6); // cols=6
    let mut rng = rand::rng();
    let prepared = prepare(&a.params, &a.matrix, &a.hint, &mut rng);
    let (q, st) = query_prepared(&a.params, prepared, 2).unwrap();
    let ans = answer(&a.db, &q).unwrap();
    // st's prepared decode material has length a's cols (2); b.params
    // expects cols=6, so the shape check trips.
    let err = recover_prepared(&b.params, &st, &ans).unwrap_err();
    assert!(matches!(err, LweError::VectorLengthMismatch { .. }));
}

#[test]
fn no_feasible_plaintext_bits_is_rejected() {
    let err = index_pir_params::<Frodo>(1566, 1000, 8192, u32::MAX / 2).unwrap_err();
    assert_eq!(err, LweError::NoFeasiblePlaintextBits);
}

#[test]
fn rows_must_not_shrink_is_rejected() {
    let mut dep = tiny_deployment(8);
    let current = dep.db.layout().rows();
    let err = dep.db.grow_rows(current - 1).unwrap_err();
    assert_eq!(
        err,
        LweError::RowsMustNotShrink {
            current,
            requested: current - 1
        }
    );
}
