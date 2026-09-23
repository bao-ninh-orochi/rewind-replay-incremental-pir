//! Def. 2 (§3.1, correctness of a preprocessing index PIR), end to end:
//! `Setup → Query → Answer → Recover` returns the queried record, for
//! every record, at every shape in the matrix, at the *deployed* LWE
//! dimension (master plan §7: "do not establish correctness only at a
//! toy dimension" — the old repo's lesson). A separate proptest at a toy
//! `n` covers breadth over many random shapes instead.

use proptest::prelude::*;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{
    Database, Frodo, Layout, LweConfig, LweScheme, Simple, answer, query, recover, setup,
};

/// Run one full round trip for every record of an `N̂` × `w` database under
/// scheme `S` at LWE dimension `lwe_dim`, asserting the decoded record
/// matches the original.
fn round_trip_every_record<S: LweScheme>(
    lwe_dim: u32,
    num_records: u32,
    record_cells: u32,
    seed_byte: u8,
) {
    let layout = Layout::for_scheme::<S>(num_records, record_cells).unwrap();
    let config = LweConfig::new(lwe_dim, 8).unwrap();
    let records: Vec<u32> = (0..num_records * record_cells)
        .map(|x| (x.wrapping_mul(2_654_435_761)) % 200)
        .collect();
    let db = Database::from_records(layout, &records, 8).unwrap();
    let deployment = setup::<S>(config, db, [seed_byte; 32]).unwrap();

    let mut rng = ChaCha20Rng::from_seed([seed_byte ^ 0xFF; 32]);
    for i in 0..num_records {
        let (q, st) = query(&deployment.params, &deployment.matrix, i, &mut rng).unwrap();
        let ans = answer(&deployment.db, &q).unwrap();
        let decoded = recover(&deployment.params, &deployment.hint, &st, &ans).unwrap();
        assert_eq!(
            decoded,
            deployment.db.record(i),
            "record {i} mismatch at N={num_records} w={record_cells}"
        );
    }
}

/// FrodoPIR at the deployed `n=1566`, every `(N̂,w)` pair in the matrix,
/// every record.
#[test]
fn round_trip_every_record_frodo_deployed_n() {
    for &num_records in &[1u32, 7, 64, 1000] {
        for &w in &[1u32, 3, 16] {
            round_trip_every_record::<Frodo>(1566, num_records, w, 0x11);
        }
    }
}

/// SimplePIR at the deployed `n=1275`, every `(N̂,w)` pair in the matrix,
/// every record — `(64,3)` in particular gives `ℓ=round(√(64/3))=5`,
/// `ρ=⌈64/5⌉=13`, so the last row holds only `64-12·5=4 < ℓ` records: a
/// partial last row.
#[test]
fn round_trip_every_record_simple_deployed_n() {
    for &num_records in &[1u32, 7, 64, 1000] {
        for &w in &[1u32, 3, 16] {
            round_trip_every_record::<Simple>(1275, num_records, w, 0x22);
        }
    }
}

/// `Simple::records_per_row(64,3)` does give a partial last row, as the
/// comment above claims — pinned directly so the round-trip test's
/// coverage claim cannot silently go stale.
#[test]
fn simple_64_3_has_a_partial_last_row() {
    let layout = Layout::for_scheme::<Simple>(64, 3).unwrap();
    assert_eq!(layout.records_per_row(), 5);
    assert_eq!(layout.rows(), 13);
    let last_row_records = 64 - (layout.rows() - 1) * layout.records_per_row();
    assert!(last_row_records < layout.records_per_row());
    assert_eq!(last_row_records, 4);
}

proptest! {
    /// Breadth over many random shapes at a *toy* `n=64` (stated here,
    /// not deployed-scale: this test's job is coverage of shapes, not of
    /// security-relevant dimensions — see `round_trip_every_record_*` for
    /// deployed-`n` correctness).
    #[test]
    fn round_trip_random_small_n(
        num_records in 1u32..40,
        record_cells in 1u32..6,
        plaintext_bits in 1u32..=8,
        seed_byte in any::<u8>(),
        query_seed in any::<u8>(),
    ) {
        for scheme in [0u8, 1] {
            let layout = if scheme == 0 {
                Layout::for_scheme::<Frodo>(num_records, record_cells).unwrap()
            } else {
                Layout::for_scheme::<Simple>(num_records, record_cells).unwrap()
            };
            let config = LweConfig::new(64, plaintext_bits).unwrap();
            let modulus = 1u32 << plaintext_bits;
            let records: Vec<u32> = (0..num_records * record_cells)
                .map(|x| x.wrapping_mul(40_503) % modulus)
                .collect();
            let db = Database::from_records(layout, &records, plaintext_bits).unwrap();
            let mut rng = ChaCha20Rng::from_seed([query_seed; 32]);

            if scheme == 0 {
                let dep = setup::<Frodo>(config, db, [seed_byte; 32]).unwrap();
                for i in 0..num_records {
                    let (q, st) = query(&dep.params, &dep.matrix, i, &mut rng).unwrap();
                    let ans = answer(&dep.db, &q).unwrap();
                    let decoded = recover(&dep.params, &dep.hint, &st, &ans).unwrap();
                    prop_assert_eq!(&decoded, &dep.db.record(i).to_vec());
                }
            } else {
                let dep = setup::<Simple>(config, db, [seed_byte; 32]).unwrap();
                for i in 0..num_records {
                    let (q, st) = query(&dep.params, &dep.matrix, i, &mut rng).unwrap();
                    let ans = answer(&dep.db, &q).unwrap();
                    let decoded = recover(&dep.params, &dep.hint, &st, &ans).unwrap();
                    prop_assert_eq!(&decoded, &dep.db.record(i).to_vec());
                }
            }
        }
    }
}
