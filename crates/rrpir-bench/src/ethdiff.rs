//! The `ETHDIFF1` balance-change trace (T7): loader, a small generated stand-in,
//! and the event list the simulators consume.
//!
//! # Purpose
//!
//! T7 replays real Ethereum activity: per block, the set of accounts whose
//! balance changed (`traces/eth-balance-diffs/README.md`). The file is not in
//! the repository (it is data, not code); `docs/t7-trace.md` records its
//! provenance and sha256. Without `--trace` the bench uses
//! [`generate_dev`], a small deterministic trace with the same shape.
//!
//! # Statement (the format, little-endian)
//!
//! ```text
//! 8 bytes   magic "ETHDIFF1"
//! u64       first_block
//! u32       n_blocks
//! u32       n_addresses            (id space: every id is < n_addresses)
//! n_blocks times:
//!   u32     count
//!   count x u32 account id         (strictly ascending: sorted, no duplicates)
//! ```
//!
//! The file is *caller input*: [`parse`] returns a typed
//! [`BenchError::TraceFormat`] for a bad magic, a truncated header or block,
//! an id outside the id space, an unsorted or duplicated list, an absurd
//! block count, and trailing bytes; it never panics and never allocates
//! more than the file's own length justifies.
//!
//! # Design
//!
//! Blocks are stored flat (`ids`, `offsets`), 4 bytes per event. The model of
//! the bench (one account = one record; a balance change rewrites its `k`
//! balance cells) means an event list over *accounts*, not cells:
//! [`EventStore::events`] interleaves the blocks with a query schedule (`Q` per
//! day, evenly spaced, index uniform over the accounts seen so far,
//! seeded) and gives every account change a fresh value (the block number),
//! so no change cancels — the trace model of N1 R2's cancel-free semantics
//! (the real balance of an account does not return to a previous wei value
//! within the window, which the trace's own statistics confirm: net-zero
//! round trips are 0.01% of touched pairs).
//!
//! # Complexity
//!
//! Parsing and event building are `O(events)` time and memory.

use crate::error::BenchError;
use crate::t5_sim::Ev;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha20Rng;
use std::path::Path;

/// The magic bytes of the format.
pub const MAGIC: &[u8; 8] = b"ETHDIFF1";
/// Blocks per simulated day (12 s blocks).
pub const BLOCKS_PER_DAY: usize = 7_200;

/// A parsed trace: per block, the sorted account ids whose balance changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EthDiffTrace {
    /// Number of the first block.
    pub first_block: u64,
    /// Size of the account id space (`ids < n_accounts`).
    pub n_accounts: u32,
    ids: Vec<u32>,
    /// `offsets[b]..offsets[b + 1]` is block `b`'s slice of `ids`.
    offsets: Vec<usize>,
}

impl EthDiffTrace {
    /// Number of blocks.
    pub fn n_blocks(&self) -> usize {
        self.offsets.len() - 1
    }

    /// Total `(block, account)` events.
    pub fn n_events(&self) -> usize {
        self.ids.len()
    }

    /// The sorted account ids of block `b` (`b < n_blocks()`).
    pub fn block(&self, b: usize) -> &[u32] {
        &self.ids[self.offsets[b]..self.offsets[b + 1]]
    }

    /// The first `n_blocks` blocks as a trace of their own (same id space).
    pub fn prefix(&self, n_blocks: usize) -> EthDiffTrace {
        let n = n_blocks.min(self.n_blocks());
        EthDiffTrace {
            first_block: self.first_block,
            n_accounts: self.n_accounts,
            ids: self.ids[..self.offsets[n]].to_vec(),
            offsets: self.offsets[..=n].to_vec(),
        }
    }

    /// Account ids in the order they first appear in the trace.
    pub fn first_seen_order(&self) -> Vec<u32> {
        let mut seen = vec![false; self.n_accounts as usize];
        let mut order = Vec::new();
        for &id in &self.ids {
            if !seen[id as usize] {
                seen[id as usize] = true;
                order.push(id);
            }
        }
        order
    }

    /// Build a trace from per-block id lists (test and generator seam).
    /// Each list must already be strictly ascending and `< n_accounts`;
    /// checked, like [`parse`].
    ///
    /// # Errors
    ///
    /// [`BenchError::TraceFormat`] on an out-of-range or unsorted list.
    pub fn from_blocks(
        first_block: u64,
        n_accounts: u32,
        blocks: &[Vec<u32>],
    ) -> Result<Self, BenchError> {
        let mut ids = Vec::new();
        let mut offsets = vec![0usize];
        for (b, blk) in blocks.iter().enumerate() {
            check_block(b, blk, n_accounts)?;
            ids.extend_from_slice(blk);
            offsets.push(ids.len());
        }
        Ok(Self {
            first_block,
            n_accounts,
            ids,
            offsets,
        })
    }
}

