//! FrodoPIR Fig. 1 query precomputation: `prepare`/`query_prepared`/
//! `recover_prepared` must behave exactly like the on-the-fly
//! `query`/`recover` given the same randomness, for both schemes.

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{
    Database, Frodo, Layout, LweConfig, LweScheme, Simple, answer, prepare, query, query_prepared,
    recover, recover_prepared, setup,
};

/// `prepare` then `query_prepared`/`recover_prepared`, with the exact same
/// randomness a plain `query`/`recover` would have used, decodes to the
/// same record and produces the same query bytes.
#[test]
fn prepared_equals_on_the_fly() {
    let layout = Layout::new(6, 3, 1).unwrap();
    let config = LweConfig::new(48, 8).unwrap();
    let records: Vec<u32> = (0..18u32).map(|x| x % 200).collect();
    let db = Database::from_records(layout, &records, 8).unwrap();
    let dep = setup::<Frodo>(config, db, [9u8; 32]).unwrap();
    let index = 4u32;

    let mut rng_a = ChaCha20Rng::from_seed([1u8; 32]);
    let (query_a, state_a) = query(&dep.params, &dep.matrix, index, &mut rng_a).unwrap();
    let ans_a = answer(&dep.db, &query_a).unwrap();
    let decoded_a = recover(&dep.params, &dep.hint, &state_a, &ans_a).unwrap();

    let mut rng_b = ChaCha20Rng::from_seed([1u8; 32]);
    let prepared = prepare(&dep.params, &dep.matrix, &dep.hint, &mut rng_b);
    let (query_b, state_b) = query_prepared(&dep.params, prepared, index).unwrap();
    assert_eq!(
        query_a.as_slice(),
        query_b.as_slice(),
        "same s,e ⇒ same query bytes"
    );
    let ans_b = answer(&dep.db, &query_b).unwrap();
    let decoded_b = recover_prepared(&dep.params, &state_b, &ans_b).unwrap();

    assert_eq!(decoded_a, decoded_b);
    assert_eq!(decoded_a, dep.db.record(index));
}

/// Precomputed queries round-trip correctly for every record, for both
/// schemes.
#[test]
fn prepared_round_trip_both_schemes() {
    round_trip_via_prepared::<Frodo>(48);
    round_trip_via_prepared::<Simple>(40);
}

fn round_trip_via_prepared<S: LweScheme>(lwe_dim: u32) {
    let num_records = 11u32;
    let w = 4u32;
    let layout = Layout::for_scheme::<S>(num_records, w).unwrap();
    let config = LweConfig::new(lwe_dim, 8).unwrap();
    let records: Vec<u32> = (0..num_records * w).map(|x| (x * 13 + 3) % 200).collect();
    let db = Database::from_records(layout, &records, 8).unwrap();
    let dep = setup::<S>(config, db, [0x64; 32]).unwrap();

    let mut rng = ChaCha20Rng::from_seed([0x65; 32]);
    for i in 0..num_records {
        let prepared = prepare(&dep.params, &dep.matrix, &dep.hint, &mut rng);
        let (q, st) = query_prepared(&dep.params, prepared, i).unwrap();
        let ans = answer(&dep.db, &q).unwrap();
        let decoded = recover_prepared(&dep.params, &st, &ans).unwrap();
        assert_eq!(decoded, dep.db.record(i), "record {i}");
    }
}
