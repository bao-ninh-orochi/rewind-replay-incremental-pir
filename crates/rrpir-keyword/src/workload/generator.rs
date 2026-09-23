//! [`WorkloadGenerator`] — synthetic `eth_getBalance` accounts and
//! per-block op generation from given counts (paper §9) — and
//! [`BalanceModel`], the realistic balance/delta shape it draws from,
//! calibrated against the CANS 2026 deployment's own measured transcript
//! size.
//!
//! # Purpose
//!
//! A mainnet trace (parsed by [`super::parse_block_counts`]) carries only
//! *how many* inserts/updates/deletes a real deployment applied per block
//! — never real addresses, balances, or per-account deltas.
//! `WorkloadGenerator` turns one [`BlockCounts`] into an actual
//! `Vec<KeywordOp>`: it mints brand-new synthetic 20-byte addresses for
//! inserts, and picks uniformly among its own currently-live addresses for
//! updates/deletes, tracking exactly which addresses are live — and each
//! one's current balance, needed for [`BalanceModel`]'s delta-shaped
//! updates — so every generated block is valid by construction (never
//! generates an op [`crate::server::KeywordServer::apply_block`] would
//! reject).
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
//! - **Balances follow [`BalanceModel`], not a fresh uniform draw.** A
//!   real balance is a large, roughly-log-uniform magnitude, and a real
//!   balance *change* (a transfer or a gas fee) moves it by a small delta
//!   relative to that magnitude — see [`BalanceModel`]'s own docs for why
//!   this matters for T6's transcript-size measurement, and for how its
//!   defaults were calibrated.
//!
//! # Related files
//!
//! - [`super::value`] — the balance codec used for every generated value.
//! - [`super::parse_block_counts`] — parses the trace this generator is
//!   meant to replay.
//! - `crates/rrpir-bench/benches/t6_eth.rs` — the sole full-trace-replay
//!   consumer; measures the transcript sizes [`BalanceModel`] is
//!   calibrated against, and records its parameters in its own CSVs.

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

/// How [`WorkloadGenerator`] draws synthetic balances and balance changes
/// (paper §9), calibrated so this crate's transcripts are the right
/// *shape* even though the mainnet trace it replays
/// (`crates/rrpir-bench/data/cans2026-mainnet-window.csv`) carries only
/// per-block operation counts, never real balances or per-account deltas.
///
/// # Model
///
/// - **Insert**: a fresh account's balance is drawn *log-uniform* over
///   `[2^insert_exp_low, 2^insert_exp_high]` wei — spans small deposits to
///   large holders. A literal uniform draw over the whole 96-bit range
///   would put nearly all of its mass in the top handful of bits, making
///   every inserted balance look alike in magnitude; log-uniform instead
///   spreads orders of magnitude evenly.
/// - **Update**: `balance' = balance +/- |delta|`, `|delta|` drawn
///   log-uniform over `[2^delta_exp_low, 2^delta_exp_high]` wei with a
///   uniform random sign — a real balance change (a transfer or a gas
///   fee) moves an account's balance by a small amount relative to its
///   total; it does not replace the balance with an unrelated fresh
///   number. The sign flips whenever the chosen direction would leave
///   `balance'` outside `0 < balance' < 2^96` (an update cannot drive a
///   balance negative or over the value field's width; it just moves the
///   other way instead).
///
/// # Why this matters for T6
///
/// A fresh *uniform* balance on every update touches essentially every one
/// of the value's 12 balance bytes every time — the new number is
/// statistically unrelated to the old one — which inflates the measured
/// transcript far past what a real balance change produces. A small delta
/// instead changes only the balance's low-order bytes, plus (almost
/// always) the 2 checksum bytes, which depend on the whole balance and so
/// change on essentially every real update too — matching how gas fees
/// and transfers actually move an account's balance.
///
/// # Calibration
///
/// [`BalanceModel::default`]'s exponents were chosen empirically: holding
/// `insert_exp_{low,high}` fixed and sweeping `delta_exp_high` (the
/// dominant lever, since updates outnumber inserts/deletes roughly
/// 12-to-1 in the replayed trace), each candidate was run against
/// `rrpir-bench`'s `t6_eth` at the default scaled store (`2^22` slots)
/// over the full 959-block mainnet window. `delta_exp_low=16,
/// delta_exp_high=47` gives a measured mean of **~3,543-3,551** transcript
/// entries per block across repeated runs at the same `--seed`, a ratio of
/// **~0.995-0.998** against the CANS 2026 deployment's own measured mean
/// of 3,559.5 `touched_cells` per block, and **~10,718-10,741** mean codec
/// bytes per block, a ratio of **~0.991-0.993** against the deployment's
/// own 10,812.0 mean `delta_bytes` (`crates/rrpir-bench/data/PROVENANCE.md`)
/// — comfortably inside the paper's own +/-5% target band with room to
/// spare. (The small run-to-run spread despite a fixed `--seed` is not
/// this model: the pinned `segmented-cuckoo` dependency's cuckoo-kick
/// resolution draws from the global, non-seeded `rand::rng()`, not a
/// caller-supplied RNG — see `crate` docs' "Invariants to keep" — so a
/// relocation-heavy run's exact bucket layout, and hence exact byte
/// counts, is not bit-reproducible; the *shape* this model controls is.)
/// `crates/rrpir-bench/benches/t6_eth.rs`'s own `balance_model` CSV column
/// records exactly which parameters produced a given run, so a later
/// re-calibration is checkable against this file's own history, and
/// `tests::balance_model_changes_few_cells_per_update` pins the achieved
/// per-update byte-change shape (mean ~6.6 of the 14 value bytes) so a
/// future re-calibration is a deliberate, checked change, not a silent
/// drift.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BalanceModel {
    /// `log2` of the smallest fresh-insert balance.
    pub insert_exp_low: u32,
    /// `log2` of the largest fresh-insert balance.
    pub insert_exp_high: u32,
    /// `log2` of the smallest per-update delta magnitude.
    pub delta_exp_low: u32,
    /// `log2` of the largest per-update delta magnitude.
    pub delta_exp_high: u32,
}

