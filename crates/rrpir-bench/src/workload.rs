//! Seeded synthetic workloads: random records and change sets.
//!
//! # Purpose
//!
//! Every bench in this crate needs reproducible-but-realistic data: a
//! random initial database, plus (for later benches measuring
//! `StalenessUpdate`/`Rewind`/incremental inserts) synthetic batches of cell
//! writes in a few shapes the paper's evaluation discusses (uniformly
//! scattered edits, whole-record rewrites, a small hot set that changes far
//! more often than the rest, Sec. 8.2). This module has no dependency on
//! `rrpir_uipir`'s transcript types — later benches convert a
//! [`CellWrite`]/[`RecordWrite`] list into whatever batch type their crate
//! needs.
//!
//! # Design
//!
//! Every generator takes `rng: &mut R` with `R: rand::Rng + ?Sized` (not
//! `CryptoRng`: this data has no security requirement, only reproducibility
//! — the caller typically passes [`seeded_rng`]'s `ChaCha20Rng`). `rand`
//! 0.10's ergonomic `random_range`/`random` live on `RngExt`, whose blanket
//! impl requires `Self: Sized`, so a `?Sized`-bounded generic here cannot
//! use them; uniform sampling below a non-power-of-two bound instead uses
//! the same reject-then-modulo technique `rrpir_lwe`'s own samplers use
//! (never a biased plain `%`), and a plaintext cell's bound is always a
//! power of two (`p = 2^plaintext_bits`), so those draws are an unbiased
//! bit-mask instead.

use rand::Rng;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use std::collections::HashSet;

/// A `ChaCha20Rng` seeded from a 64-bit seed — this crate's convenience
/// seeding for reproducible workloads (`--seed`), not a security primitive.
pub fn seeded_rng(seed: u64) -> ChaCha20Rng {
    ChaCha20Rng::seed_from_u64(seed)
}

/// Draw one uniform value in `[0, bound)`, `bound > 0`, via reject-then-
/// modulo (no bias, unlike a plain `rng.next_u32() % bound` when `bound`
/// does not divide `2^32`).
fn uniform_below<R: Rng + ?Sized>(rng: &mut R, bound: u32) -> u32 {
    debug_assert!(bound > 0, "uniform_below: bound must be positive");
    let zone = u32::MAX - (u32::MAX % bound);
    loop {
        let x = rng.next_u32();
        if x < zone {
            return x % bound;
        }
    }
}

/// Draw one uniform cell value in `[0, 2^plaintext_bits)`. Unbiased by
/// masking (not rejection): the bound is always a power of two.
fn uniform_cell<R: Rng + ?Sized>(rng: &mut R, plaintext_bits: u32) -> u32 {
    debug_assert!(
        (1..=32).contains(&plaintext_bits),
        "uniform_cell: plaintext_bits out of range"
    );
    let mask = if plaintext_bits == 32 {
        u32::MAX
    } else {
        (1u32 << plaintext_bits) - 1
    };
    rng.next_u32() & mask
}

/// `count` distinct values in `[0, bound)`, order unspecified. `count` is
/// silently clamped to `bound` (there are no more distinct values to draw).
fn distinct_below<R: Rng + ?Sized>(rng: &mut R, bound: u32, count: u32) -> Vec<u32> {
    let count = count.min(bound);
    let mut seen = HashSet::with_capacity(count as usize);
    while (seen.len() as u32) < count {
        seen.insert(uniform_below(rng, bound));
    }
    seen.into_iter().collect()
}

/// `num_records * record_cells` fresh uniform cells in `[0,
/// 2^plaintext_bits)`, record-major (`out[i*record_cells+k]` is record `i`'s
/// cell `k`) — the same layout `rrpir_lwe::Database::from_records` takes.
pub fn random_records<R: Rng + ?Sized>(
    rng: &mut R,
    num_records: u32,
    record_cells: u32,
    plaintext_bits: u32,
) -> Vec<u32> {
    let total = num_records as usize * record_cells as usize;
    (0..total)
        .map(|_| uniform_cell(rng, plaintext_bits))
        .collect()
}

/// One single-cell write: set record `record`'s cell `cell` to `new_value`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellWrite {
    /// The changed record.
    pub record: u32,
    /// The changed cell within the record.
    pub cell: u32,
    /// The cell's new value (not a signed delta — a caller needing gamma
    /// subtracts the record's prior value, which this module does not
    /// track).
    pub new_value: u32,
}

/// One whole-record rewrite: replace `record`'s cells with `values`
/// (`values.len() == record_cells`, the caller's contract when applying it,
/// e.g. to a `rrpir_lwe::Database` of that shape).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordWrite {
    /// The rewritten record.
    pub record: u32,
    /// Its `record_cells` new values.
    pub values: Vec<u32>,
}

