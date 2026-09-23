//! §3.1's "Query never sees the database", extended through the UIPIR
//! layer: the same randomness produces byte-identical queries no matter
//! what batches or pin moves a client has been through
//! (`Client::query` reads only `self.params`/`self.matrix`, never the
//! staleness, hint, pin, or version).

mod common;

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::Frodo;
use rrpir_uipir::{Client, Update};

const NUM_RECORDS: u32 = 8;
const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 8;

#[test]
fn query_independent_of_mutations() {
    let (mut server_a, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &vec![0u32; (NUM_RECORDS * RECORD_CELLS) as usize],
        [5u8; 32],
    );
    let (mut server_b, public_b) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &vec![0u32; (NUM_RECORDS * RECORD_CELLS) as usize],
        [5u8; 32],
    );
    assert_eq!(
        public.hint.as_slice(),
        public_b.hint.as_slice(),
        "sanity: same seed and initial DB must give the same hint"
    );

    let mut client_a = Client::<Frodo>::new(&public, 0);
    let mut client_b = Client::<Frodo>::new(&public_b, 0);

    // Entirely different mutation histories and pin states.
    for (index, value) in [(0u32, vec![1u32, 2]), (3, vec![9, 9])] {
        let t = server_a.apply_batch(&[Update { index, value }]).unwrap();
        client_a.apply_transcript(&t).unwrap();
    }
    client_a.move_pin_by_patch().unwrap();

    for (index, value) in [(7u32, vec![50u32, 60]), (7, vec![1, 1]), (2, vec![3, 3])] {
        let t = server_b.apply_batch(&[Update { index, value }]).unwrap();
        client_b.apply_transcript(&t).unwrap();
    }
    // client_b's pin stays fixed at 0 -- deliberately different from client_a.
    assert_ne!(client_a.pin(), client_b.pin());
    assert_ne!(client_a.version(), client_b.version());

    let mut rng_a = ChaCha20Rng::from_seed([77u8; 32]);
    let mut rng_b = ChaCha20Rng::from_seed([77u8; 32]);
    for index in 0..NUM_RECORDS {
        let pending_a = client_a.query(index, &mut rng_a).unwrap();
        let pending_b = client_b.query(index, &mut rng_b).unwrap();
        assert_eq!(
            pending_a.query().as_slice(),
            pending_b.query().as_slice(),
            "index={index}: query must not depend on mutation history or pin state"
        );
    }
}