impl Default for BalanceModel {
    /// See the struct docs' "Calibration" section.
    fn default() -> Self {
        Self {
            insert_exp_low: 20,
            insert_exp_high: 90,
            delta_exp_low: 16,
            delta_exp_high: 47,
        }
    }
}

impl BalanceModel {
    /// One log-uniform draw in `[2^low, 2^high]`, `low <= high <= 96`: a
    /// uniform real exponent in `[low, high]`, then `round(2^exponent)`.
    /// `f64`'s 52-bit mantissa cannot represent every integer up to
    /// `2^96` exactly; the result is the nearest representable value near
    /// the chosen magnitude, which is all a synthetic workload's *shape*
    /// needs — this crate never treats a generated balance as an exact
    /// real-world figure.
    fn log_uniform<R: CryptoRng + ?Sized>(rng: &mut R, low: u32, high: u32) -> u128 {
        debug_assert!(low <= high, "BalanceModel: low exponent must be <= high");
        let exponent = rng.random_range(f64::from(low)..=f64::from(high));
        2f64.powf(exponent).round().clamp(0.0, MAX_BALANCE as f64) as u128
    }

    /// A fresh insert balance (never `0`, so a newly inserted account's
    /// value cells are never all-zero, matching a genuine deposit).
    fn insert_balance<R: CryptoRng + ?Sized>(&self, rng: &mut R) -> u128 {
        Self::log_uniform(rng, self.insert_exp_low, self.insert_exp_high).max(1)
    }

    /// `balance`'s value after one realistic change (struct docs,
    /// "Model"). Always returns a value in `1..=MAX_BALANCE`.
    fn updated_balance<R: CryptoRng + ?Sized>(&self, rng: &mut R, balance: u128) -> u128 {
        let delta = Self::log_uniform(rng, self.delta_exp_low, self.delta_exp_high).max(1);
        let up = balance.checked_add(delta).filter(|&v| v <= MAX_BALANCE);
        let down = balance.checked_sub(delta).filter(|&v| v > 0);
        // Prefer the coin-flipped direction; fall back to the other one if
        // it is out of range, and to the unchanged balance only if both
        // are (vanishingly rare given the calibrated ranges: `delta` is
        // far smaller than a typical balance, so both directions failing
        // would need `balance` simultaneously near `0` and near
        // `MAX_BALANCE`, which cannot happen for the same value).
        if rng.random_bool(0.5) {
            up.or(down).unwrap_or(balance)
        } else {
            down.or(up).unwrap_or(balance)
        }
    }
}

/// Generates synthetic `eth_getBalance` accounts and per-block
/// [`KeywordOp`] sequences honouring given [`BlockCounts`].
pub struct WorkloadGenerator {
    next_id: u64,
    /// Live addresses and each one's current balance — the latter needed
    /// so [`BalanceModel`]'s updates can move a balance by a realistic
    /// delta rather than replace it outright.
    live: Vec<([u8; 20], u128)>,
    balance_model: BalanceModel,
}

impl Default for WorkloadGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkloadGenerator {
    /// A fresh generator with no live accounts, using the calibrated
    /// [`BalanceModel::default`].
    pub fn new() -> Self {
        Self::with_balance_model(BalanceModel::default())
    }

    /// A fresh generator with no live accounts, using a caller-supplied
    /// [`BalanceModel`] instead of the calibrated default — used by this
    /// module's own calibration test
    /// (`tests::balance_model_changes_few_cells_per_update`) and
    /// available to a caller that wants a different shape.
    pub fn with_balance_model(balance_model: BalanceModel) -> Self {
        Self {
            next_id: 0,
            live: Vec::new(),
            balance_model,
        }
    }

