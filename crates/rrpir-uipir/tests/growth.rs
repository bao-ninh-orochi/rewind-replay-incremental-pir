//! Remark 5.3 (growth without a new hint), the mechanics `Server`/
//! `Client::grow_rows` implement: growing row capacity leaves the hint
//! bit for bit unchanged, the new records decode to all-zero at the pin,
//! and both old and newly available records keep working afterward.

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::Frodo;
use rrpir_uipir::{Client, Update};

const NUM_RECORDS: u32 = 8;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 8;

#[test]
fn grow_rows_keeps_hint_and_decodes_new_rows() {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x600D);
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        [13u8; 32],
    );
    let hint_before = public.hint.clone();
    let mut client = Client::<Frodo>::new(&public, 0);
    assert_eq!(client.hint().as_slice(), hint_before.as_slice());

    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);

    let new_rows = NUM_RECORDS + 5; // Frodo: ell=1, so this is also the new record count
    let event = server.grow_rows(new_rows).unwrap();
    client.grow_rows(&event).unwrap();
    oracle.grow(new_rows, RECORD_CELLS);

    assert_eq!(server.params().layout().num_records(), new_rows);
    assert_eq!(
        client.hint().as_slice(),
        hint_before.as_slice(),
        "growth must not change the hint: A·D only gained rows of zeros"
    );
    assert_eq!(client.version(), 0);
    assert_eq!(client.pin(), Some(0));

    let mut rng = ChaCha20Rng::from_seed([14u8; 32]);

    // Every newly available record decodes to all-zero at the pin.
    for new_index in NUM_RECORDS..new_rows {
        let pending = client.query(new_index, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let got = client.finish(&pending, &ans).unwrap();
        assert_eq!(
            got,
            vec![0u32; RECORD_CELLS as usize],
            "new_index={new_index}"
        );
        assert_eq!(got, oracle.get(new_index));
    }

    // A pre-existing record still decodes correctly after growth.
    let pending = client.query(2, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();
    let got = client.finish(&pending, &ans).unwrap();
    assert_eq!(got, oracle.get(2));

    // Writing into a newly available record flows through F as usual.
    let new_index = NUM_RECORDS + 2;
    let batch = [Update {
        index: new_index,
        value: vec![5u32, 6, 7],
    }];
    oracle.apply(&batch);
    let trans = server.apply_batch(&batch).unwrap();
    client.apply_transcript(&trans).unwrap();

    let pending = client.query(new_index, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();
    let got = client.finish(&pending, &ans).unwrap();
    assert_eq!(got, vec![5u32, 6, 7]);
    assert_eq!(got, oracle.get(new_index));
}
