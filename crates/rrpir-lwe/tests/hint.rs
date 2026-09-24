//! Paper §4.1: `H = A·D`. Checked against an independent, from-scratch
//! computation (not `compute_hint` itself), and the parallel/serial
//! equivalence contract [`setup_parallel`](rrpir_lwe::setup_parallel)
//! promises.
//!
//! `Hint` stores `H` column-major (S9: `as_slice()[j·n+k] = H[k][j]`); the
//! naive reference below is still built row-major (the mathematical
//! statement of `H = A·D` is naturally row-indexed-first) and then
//! compared against the column-major buffer at the transposed offset, so
//! this file is also the test that pins the storage transpose itself.

use rrpir_lwe::{Database, Frodo, Layout, LweConfig, LweScheme, Simple, setup, setup_parallel};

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
    // Column-major (S9): `expected[x*n+k] = H[k][x]`. Only the storage
    // order changed from the pre-S9 `k*cols+x`; the summed terms are
    // identical.
    let mut expected = vec![0u32; n * cols];
    for r in 0..rows {
        for k in 0..n {
            let aik = a_t[r * n + k];
            for x in 0..cols {
                let idx = x * n + k;
                expected[idx] = expected[idx].wrapping_add(aik.wrapping_mul(cells[r * cols + x]));
            }
        }
    }
    assert_eq!(hint, expected.as_slice());
}

/// [`Hint::column`](rrpir_lwe::Hint::column) returns exactly `H[:,j]` —
/// the per-column layout invariant S9 relies on — against a naive,
/// independent computation, for small random shapes and both schemes.
#[test]
fn hint_column_matches_naive_column_sum() {
    for (num_records, w, lwe_dim) in [(5u32, 3u32, 6u32), (12, 2, 9), (7, 4, 5), (1, 1, 1)] {
        check_hint_column_matches_naive::<Frodo>(num_records, w, lwe_dim, 0x50);
        check_hint_column_matches_naive::<Simple>(num_records, w, lwe_dim, 0x51);
    }
}

fn check_hint_column_matches_naive<S: LweScheme>(
    num_records: u32,
    w: u32,
    lwe_dim: u32,
    seed_byte: u8,
) {
    let layout = Layout::for_scheme::<S>(num_records, w).unwrap();
    let config = LweConfig::new(lwe_dim, 8).unwrap();
    let records: Vec<u32> = (0..num_records * w).map(|x| (x * 11 + 3) % 200).collect();
    let db = Database::from_records(layout, &records, 8).unwrap();
    let dep = setup::<S>(config, db, [seed_byte; 32]).unwrap();

    let a_t = dep.matrix.as_slice();
    let cells = dep.db.cells();
    let n = lwe_dim as usize;
    let cols = layout.cols() as usize;
    let rows = layout.rows() as usize;

    for j in 0..cols {
        let column = dep.hint.column(j as u32);
        assert_eq!(column.len(), n, "scheme={} j={j}", S::NAME);
        for (k, &got) in column.iter().enumerate() {
            let mut expected = 0u32;
            for r in 0..rows {
                expected = expected.wrapping_add(a_t[r * n + k].wrapping_mul(cells[r * cols + j]));
            }
            assert_eq!(
                got,
                expected,
                "scheme={} n={n} cols={cols} j={j} k={k}",
                S::NAME
            );
        }
    }
}

/// `setup_parallel` (same config/db/seed) matches `setup` bit for bit, at
/// a shape comfortably above both of the crate-internal `parallel` module's
/// fan-out thresholds (`PAR_MIN_WORDS = 2^18`, `PAR_MIN_HINT_MACS = 2^20`,
/// not part of this crate's public API) so the fan-out actually runs, not
/// a vacuous pass via the small-shape fallback: this shape's
/// `words = rows·lwe_dim ≈ 3.1×10^6` (12× over) and
/// `macs = words·cols ≈ 1.6×10^8` (149× over), margins wide enough to
/// survive either threshold moving by an order of magnitude.
#[test]
fn setup_parallel_bit_identical_to_setup() {
    let num_records = 2000u32;
    let w = 50u32;
    let layout = Layout::new(num_records, w, 1).unwrap();
    let lwe_dim = 1566u32;

    let config = LweConfig::new(lwe_dim, 8).unwrap();
    let records: Vec<u32> = (0..num_records * w).map(|x| (x * 5 + 1) % 200).collect();
    let db = Database::from_records(layout, &records, 8).unwrap();

    let reference = setup::<Frodo>(config, db.clone(), [0x42; 32]).unwrap();
    let optimized = setup_parallel::<Frodo>(config, db, [0x42; 32]).unwrap();

    assert_eq!(reference.matrix.as_slice(), optimized.matrix.as_slice());
    assert_eq!(reference.hint.as_slice(), optimized.hint.as_slice());
}