/// `count` single-cell writes, record and cell each drawn uniformly at
/// random, independently per write (so the same `(record, cell)` may recur
/// — a later batch aggregator nets repeats to their final value, as a real
/// stream of independent edits would).
pub fn uniform_cell_writes<R: Rng + ?Sized>(
    rng: &mut R,
    num_records: u32,
    record_cells: u32,
    plaintext_bits: u32,
    count: u32,
) -> Vec<CellWrite> {
    (0..count)
        .map(|_| CellWrite {
            record: uniform_below(rng, num_records),
            cell: uniform_below(rng, record_cells),
            new_value: uniform_cell(rng, plaintext_bits),
        })
        .collect()
}

/// `count` whole-record rewrites, at `count` distinct records chosen
/// uniformly without replacement (clamped to `num_records`).
pub fn whole_record_rewrites<R: Rng + ?Sized>(
    rng: &mut R,
    num_records: u32,
    record_cells: u32,
    plaintext_bits: u32,
    count: u32,
) -> Vec<RecordWrite> {
    distinct_below(rng, num_records, count)
        .into_iter()
        .map(|record| RecordWrite {
            record,
            values: (0..record_cells)
                .map(|_| uniform_cell(rng, plaintext_bits))
                .collect(),
        })
        .collect()
}

/// A "hot set" change pattern: `hot_size` distinct records are chosen once
/// (returned as the first element), then `count` single-cell writes are
/// drawn with the record fixed to a uniform member of that set each time
/// (cell and value fresh and uniform every write) — a workload where a
/// small subset of records changes far more often than the rest.
pub fn hot_set_cell_writes<R: Rng + ?Sized>(
    rng: &mut R,
    num_records: u32,
    record_cells: u32,
    plaintext_bits: u32,
    hot_size: u32,
    count: u32,
) -> (Vec<u32>, Vec<CellWrite>) {
    let hot = distinct_below(rng, num_records, hot_size);
    let writes = (0..count)
        .map(|_| {
            let record = hot[uniform_below(rng, hot.len() as u32) as usize];
            CellWrite {
                record,
                cell: uniform_below(rng, record_cells),
                new_value: uniform_cell(rng, plaintext_bits),
            }
        })
        .collect();
    (hot, writes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_records_are_in_range_and_right_length() {
        let mut rng = seeded_rng(1);
        let recs = random_records(&mut rng, 10, 7, 5);
        assert_eq!(recs.len(), 70);
        assert!(recs.iter().all(|&v| v < 32));
    }

    #[test]
    fn random_records_is_deterministic_for_the_same_seed() {
        let a = random_records(&mut seeded_rng(42), 20, 11, 8);
        let b = random_records(&mut seeded_rng(42), 20, 11, 8);
        assert_eq!(a, b);
    }

    #[test]
    fn different_seeds_usually_differ() {
        let a = random_records(&mut seeded_rng(1), 64, 16, 8);
        let b = random_records(&mut seeded_rng(2), 64, 16, 8);
        assert_ne!(a, b);
    }

    #[test]
    fn uniform_cell_writes_are_in_range() {
        let mut rng = seeded_rng(7);
        let writes = uniform_cell_writes(&mut rng, 50, 9, 4, 200);
        assert_eq!(writes.len(), 200);
        for w in &writes {
            assert!(w.record < 50);
            assert!(w.cell < 9);
            assert!(w.new_value < 16);
        }
    }

    #[test]
    fn whole_record_rewrites_touch_distinct_full_records() {
        let mut rng = seeded_rng(9);
        let writes = whole_record_rewrites(&mut rng, 30, 6, 8, 10);
        assert_eq!(writes.len(), 10);
        let mut records: Vec<u32> = writes.iter().map(|w| w.record).collect();
        records.sort_unstable();
        records.dedup();
        assert_eq!(records.len(), 10, "records must be distinct");
        for w in &writes {
            assert_eq!(w.values.len(), 6);
            assert!(w.values.iter().all(|&v| v < 256));
        }
    }

    #[test]
    fn whole_record_rewrites_count_clamped_to_num_records() {
        let mut rng = seeded_rng(3);
        let writes = whole_record_rewrites(&mut rng, 4, 2, 8, 100);
        assert_eq!(writes.len(), 4);
    }

    #[test]
    fn hot_set_cell_writes_stay_within_the_returned_hot_set() {
        let mut rng = seeded_rng(11);
        let (hot, writes) = hot_set_cell_writes(&mut rng, 1000, 8, 8, 5, 300);
        assert_eq!(hot.len(), 5);
        assert_eq!(writes.len(), 300);
        for w in &writes {
            assert!(hot.contains(&w.record), "write touched a non-hot record");
            assert!(w.cell < 8);
        }
    }
}
