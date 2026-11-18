//! Turning a balance-change trace into real database updates (T7 clock and
//! archive modes).
//!
//! # Purpose
//!
//! Ops mode only counts. Clock and archive modes run the real server and
//! client, which need [`rrpir_uipir::Update`]s. [`block_updates`] maps one
//! block's changed accounts to updates under the T7 model: an account is a
//! record (`id mod N`, so ids beyond a paper config's `N` fold onto it), and
//! a balance change rewrites the first `k` cells of the record (the 112-bit
//! balance field), each bumped to a value guaranteed to differ (`(old + 1)
//! mod 2^pb`), so every change is real and no transcript entry is lost to a
//! chance collision. The rest of the (paper-sized) record is untouched.
//! A shadow copy of the database is updated alongside and is what decodes
//! are checked against, independently of the server's own state.
//!
//! # Related files
//!
//! - `benches/t7_trace.rs` — the consumer. `crate::ethdiff` — the trace.

use rrpir_uipir::Update;

/// The updates of one block: one [`Update`] per distinct record `id mod
/// num_records` (sorted by record, so the batch is canonical), each the
/// shadow record with its first `k` cells bumped. `shadow` holds
/// `num_records * record_cells` cells and is updated in place.
///
/// Records that two accounts of the block fold onto are updated once (the
/// bump is not applied twice).
///
/// # Constraints
///
/// `k <= record_cells`, `plaintext_bits < 32`, `shadow.len() == num_records *
/// record_cells` and `num_records > 0` (the caller derives all of these from
/// one resolved layout; they are not caller input).
pub fn block_updates(
    accounts: &[u32],
    num_records: u32,
    record_cells: u32,
    k: u32,
    plaintext_bits: u32,
    shadow: &mut [u32],
) -> Vec<Update> {
    debug_assert!(k <= record_cells && num_records > 0);
    let mut records: Vec<u32> = accounts.iter().map(|&a| a % num_records).collect();
    records.sort_unstable();
    records.dedup();
    let modulus = 1u32 << plaintext_bits;
    records
        .into_iter()
        .map(|r| {
            let base = r as usize * record_cells as usize;
            for cell in &mut shadow[base..base + k as usize] {
                *cell = (*cell + 1) % modulus;
            }
            Update {
                index: r,
                value: shadow[base..base + record_cells as usize].to_vec(),
            }
        })
        .collect()
}

/// The record changed in the most blocks of `blocks` (ties: the smallest
/// id), and how many blocks changed it — the worst case for a per-cell
/// history lookup.
pub fn most_changed_record<'a>(
    blocks: impl Iterator<Item = &'a [u32]>,
    num_records: u32,
) -> Option<(u32, u32)> {
    let mut count = vec![0u32; num_records as usize];
    let mut recs: Vec<u32> = Vec::new();
    for blk in blocks {
        recs.clear();
        recs.extend(blk.iter().map(|&a| a % num_records));
        recs.sort_unstable();
        recs.dedup(); // ids are sorted but `mod N` is not monotone
        for &r in &recs {
            count[r as usize] += 1;
        }
    }
    count
        .iter()
        .enumerate()
        .max_by_key(|&(r, &c)| (c, std::cmp::Reverse(r)))
        .filter(|&(_, &c)| c > 0)
        .map(|(r, &c)| (r as u32, c))
}

/// This process's resident set size in bytes, if the platform exposes it
/// (`/proc/self/status` on Linux); `None` elsewhere. Used for the archive's
/// client-RAM column, which is a measured delta rather than a model.
pub fn process_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kb.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_bump_the_first_k_cells_once_per_record() {
        let (n, w, k, pb) = (4u32, 5u32, 2u32, 3u32);
        let mut shadow: Vec<u32> = (0..n * w).map(|i| i % 8).collect();
        let before = shadow.clone();
        // Accounts 1 and 5 fold onto record 1; 6 onto record 2.
        let ups = block_updates(&[1, 5, 6], n, w, k, pb, &mut shadow);
        assert_eq!(ups.iter().map(|u| u.index).collect::<Vec<_>>(), vec![1, 2]);
        for u in &ups {
            let b = (u.index * w) as usize;
            assert_eq!(u.value.len(), w as usize);
            for c in 0..w as usize {
                let old = before[b + c];
                let want = if (c as u32) < k { (old + 1) % 8 } else { old };
                assert_eq!(u.value[c], want, "record {} cell {c}", u.index);
                assert_eq!(shadow[b + c], want);
            }
        }
        // Untouched records are unchanged.
        assert_eq!(&shadow[..w as usize], &before[..w as usize]);
        // Wraparound: 7 + 1 = 0 (mod 8).
        let mut s = vec![7u32; (n * w) as usize];
        let u = block_updates(&[0], n, w, k, pb, &mut s);
        assert_eq!(&u[0].value[..2], &[0, 0]);
    }

    #[test]
    fn most_changed_record_counts_blocks_not_events() {
        let blocks: Vec<Vec<u32>> = vec![vec![0, 4, 7], vec![4], vec![2, 4]];
        // N = 4: accounts 0 and 4 fold onto record 0 (once per block).
        let (r, c) = most_changed_record(blocks.iter().map(Vec::as_slice), 4).unwrap();
        assert_eq!((r, c), (0, 3));
        assert!(most_changed_record(std::iter::empty(), 4).is_none());
    }
}
