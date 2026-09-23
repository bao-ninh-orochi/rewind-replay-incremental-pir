//! Paper §3.1: "Query never sees the database": the same query can be
//! answered against any state of it. Under the same seeded RNG, two
//! completely different databases (same layout, same public seed) must
//! produce byte-identical `Query`s.

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, answer, query, setup};

#[test]
fn query_independent_of_database() {
    let layout = Layout::new(10, 4, 1).unwrap();
    let config = LweConfig::new(48, 8).unwrap();

    let records_a: Vec<u32> = (0..40u32).map(|x| x % 200).collect();
    let records_b: Vec<u32> = (0..40u32).map(|x| (199 - x) % 200).collect();
    let db_a = Database::from_records(layout, &records_a, 8).unwrap();
    let db_b = Database::from_records(layout, &records_b, 8).unwrap();

    // Same seed, so `params`/`matrix` (and hence A^T) are identical too —
    // isolating the claim to "does the query depend on db content", not
    // "does it depend on the public matrix".
    let dep_a = setup::<Frodo>(config, db_a, [3u8; 32]).unwrap();
    let dep_b = setup::<Frodo>(config, db_b, [3u8; 32]).unwrap();
    assert_ne!(
        dep_a.hint.as_slice(),
        dep_b.hint.as_slice(),
        "sanity: the two databases must actually differ"
    );

    let mut rng_a = ChaCha20Rng::from_seed([7u8; 32]);
    let mut rng_b = ChaCha20Rng::from_seed([7u8; 32]);
    let (q_a, _st_a) = query(&dep_a.params, &dep_a.matrix, 3, &mut rng_a).unwrap();
    let (q_b, _st_b) = query(&dep_b.params, &dep_b.matrix, 3, &mut rng_b).unwrap();
    assert_eq!(
        q_a.as_slice(),
        q_b.as_slice(),
        "Query never sees the database (§3.1)"
    );

    // Contrast: Answer *does* depend on the database (the other half of
    // §3.1's two facts) — same query, different databases, different
    // answers.
    let ans_a = answer(&dep_a.db, &q_a).unwrap();
    let ans_b = answer(&dep_b.db, &q_a).unwrap();
    assert_ne!(ans_a.as_slice(), ans_b.as_slice());
}
