//! Paper §4.1: `H = A·D`. Checked against an independent, from-scratch
//! computation (not `compute_hint` itself), and the parallel/serial
//! equivalence contract [`setup_parallel`](rrpir_lwe::setup_parallel)
//! promises.

use rrpir_lwe::{Database, Frodo, Layout, LweConfig, Simple, setup, setup_parallel};

/// `H[k][x] = Σ_r A^T[r][k]·D[r][x]`, computed directly from the setup's
/// own `matrix`/`db` (not by calling `compute_hint`), for both schemes.
#[test]
fn hint_equals_naive_a_times_d() {
    for (num_records, w) in [(9u32, 4u32), (23, 3)] {
        // Frodo
        let layout = Layout::for_scheme::<Frodo>(num_records, w).unwrap();
        let config = LweConfig::new(48, 8).unwrap();
        let records: Vec<u32> = (0..num_records * w).map(|x| (x * 3 + 7) % 200).collect();
        let db = Database::from_records(layout, &records, 8).unwrap();
        let dep = setup::<Frodo>(config, db, [0x30; 32]).unwrap();
        assert_naive_hint_matches(
            dep.matrix.as_slice(),
            dep.db.cells(),
            layout,
            config.lwe_dim(),
            dep.hint.as_slice(),
        );

        // Simple
        let layout = Layout::for_scheme::<Simple>(num_records, w).unwrap();
        let config = LweConfig::new(40, 8).unwrap();
        let db = Database::from_records(layout, &records, 8).unwrap();
        let dep = setup::<Simple>(config, db, [0x31; 32]).unwrap();
        assert_naive_hint_matches(
            dep.matrix.as_slice(),
            dep.db.cells(),
            layout,
            config.lwe_dim(),
            dep.hint.as_slice(),
        );
    }
}

fn assert_naive_hint_matches(
    a_t: &[u32],
    cells: &[u32],
    layout: Layout,
    lwe_dim: u32,
    hint: &[u32],
) {
    let rows = layout.rows() as usize;
    let cols = layout.cols() as usize;
    let n = lwe_dim as usize;
    let mut expected = vec![0u32; n * cols];
    for r in 0..rows {
        for k in 0..n {
            let aik = a_t[r * n + k];
            for x in 0..cols {
                let idx = k * cols + x;
                expected[idx] = expected[idx].wrapping_add(aik.wrapping_mul(cells[r * cols + x]));
            }
        }
    }
    assert_eq!(hint, expected.as_slice());
}

/// `setup_parallel` (same config/db/seed) matches `setup` bit for bit, at
/// a shape shaped above both parallel thresholds so the fan-out actually
/// runs (not a vacuous pass via the small-shape fallback).
#[test]
fn setup_parallel_bit_identical_to_setup() {
    let num_records = 200u32;
    let w = 20u32;
    let layout = Layout::new(num_records, w, 1).unwrap();
    let lwe_dim = 1566u32;
    let words = u64::from(layout.rows()) * u64::from(lwe_dim);
    let macs = words * u64::from(layout.cols());
    assert!(
        words >= rrpir_lwe::parallel::PAR_MIN_WORDS as u64,
        "test shape must exceed the matrix-expansion parallel threshold"
    );
    assert!(
        macs >= rrpir_lwe::parallel::PAR_MIN_HINT_MACS,
        "test shape must exceed the hint-precompute parallel threshold"
    );

    let config = LweConfig::new(lwe_dim, 8).unwrap();
    let records: Vec<u32> = (0..num_records * w).map(|x| (x * 5 + 1) % 200).collect();
    let db = Database::from_records(layout, &records, 8).unwrap();

    let reference = setup::<Frodo>(config, db.clone(), [0x42; 32]).unwrap();
    let optimized = setup_parallel::<Frodo>(config, db, [0x42; 32]).unwrap();

    assert_eq!(reference.matrix.as_slice(), optimized.matrix.as_slice());
    assert_eq!(reference.hint.as_slice(), optimized.hint.as_slice());
}