    /// Number of addresses currently tracked as live.
    pub fn live_count(&self) -> usize {
        self.live.len()
    }

    /// This generator's active [`BalanceModel`] — read back (rather than
    /// re-constructed) by a caller that wants to record exactly which
    /// parameters produced a given run, e.g. `t6_eth`'s own `balance_model`
    /// CSV column.
    pub fn balance_model(&self) -> BalanceModel {
        self.balance_model
    }

    fn mint_address(&mut self) -> [u8; 20] {
        let id = self.next_id;
        self.next_id += 1;
        let mut addr = [0u8; 20];
        addr[..8].copy_from_slice(&id.to_be_bytes());
        addr
    }

    fn mint_insert<R: CryptoRng + ?Sized>(&mut self, rng: &mut R) -> KeywordOp {
        let addr = self.mint_address();
        let balance = self.balance_model.insert_balance(rng);
        self.live.push((addr, balance));
        KeywordOp::Insert {
            key: addr.to_vec(),
            value: encode_value(balance)
                .expect("BalanceModel::insert_balance stays within 1..=MAX_BALANCE by construction")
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
            let (addr, balance) = self.live[idx];
            let new_balance = self.balance_model.updated_balance(rng, balance);
            self.live[idx].1 = new_balance;
            ops.push(KeywordOp::Update {
                key: addr.to_vec(),
                value: encode_value(new_balance)
                    .expect(
                        "BalanceModel::updated_balance stays within 1..=MAX_BALANCE by construction",
                    )
                    .to_vec(),
            });
        }

        let deletes = counts.deletes.min(self.live.len() as u32);
        for _ in 0..deletes {
            let idx = rng.random_range(0..self.live.len());
            let (addr, _balance) = self.live.swap_remove(idx);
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

    /// With an adequately large live population, every requested count is
    /// met exactly.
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

    /// Every generated balance (insert or update) round-trips through the
    /// value codec — `BalanceModel` never produces `0` or a value above
    /// `MAX_BALANCE`.
    #[test]
    fn generated_balances_always_encode() {
        let mut rng = ChaCha20Rng::from_seed([11u8; 32]);
        let mut generator = WorkloadGenerator::new();
        generator.seed(50, &mut rng);
        for _ in 0..20 {
            let ops = generator.generate_block(
                BlockCounts {
                    inserts: 5,
                    updates: 30,
                    deletes: 2,
                },
                &mut rng,
            );
            for op in &ops {
                if let KeywordOp::Insert { value, .. } | KeywordOp::Update { value, .. } = op {
                    super::super::value::decode_value(value)
                        .expect("BalanceModel-generated values always decode cleanly");
                }
            }
        }
    }

    /// [`BalanceModel::default`]'s per-update shape stays realistic,
    /// measured directly on the *encoded* value bytes (balance ‖
    /// checksum, `super::value`) rather than on packed PIR cells (a
    /// packed cell's width depends on the deployment's `plaintext_bits`,
    /// which this crate never resolves; the byte level is what this
    /// crate itself can measure) — a single update changes only a modest,
    /// calibrated share of the 14 value bytes, nowhere near "every byte,
    /// every time", which is what a fresh uniform balance (the model this
    /// replaced) would produce. This is the finer-grained, in-process
    /// analogue of `t6_eth`'s own cell-level calibration measurement (see
    /// `BalanceModel`'s own docs), banded generously so this test does
    /// not need updating on every re-calibration of T6's own target.
    #[test]
    fn balance_model_changes_few_cells_per_update() {
        let mut rng = ChaCha20Rng::from_seed([42u8; 32]);
        let model = BalanceModel::default();
        const SAMPLES: u32 = 20_000;

        let mut balance = model.insert_balance(&mut rng);
        let mut changed_bytes_total: u64 = 0;
        for _ in 0..SAMPLES {
            let before = encode_value(balance).unwrap();
            let after_balance = model.updated_balance(&mut rng, balance);
            let after = encode_value(after_balance).unwrap();
            changed_bytes_total += before
                .iter()
                .zip(after.iter())
                .filter(|(a, b)| a != b)
                .count() as u64;
            balance = after_balance;
        }
        let mean_changed = changed_bytes_total as f64 / f64::from(SAMPLES);

        // A fresh uniform balance would change essentially all 14 bytes
        // every time; the calibrated delta model changes only a modest
        // fraction of them. Banded well clear of both that ceiling and 0.
        assert!(
            (3.0..=9.0).contains(&mean_changed),
            "mean changed value bytes per update = {mean_changed}, expected roughly 3..9 \
             (a fresh uniform balance would change close to all 14)"
        );
    }
}
