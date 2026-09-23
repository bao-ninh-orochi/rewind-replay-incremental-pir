//! [`WorkloadGenerator`] — synthetic `eth_getBalance` accounts and
//! per-block op generation from given counts (paper §9).
//!
//! # Purpose
//!
//! The trace committed in `data/eth_getbalance_blocks.csv` carries only
//! *how many* inserts/updates/deletes the real deployment applied per
//! block (master plan D8: synthetic keys and values, real per-block
//! counts). `WorkloadGenerator` turns one [`BlockCounts`] into an actual
//! `Vec<KeywordOp>`: it mints brand-new synthetic 20-byte addresses for
//! inserts, and picks uniformly among its own currently-live addresses for
//! updates/deletes, tracking exactly which addresses are live so every
//! generated block is valid by construction (never generates an op
//! [`crate::server::KeywordServer::apply_block`] would reject).
//!
//! # Design / architecture
//!
//! - **Clamped, not rejected.** A requested `updates`/`deletes` count
//!   larger than the current live population is clamped down to it,
//!   documented rather than silently ignored — mirroring the real
//!   deployment's own pre-existing ~204.7M-account universe, which this
//!   synthetic run has no equivalent of until [`WorkloadGenerator::seed`]
//!   (or enough prior inserts) has built one up.
//! - **Deletes use `swap_remove`** on the live list so the same address is
//!   never picked twice within one block's delete batch (each removal
//!   shrinks the pool the remaining picks draw from).
//! - **Addresses are minted sequentially**, not randomly, so no two
//!   generated addresses ever collide — the KV-SCF's own fingerprint hash
//!   (xxh3) scatters them regardless of this simple structure.
//!
//! # Related files
//!
//! - [`super::value`] — the balance codec used for every generated value.
//! - [`super::mainnet_959`] — the trace this generator is meant to replay.

use super::value::{MAX_BALANCE, encode_value};
use crate::op::KeywordOp;
use rand::{CryptoRng, RngExt};

/// One block's target insert/update/delete counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockCounts {
    /// Number of new accounts to insert this block.
    pub inserts: u32,
    /// Number of existing accounts to update this block.
    pub updates: u32,
    /// Number of existing accounts to delete this block.
    pub deletes: u32,
}

/// Generates synthetic `eth_getBalance` accounts and per-block
/// [`KeywordOp`] sequences honouring given [`BlockCounts`].
pub struct WorkloadGenerator {
    next_id: u64,
    live: Vec<[u8; 20]>,
}

impl Default for WorkloadGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkloadGenerator {
    /// A fresh generator with no live accounts.
    pub fn new() -> Self {
        Self {
            next_id: 0,
            live: Vec::new(),
        }
    }

    /// Number of addresses currently tracked as live.
    pub fn live_count(&self) -> usize {
        self.live.len()
    }

    fn mint_address(&mut self) -> [u8; 20] {
        let id = self.next_id;
        self.next_id += 1;
        let mut addr = [0u8; 20];
        addr[..8].copy_from_slice(&id.to_be_bytes());
        addr
    }

    fn random_balance<R: CryptoRng + ?Sized>(rng: &mut R) -> u128 {
        rng.random_range(0..=MAX_BALANCE)
    }

    fn mint_insert<R: CryptoRng + ?Sized>(&mut self, rng: &mut R) -> KeywordOp {
        let addr = self.mint_address();
        let balance = Self::random_balance(rng);
        self.live.push(addr);
        KeywordOp::Insert {
            key: addr.to_vec(),
            value: encode_value(balance)
                .expect("random_balance draws from 0..=MAX_BALANCE by construction")
                .to_vec(),
        }
    }

    /// Seed `count` initial accounts (an initial population to insert
    /// before replaying a trace whose first blocks assume one already
    /// exists — see the module docs).
    pub fn seed<R: CryptoRng + ?Sized>(&mut self, count: usize, rng: &mut R) -> Vec<KeywordOp> {
        (0..count).map(|_| self.mint_insert(rng)).collect()
    }

