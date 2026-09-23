//! Shared test fixtures for `rrpir-uipir`'s integration tests.
//!
//! Not a test binary itself (Cargo only treats files directly under
//! `tests/` as separate test crates); every integration test file that
//! needs it does `mod common;`.

#![allow(dead_code, unused_imports)] // not every helper (or import) is used by every test file

use rrpir_lwe::{Database, Layout, LweConfig, LweScheme, setup};
use rrpir_uipir::{Client, Server, SetupPublic};

/// A small deployment for fast, exact-correctness tests: build a fresh
/// `Server`/`SetupPublic` pair for `num_records` records of `record_cells`
/// cells each, at LWE dimension `lwe_dim` and plaintext width
/// `plaintext_bits`, from `records` (record-major, length `num_records *
/// record_cells`).
pub fn deploy<S: LweScheme>(
    num_records: u32,
    record_cells: u32,
    lwe_dim: u32,
    plaintext_bits: u32,
    records: &[u32],
    seed: [u8; 32],
) -> (Server<S>, SetupPublic<S>) {
    let layout = Layout::for_scheme::<S>(num_records, record_cells).unwrap();
    let config = LweConfig::new(lwe_dim, plaintext_bits).unwrap();
    let db = Database::from_records(layout, records, plaintext_bits).unwrap();
    let built = setup::<S>(config, db, seed).unwrap();
    Server::new(built, 0)
}

/// Fresh pseudo-random record-major cells in `[0,p)`, deterministic from
/// `seed` (a cheap xorshift, not cryptographic — only used to fill test
/// databases, never as query randomness).
pub fn random_records(count: u32, plaintext_bits: u32, mut seed: u64) -> Vec<u32> {
    let modulus = 1u32 << plaintext_bits;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    (0..count)
        .map(|_| (next() % u64::from(modulus)) as u32)
        .collect()
}

/// A plain-Rust reference database: record-major `Vec<Vec<u32>>`, updated
/// the same way `Server::apply_batch` updates `D` — the ground truth
/// integration tests check the real client/server pair against.
pub struct Oracle {
    records: Vec<Vec<u32>>,
}

impl Oracle {
    /// Build from record-major flat cells.
    pub fn new(flat: &[u32], num_records: u32, record_cells: u32) -> Self {
        let records = flat
            .chunks(record_cells as usize)
            .take(num_records as usize)
            .map(<[u32]>::to_vec)
            .collect();
        Self { records }
    }

    /// Apply the same updates `Server::apply_batch` would, in order.
    pub fn apply(&mut self, batch: &[rrpir_uipir::Update]) {
        for op in batch {
            self.records[op.index as usize] = op.value.clone();
        }
    }

    /// Extend with all-zero records up to `new_total_records` (Remark
    /// 5.3: a grown row's records start out all-zero at the pin).
    pub fn grow(&mut self, new_total_records: u32, record_cells: u32) {
        while (self.records.len() as u32) < new_total_records {
            self.records.push(vec![0u32; record_cells as usize]);
        }
    }

    /// The current value of record `i`.
    pub fn get(&self, i: u32) -> &[u32] {
        &self.records[i as usize]
    }
}