fn err(msg: impl Into<String>) -> BenchError {
    BenchError::TraceFormat(msg.into())
}

fn check_block(b: usize, ids: &[u32], n_accounts: u32) -> Result<(), BenchError> {
    for (i, &id) in ids.iter().enumerate() {
        if id >= n_accounts {
            return Err(err(format!(
                "block {b}: id {id} is outside the id space {n_accounts}"
            )));
        }
        if i > 0 && ids[i - 1] >= id {
            return Err(err(format!(
                "block {b}: ids are not strictly ascending at position {i}"
            )));
        }
    }
    Ok(())
}

/// Parse an `ETHDIFF1` file image.
///
/// # Errors
///
/// [`BenchError::TraceFormat`], see the module docs.
pub fn parse(bytes: &[u8]) -> Result<EthDiffTrace, BenchError> {
    const HEADER: usize = 8 + 8 + 4 + 4;
    if bytes.len() < HEADER {
        return Err(err(format!(
            "file is {} bytes, shorter than the {HEADER}-byte header",
            bytes.len()
        )));
    }
    if &bytes[..8] != MAGIC {
        return Err(err("bad magic (expected ETHDIFF1)"));
    }
    let u64_at = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().expect("8 bytes"));
    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().expect("4 bytes"));
    let first_block = u64_at(8);
    let n_blocks = u32_at(16) as usize;
    let n_accounts = u32_at(20);
    // Every block needs at least its 4-byte count: bound the allocation by
    // the file length before trusting `n_blocks`.
    if n_blocks > (bytes.len() - HEADER) / 4 {
        return Err(err(format!(
            "header claims {n_blocks} blocks but the file has room for at most {}",
            (bytes.len() - HEADER) / 4
        )));
    }

    let mut ids: Vec<u32> = Vec::with_capacity((bytes.len() - HEADER) / 4 - n_blocks);
    let mut offsets = Vec::with_capacity(n_blocks + 1);
    offsets.push(0usize);
    let mut pos = HEADER;
    for b in 0..n_blocks {
        if pos + 4 > bytes.len() {
            return Err(err(format!("block {b}: truncated before its count")));
        }
        let count = u32_at(pos) as usize;
        pos += 4;
        let need = count
            .checked_mul(4)
            .and_then(|x| pos.checked_add(x))
            .ok_or_else(|| err(format!("block {b}: count {count} overflows")))?;
        if need > bytes.len() {
            return Err(err(format!(
                "block {b}: count {count} runs past the end of the file"
            )));
        }
        let start = ids.len();
        ids.extend((0..count).map(|i| u32_at(pos + 4 * i)));
        check_block(b, &ids[start..], n_accounts)?;
        pos = need;
        offsets.push(ids.len());
    }
    if pos != bytes.len() {
        return Err(err(format!(
            "{} trailing bytes after the last block",
            bytes.len() - pos
        )));
    }
    Ok(EthDiffTrace {
        first_block,
        n_accounts,
        ids,
        offsets,
    })
}

/// Read and [`parse`] a trace file.
///
/// # Errors
///
/// [`BenchError::Io`] if the file cannot be read, else as [`parse`].
pub fn read_file(path: &Path) -> Result<EthDiffTrace, BenchError> {
    parse(&std::fs::read(path)?)
}

/// A small deterministic stand-in with the real trace's shape (dense ids in
/// order of first appearance, a skewed repeat structure, `~per_block`
/// accounts per block): used when `--trace` is absent so every mode has dev
/// input.
pub fn generate_dev(seed: u64, n_blocks: usize, per_block: usize) -> EthDiffTrace {
    let mut rng = ChaCha20Rng::seed_from_u64(seed ^ 0xE7D1_FF00);
    let mut next_id = 0u32;
    let mut blocks: Vec<Vec<u32>> = Vec::with_capacity(n_blocks);
    for _ in 0..n_blocks {
        let count = 1 + (rng.next_u32() as usize % (2 * per_block.max(1)));
        let mut blk: Vec<u32> = Vec::with_capacity(count);
        for _ in 0..count {
            // Half new accounts, half repeats skewed toward early ids.
            if next_id == 0 || rng.next_u32() % 2 == 0 {
                blk.push(next_id);
                next_id += 1;
            } else {
                let a = rng.next_u32() % next_id;
                let b = rng.next_u32() % next_id;
                blk.push(a.min(b));
            }
        }
        blk.sort_unstable();
        blk.dedup();
        blocks.push(blk);
    }
    EthDiffTrace::from_blocks(1, next_id.max(1), &blocks).expect("generated blocks are canonical")
}

/// One scheduled query: it runs after block `after_block`'s batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledQuery {
    /// The query follows this block's batch.
    pub after_block: usize,
    /// The queried account (= record) id.
    pub index: u32,
}