    /// Generate one block's ops honouring `counts` as closely as the
    /// current live population allows (`updates`/`deletes` are clamped
    /// down to [`WorkloadGenerator::live_count`] — see the module docs).
    pub fn generate_block<R: CryptoRng + ?Sized>(
        &mut self,
        counts: BlockCounts,
        rng: &mut R,
    ) -> Vec<KeywordOp> {
        let mut ops =
            Vec::with_capacity((counts.inserts + counts.updates + counts.deletes) as usize);

        for _ in 0..counts.inserts {
            ops.push(self.mint_insert(rng));
        }

        let updates = counts.updates.min(self.live.len() as u32);
        for _ in 0..updates {
            let idx = rng.random_range(0..self.live.len());
            let addr = self.live[idx];
            let balance = Self::random_balance(rng);
            ops.push(KeywordOp::Update {
                key: addr.to_vec(),
                value: encode_value(balance)
                    .expect("random_balance draws from 0..=MAX_BALANCE by construction")
                    .to_vec(),
            });
        }

        let deletes = counts.deletes.min(self.live.len() as u32);
        for _ in 0..deletes {
            let idx = rng.random_range(0..self.live.len());
            let addr = self.live.swap_remove(idx);
            ops.push(KeywordOp::Delete { key: addr.to_vec() });
        }

        ops
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand_chacha::ChaCha20Rng;

    /// `workload_block_counts_are_honoured` (plan normative name): with an
    /// adequately large live population, every requested count is met
    /// exactly.
    #[test]
    fn workload_block_counts_are_honoured() {
        let mut rng = ChaCha20Rng::from_seed([7u8; 32]);
        let mut generator = WorkloadGenerator::new();
        generator.seed(200, &mut rng);

        let counts = BlockCounts {
            inserts: 10,
            updates: 50,
            deletes: 20,
        };
        let ops = generator.generate_block(counts, &mut rng);

        let inserts = ops
            .iter()
            .filter(|op| matches!(op, KeywordOp::Insert { .. }))
            .count();
        let updates = ops
            .iter()
            .filter(|op| matches!(op, KeywordOp::Update { .. }))
            .count();
        let deletes = ops
            .iter()
            .filter(|op| matches!(op, KeywordOp::Delete { .. }))
            .count();
        assert_eq!(inserts, 10);
        assert_eq!(updates, 50);
        assert_eq!(deletes, 20);
        assert_eq!(generator.live_count(), 200 + 10 - 20);
    }

    /// A block requesting more updates/deletes than are live is clamped,
    /// not rejected or panicking.
    #[test]
    fn counts_exceeding_live_population_are_clamped() {
        let mut rng = ChaCha20Rng::from_seed([8u8; 32]);
        let mut generator = WorkloadGenerator::new();
        generator.seed(3, &mut rng);

        let counts = BlockCounts {
            inserts: 0,
            updates: 100,
            deletes: 100,
        };
        let ops = generator.generate_block(counts, &mut rng);
        let updates = ops
            .iter()
            .filter(|op| matches!(op, KeywordOp::Update { .. }))
            .count();
        let deletes = ops
            .iter()
            .filter(|op| matches!(op, KeywordOp::Delete { .. }))
            .count();
        // All 3 live accounts get deleted; updates can only touch whatever
        // is still live at the point each is drawn -- with 3 live and 100
        // requested deletes clamped to 3, updates (drawn first) still see
        // all 3 live and are clamped to 3 as well.
        assert_eq!(updates, 3);
        assert_eq!(deletes, 3);
        assert_eq!(generator.live_count(), 0);
    }

    /// No two minted addresses ever collide.
    #[test]
    fn minted_addresses_are_unique() {
        let mut rng = ChaCha20Rng::from_seed([9u8; 32]);
        let mut generator = WorkloadGenerator::new();
        let ops = generator.seed(500, &mut rng);
        let mut keys: Vec<&[u8]> = ops.iter().map(|op| op.key()).collect();
        keys.sort_unstable();
        let before = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), before);
    }
}
