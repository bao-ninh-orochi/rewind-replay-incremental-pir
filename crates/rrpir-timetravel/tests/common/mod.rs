//! Shared test fixtures for `rrpir-timetravel`'s integration tests.
//!
//! Not a test binary itself (Cargo only treats files directly under
//! `tests/` as separate test crates); every integration test file that
//! needs it does `mod common;`.

#![allow(dead_code, unused_imports)] // not every helper (or import) is used by every test file

use rrpir_lwe::{Database, Layout, LweConfig, LweScheme, setup};
use rrpir_uipir::{Server, SetupPublic, Update};

/// A small deployment for fast, exact-correctness tests: build a fresh
/// `Server`/`SetupPublic` pair for `num_records` records of `record_cells`
/// cells each (one record per row), at LWE dimension `lwe_dim` and
/// plaintext width `plaintext_bits`, from `records` (record-major, length
/// `num_records * record_cells`). Mirrors `rrpir-uipir`'s own
/// `tests/common::deploy`.
pub fn deploy<S: LweScheme>(
    num_records: u32,
    record_cells: u32,
    lwe_dim: u32,
    plaintext_bits: u32,
    records: &[u32],
    seed: [u8; 32],
) -> (Server<S>, SetupPublic<S>) {
    let layout = Layout::new(num_records, record_cells, 1).unwrap();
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

/// A plain-Rust reference database that keeps every past version's full
/// snapshot, not just the current one — the ground truth
/// `rrpir-timetravel`'s tests check as-of queries, history, and Eq. (4)
/// against, by simply indexing into the version it needs instead of
/// recomputing anything.
pub struct Oracle {
    records: Vec<Vec<u32>>,
    /// `snapshots[t]` is the full record-major database as of version `t`
    /// (`snapshots[0]` is the initial state, before any batch).
    snapshots: Vec<Vec<Vec<u32>>>,
}

impl Oracle {
    /// Build from record-major flat cells; this initial state is version `0`.
    pub fn new(flat: &[u32], num_records: u32, record_cells: u32) -> Self {
        let records: Vec<Vec<u32>> = flat
            .chunks(record_cells as usize)
            .take(num_records as usize)
            .map(<[u32]>::to_vec)
            .collect();
        let snapshots = vec![records.clone()];
        Self { records, snapshots }
    }

    /// Apply the same updates `Server::apply_batch` would, in order, and
    /// record the resulting state as the next version (even if `batch` is
    /// empty — a batch with no change is still a version, paper §4).
    pub fn apply(&mut self, batch: &[Update]) {
        for op in batch {
            self.records[op.index as usize] = op.value.clone();
        }
        self.snapshots.push(self.records.clone());
    }

    /// The current value of record `i` (as of `self.version()`).
    pub fn get(&self, i: u32) -> &[u32] {
        &self.records[i as usize]
    }

    /// The value of record `i` as of version `t` (`0 <= t <= version()`).
    pub fn at(&self, t: u32, i: u32) -> &[u32] {
        &self.snapshots[t as usize][i as usize]
    }

    /// The highest recorded version (one more per `apply` call, `0` initially).
    pub fn version(&self) -> u32 {
        (self.snapshots.len() - 1) as u32
    }
}