/// `q_per_day` queries per [`BLOCKS_PER_DAY`] blocks (at least one query in
/// total), evenly spaced, each for an account drawn uniformly from those
/// seen in blocks `0..=after_block`, seeded.
pub fn query_schedule(
    trace: &EthDiffTrace,
    q_per_day: u32,
    blocks_per_day: usize,
    seed: u64,
) -> Vec<ScheduledQuery> {
    let nb = trace.n_blocks();
    if nb == 0 || q_per_day == 0 {
        return Vec::new();
    }
    let days = nb as f64 / blocks_per_day.max(1) as f64;
    let total = ((f64::from(q_per_day) * days).round() as usize).max(1);
    let order = trace.first_seen_order();
    // seen_after[b] = number of distinct accounts in blocks 0..=b.
    let mut seen_after = Vec::with_capacity(nb);
    let mut seen = vec![false; trace.n_accounts as usize];
    let mut count = 0usize;
    for b in 0..nb {
        for &id in trace.block(b) {
            if !seen[id as usize] {
                seen[id as usize] = true;
                count += 1;
            }
        }
        seen_after.push(count);
    }
    let mut rng = ChaCha20Rng::seed_from_u64(seed ^ 0x7E57_0000 ^ u64::from(q_per_day));
    (0..total)
        .filter_map(|j| {
            let after_block = (((j as f64 + 0.5) * nb as f64 / total as f64) as usize).min(nb - 1);
            let pool = seen_after[after_block];
            if pool == 0 {
                return None; // no account seen yet (empty leading blocks)
            }
            let index = order[(rng.next_u64() % pool as u64) as usize];
            Some(ScheduledQuery { after_block, index })
        })
        .collect()
}

/// The owned backing storage of an event list (`(account, value)` pairs, one
/// run per block) and the interleaved view over it.
#[derive(Clone, Debug)]
pub struct EventStore {
    pairs: Vec<(u32, i64)>,
    offsets: Vec<usize>,
}

impl EventStore {
    /// Backing pairs for `trace`: every change of block `b` gets the fresh
    /// value `b + 1`.
    pub fn new(trace: &EthDiffTrace) -> Self {
        let mut pairs = Vec::with_capacity(trace.n_events());
        let mut offsets = Vec::with_capacity(trace.n_blocks() + 1);
        offsets.push(0);
        for b in 0..trace.n_blocks() {
            pairs.extend(trace.block(b).iter().map(|&id| (id, b as i64 + 1)));
            offsets.push(pairs.len());
        }
        Self { pairs, offsets }
    }

