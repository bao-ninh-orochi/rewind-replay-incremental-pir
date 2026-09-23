//! Empirical validation of the noise-budget bound (`crate::noise`): the
//! analytic tail bound is algebra, not a guarantee that the actual
//! sampled noise behaves — this measures `|⟨e,col⟩|` directly at the
//! operating points `index_pir_params` selects, and at one config pushed
//! two bits past its selected `pb` (IKPIR's "cliff" probe: the bound
//! should fail *visibly*, not just in theory).
//!
//! No `Setup`/`Database` needed — `e` and the columns are sampled
//! directly (paper §4.1's noise term `⟨e, D[:,x]⟩` depends only on the
//! error distribution and a database column's worst-case values).
//!
//! `#[ignore]`: paper-scale, run with `cargo test -p rrpir-lwe --release
//! -- --ignored` (release matters: this is tens of millions of
//! multiply-adds per config).

use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{DEFAULT_KAPPA, Frodo, LweScheme, Simple, index_pir_params};

/// Columns sampled per config; `PROBE_COLS * DRAWS` is the number of
/// independent `(e, column)` pairs measured, comfortably above the
/// plan's `10^4` floor.
const PROBE_COLS: usize = 32;
const DRAWS: usize = 320;

/// `max |⟨e, col⟩| / (Δ/2)` over `DRAWS` fresh error draws against
/// `PROBE_COLS` columns of `rows` cells sampled uniform in `[0,p)`
/// (`p = 2^pb`, the worst case the noise bound assumes). A value `< 1`
/// means every sampled decode would have succeeded; `≥ 1` means at least
/// one would have overflowed `Δ/2` and failed to decode.
fn measure_noise_margin<S: LweScheme>(rows: u32, pb: u32, seed: [u8; 32]) -> f64 {
    let modulus = 1u32 << pb;
    let mut rng = ChaCha20Rng::from_seed(seed);

    let mut columns = vec![0u32; rows as usize * PROBE_COLS];
    for cell in &mut columns {
        *cell = rng.next_u32() % modulus;
    }

    let delta_half: i64 = 1i64 << (31 - pb);
    let mut e = vec![0u32; rows as usize];
    let mut acc = vec![0u32; PROBE_COLS];
    let mut max_ratio = 0.0f64;

    for _ in 0..DRAWS {
        S::sample_error(&mut rng, &mut e);
        acc.fill(0);
        for (r, &er) in e.iter().enumerate() {
            let row = &columns[r * PROBE_COLS..(r + 1) * PROBE_COLS];
            for (a, &c) in acc.iter_mut().zip(row) {
                *a = a.wrapping_add(er.wrapping_mul(c));
            }
        }
        for &x in &acc {
            let signed: i64 = if x >= (1u32 << 31) {
                i64::from(x) - (1i64 << 32)
            } else {
                i64::from(x)
            };
            let ratio = (signed.unsigned_abs() as f64) / (delta_half as f64);
            max_ratio = max_ratio.max(ratio);
        }
    }
    max_ratio
}

/// The four paper configs (`docs/parameters.md`), at `κ=40`: `index_pir_params`'s
/// selected `pb` keeps the measured noise strictly inside `Δ/2` — with
/// margin to spare, since the analytic bound is a worst case (uniform
/// max-magnitude cells) that real, non-adversarial data will rarely hit.
#[test]
#[ignore = "paper-scale probe; run with --release"]
fn noise_margin_validates_selected_operating_points() {
    let configs: &[(&str, u32, u32, u32, u8)] = &[
        // (name, lwe_dim, num_records, record_bits, seed_byte)
        ("frodo-16", 1566, 1 << 16, 8192, 0x01),
        ("frodo-18", 1566, 1 << 18, 8192, 0x02),
        ("simple-18", 1275, 1 << 18, 8192, 0x03),
        ("simple-20", 1275, 1 << 20, 8192, 0x04),
    ];

    for &(name, lwe_dim, num_records, record_bits, seed_byte) in configs {
        let is_frodo = name.starts_with("frodo");
        let (config, layout) = if is_frodo {
            index_pir_params::<Frodo>(lwe_dim, num_records, record_bits, DEFAULT_KAPPA)
        } else {
            index_pir_params::<Simple>(lwe_dim, num_records, record_bits, DEFAULT_KAPPA)
        }
        .unwrap();

        let ratio = if is_frodo {
            measure_noise_margin::<Frodo>(layout.rows(), config.plaintext_bits(), [seed_byte; 32])
        } else {
            measure_noise_margin::<Simple>(layout.rows(), config.plaintext_bits(), [seed_byte; 32])
        };
        println!(
            "{name}: pb={} rows={} measured max|noise|/(Δ/2) = {ratio:.4}",
            config.plaintext_bits(),
            layout.rows()
        );
        assert!(
            ratio < 1.0,
            "{name}: measured noise reached {ratio:.4}× Δ/2 at the selected pb={}",
            config.plaintext_bits()
        );
    }
}

/// IKPIR's "cliff" probe: two bits above the selected `pb`, at the same
/// row count, decoding fails visibly (measured noise exceeds `Δ/2`) —
/// confirming the bound is tight enough to matter, not a vacuous
/// always-safe margin.
#[test]
#[ignore = "paper-scale probe; run with --release"]
fn noise_margin_cliff_two_bits_above_selected_pb_fails() {
    let (config, layout) = index_pir_params::<Simple>(1275, 1 << 20, 8192, DEFAULT_KAPPA).unwrap();
    let pushed_pb = config.plaintext_bits() + 2;
    assert!(pushed_pb <= rrpir_lwe::MAX_PLAINTEXT_BITS);

    let ratio = measure_noise_margin::<Simple>(layout.rows(), pushed_pb, [0x05; 32]);
    println!(
        "simple-20 pushed to pb={pushed_pb} (selected was {}): measured max|noise|/(Δ/2) = {ratio:.4}",
        config.plaintext_bits()
    );
    assert!(
        ratio >= 1.0,
        "expected pb={pushed_pb} (2 bits above the selected {}) to overflow Δ/2 visibly, got ratio={ratio:.4}",
        config.plaintext_bits()
    );
}
