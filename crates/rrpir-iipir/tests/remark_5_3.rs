//! Remark 5.3 (growth without a new hint): in `ResizeMode::AppendRows`, a
//! resize appends zero-filled rows instead of rebuilding — no LWE
//! multiply-add, no new hint, no new pin — and errors instead of exceeding
//! the deployment's fixed `max_rows`.

mod common;

use common::random_value;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_iipir::{IipirError, IncClient, IncOp, ResizeMode, StreamItem};
use rrpir_lwe::Frodo;

const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 4; // p = 16
const LWE_DIM: u32 = 16;

#[test]
fn remark_5_3_append_rows_keeps_hint_and_pin() {
    let initial = vec![None; 4];
    let (mut server, public) = common::setup_iipir::<Frodo>(
        LWE_DIM,
        4,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::AppendRows { max_rows: 16 },
        None,
        [30u8; 32],
    );
    let hint_before = public.hint.clone();
    let mut client = IncClient::<Frodo>::new(&public, 0);
    assert_eq!(client.inner().hint().as_slice(), hint_before.as_slice());

    let mut rng = ChaCha20Rng::from_seed([31u8; 32]);
    let values: Vec<Vec<u32>> = (0..5)
        .map(|i| random_value(RECORD_CELLS, PLAINTEXT_BITS, i))
        .collect();
    let batch: Vec<IncOp> = values
        .iter()
        .cloned()
        .map(|value| IncOp::Insert { value })
        .collect();
    let outcome = server.apply(&batch, &mut rng).unwrap();

    assert!(matches!(outcome.items[0], StreamItem::Grow(_)));
    assert_eq!(
        outcome.setup_work, 0,
        "Remark 5.3: growth spends no LWE multiply-add"
    );
    assert_eq!(server.capacity(), 8);

    for item in &outcome.items {
        client.apply(item).unwrap();
    }
    assert_eq!(
        client.inner().hint().as_slice(),
        hint_before.as_slice(),
        "growth must not change the hint: A*D only gained rows of zeros"
    );
    assert_eq!(
        client.inner().pin(),
        Some(0),
        "growth must not move the pin"
    );

    // The 5 inserted records and the 3 still-empty newly available ones
    // both decode correctly.
    let mut query_rng = ChaCha20Rng::from_seed([32u8; 32]);
    for (slot, value) in values.iter().enumerate() {
        let pending = client.query(slot as u32, &mut query_rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        assert_eq!(client.finish(&pending, &ans).unwrap(), Some(value.clone()));
    }
    for slot in 5..8 {
        let pending = client.query(slot, &mut query_rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        assert_eq!(client.finish(&pending, &ans).unwrap(), None);
    }
}

#[test]
fn append_rows_respects_max_rows() {
    let initial = vec![None; 4];
    let (mut server, _public) = common::setup_iipir::<Frodo>(
        LWE_DIM,
        4,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::AppendRows { max_rows: 4 },
        None,
        [33u8; 32],
    );
    let before_capacity = server.capacity();
    let before_version = server.version();

    let mut rng = ChaCha20Rng::from_seed([34u8; 32]);
    let batch: Vec<IncOp> = (0..5)
        .map(|i| IncOp::Insert {
            value: random_value(RECORD_CELLS, PLAINTEXT_BITS, i),
        })
        .collect();
    let err = server.apply(&batch, &mut rng).unwrap_err();
    assert_eq!(
        err,
        IipirError::GrowthExceedsMaxRows {
            needed_rows: 8,
            max_rows: 4
        }
    );

    assert_eq!(server.capacity(), before_capacity);
    assert_eq!(server.version(), before_version);
}