    /// The event list: each block's batch, followed by the queries scheduled
    /// after it. A query's class is `index mod ell` (`ell <= 1`: class 0).
    /// Empty blocks contribute no batch event.
    pub fn events<'a>(&'a self, schedule: &[ScheduledQuery], ell: u32) -> Vec<Ev<'a>> {
        let nb = self.offsets.len() - 1;
        let mut out = Vec::with_capacity(nb + schedule.len());
        let mut next = 0usize;
        for b in 0..nb {
            let slice = &self.pairs[self.offsets[b]..self.offsets[b + 1]];
            if !slice.is_empty() {
                out.push(Ev::Batch(slice));
            }
            while next < schedule.len() && schedule[next].after_block == b {
                out.push(Ev::Query {
                    class: if ell <= 1 {
                        0
                    } else {
                        schedule[next].index % ell
                    },
                });
                next += 1;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(first: u64, n_accounts: u32, blocks: &[Vec<u32>]) -> Vec<u8> {
        let mut v = MAGIC.to_vec();
        v.extend(first.to_le_bytes());
        v.extend((blocks.len() as u32).to_le_bytes());
        v.extend(n_accounts.to_le_bytes());
        for b in blocks {
            v.extend((b.len() as u32).to_le_bytes());
            for id in b {
                v.extend(id.to_le_bytes());
            }
        }
        v
    }

    #[test]
    fn parses_a_well_formed_file() {
        let blocks = vec![vec![0, 1, 5], vec![], vec![2, 5]];
        let t = parse(&encode(26_380_600, 6, &blocks)).unwrap();
        assert_eq!(t.first_block, 26_380_600);
        assert_eq!(t.n_blocks(), 3);
        assert_eq!(t.n_events(), 5);
        assert_eq!(t.block(0), &[0, 1, 5]);
        assert!(t.block(1).is_empty());
        assert_eq!(t.block(2), &[2, 5]);
        assert_eq!(t.first_seen_order(), vec![0, 1, 5, 2]);
        assert_eq!(
            t,
            EthDiffTrace::from_blocks(26_380_600, 6, &blocks).unwrap()
        );
    }

    #[test]
    fn prefix_keeps_the_first_blocks_and_the_id_space() {
        let t = EthDiffTrace::from_blocks(7, 9, &[vec![0, 1], vec![2], vec![3, 4]]).unwrap();
        let p = t.prefix(2);
        assert_eq!(p.n_blocks(), 2);
        assert_eq!(p.n_accounts, 9);
        assert_eq!(p.block(1), &[2]);
        assert_eq!(t.prefix(99), t);
        assert_eq!(t.prefix(0).n_blocks(), 0);
    }

    #[test]
    fn rejects_every_malformation_with_a_typed_error_and_no_panic() {
        let good = encode(1, 10, &[vec![0, 3], vec![4]]);
        assert!(parse(&good).is_ok());
        // Truncated at every length.
        for cut in 0..good.len() {
            assert!(
                matches!(parse(&good[..cut]), Err(BenchError::TraceFormat(_))),
                "cut {cut}"
            );
        }
        // Bad magic.
        let mut bad = good.clone();
        bad[0] = b'X';
        assert!(matches!(parse(&bad), Err(BenchError::TraceFormat(_))));
        // Trailing bytes.
        let mut long = good.clone();
        long.push(0);
        assert!(matches!(parse(&long), Err(BenchError::TraceFormat(_))));
        // Id outside the space, unsorted, duplicated.
        for blocks in [vec![vec![10]], vec![vec![3, 1]], vec![vec![2, 2]]] {
            assert!(
                matches!(
                    parse(&encode(1, 10, &blocks)),
                    Err(BenchError::TraceFormat(_))
                ),
                "{blocks:?}"
            );
        }
        // A huge block count is bounded by the file length, not allocated.
        let mut huge = MAGIC.to_vec();
        huge.extend(1u64.to_le_bytes());
        huge.extend(u32::MAX.to_le_bytes());
        huge.extend(10u32.to_le_bytes());
        assert!(matches!(parse(&huge), Err(BenchError::TraceFormat(_))));
        // A block count that overflows the file.
        let mut over = MAGIC.to_vec();
        over.extend(1u64.to_le_bytes());
        over.extend(1u32.to_le_bytes());
        over.extend(10u32.to_le_bytes());
        over.extend(u32::MAX.to_le_bytes());
        assert!(matches!(parse(&over), Err(BenchError::TraceFormat(_))));
    }

    #[test]
    fn dev_trace_is_deterministic_and_canonical() {
        let a = generate_dev(3, 120, 6);
        assert_eq!(a, generate_dev(3, 120, 6));
        assert_ne!(a, generate_dev(4, 120, 6));
        assert_eq!(a.n_blocks(), 120);
        // Ids are dense in order of first appearance.
        let order = a.first_seen_order();
        assert!(order.iter().enumerate().all(|(i, &id)| id as usize == i));
        assert_eq!(order.len(), a.n_accounts as usize);
    }

    #[test]
    fn schedule_is_even_seeded_and_only_asks_for_seen_accounts() {
        let t = generate_dev(1, 400, 5);
        let s = query_schedule(&t, 10, 100, 7);
        assert_eq!(s.len(), 40); // 4 "days" of 100 blocks, 10 per day
        assert_eq!(s, query_schedule(&t, 10, 100, 7));
        assert!(s.windows(2).all(|w| w[0].after_block <= w[1].after_block));
        for q in &s {
            let seen: std::collections::HashSet<u32> = (0..=q.after_block)
                .flat_map(|b| t.block(b).iter().copied())
                .collect();
            assert!(seen.contains(&q.index), "{q:?}");
        }
        // At least one query even for a tiny rate.
        assert_eq!(query_schedule(&t, 1, 100_000, 7).len(), 1);
        assert!(query_schedule(&t, 0, 100, 7).is_empty());
    }

    #[test]
    fn events_interleave_batches_and_queries_with_fresh_values() {
        let t = EthDiffTrace::from_blocks(1, 6, &[vec![0, 1], vec![1, 2], vec![]]).unwrap();
        let store = EventStore::new(&t);
        let sched = [
            ScheduledQuery {
                after_block: 0,
                index: 1,
            },
            ScheduledQuery {
                after_block: 2,
                index: 5,
            },
        ];
        let ev = store.events(&sched, 3);
        assert_eq!(ev.len(), 4); // batch, query, batch, query (the empty block adds no batch)
        assert_eq!(ev[0], Ev::Batch(&[(0, 1), (1, 1)]));
        assert_eq!(ev[1], Ev::Query { class: 1 });
        assert_eq!(ev[2], Ev::Batch(&[(1, 2), (2, 2)]));
        assert_eq!(ev[3], Ev::Query { class: 2 });
        // Account 1 changed in blocks 0 and 1 with distinct values.
    }
}
