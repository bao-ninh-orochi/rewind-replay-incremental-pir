//! Shared integration-test infrastructure: a plain-Rust reference model
//! (`Oracle`), a validity-preserving random op generator (`RandomOps`), and
//! small deployment helpers. Every test file in this crate's `tests/`
//! directory uses these instead of re-deriving its own.

#![allow(dead_code)] // not every test file uses every helper here.

use rand::{CryptoRng, RngExt};
use rrpir_keyword::{KeywordConfig, KeywordItem, KeywordPublic, KeywordScheme, KeywordServer};
use rrpir_lwe::LweScheme;
use std::collections::BTreeMap;

/// A plain, crypto-free reference model: the live key-value map right
/// after every version since `new` (absolute, never re-indexed by a
/// rebuild). Independent of bucket placement, relocations, or any other
/// implementation detail -- it only knows what a block's `KeywordOp`s do to
/// a `BTreeMap`.
pub struct Oracle {
    /// `history[v]` is the live map right after (absolute) version `v`;
    /// `history[0]` is the initial population `new` was given.
    history: Vec<BTreeMap<Vec<u8>, Vec<u8>>>,
    /// The lowest version a real client can currently reach (the last
    /// rebuild's version, or `0` if none has happened) -- `history` itself
    /// keeps every version regardless, so a test can still sanity-check
    /// pre-rebuild values even though a real `KeywordClient` cannot.
    floor: u32,
}

impl Oracle {
    /// Start the oracle at version `0` with `initial` already live (mirrors
    /// [`KeywordServer::new`]'s initial population).
    pub fn new(initial: BTreeMap<Vec<u8>, Vec<u8>>) -> Self {
        Self {
            history: vec![initial],
            floor: 0,
        }
    }

    /// Fold one block's ops into the reference model (mirrors
    /// [`KeywordServer::apply_block`]'s effect on the live map).
    pub fn apply_block(&mut self, ops: &[rrpir_keyword::KeywordOp]) {
        use rrpir_keyword::KeywordOp;
        let mut next = self.history.last().expect("history is never empty").clone();
        for op in ops {
            match op {
                KeywordOp::Insert { key, value } | KeywordOp::Update { key, value } => {
                    next.insert(key.clone(), value.clone());
                }
                KeywordOp::Delete { key } => {
                    next.remove(key.as_slice());
                }
            }
        }
        self.history.push(next);
    }

    /// Record that a rebuild happened at the current version: a real
    /// client's `reach()` starts here afterward, even though this oracle's
    /// own `history` still remembers everything before it.
    pub fn mark_rebuild(&mut self) {
        self.floor = self.current_version();
    }

    /// The version this oracle is currently at (one past the last
    /// `apply_block`, or `0` if none has happened yet).
    pub fn current_version(&self) -> u32 {
        self.history.len() as u32 - 1
    }

    /// The lowest version a real client can currently reach (the last
    /// rebuild, or `0`).
    pub fn floor(&self) -> u32 {
        self.floor
    }

    /// `key`'s value at (absolute) `version`.
    pub fn value_at(&self, version: u32, key: &[u8]) -> Option<Vec<u8>> {
        self.history[version as usize].get(key).cloned()
    }
}

/// A validity-preserving random keyword-op generator: every block it
/// produces is guaranteed acceptable to
/// [`KeywordServer::apply_block`] (inserts never repeat a live key,
/// updates/deletes always name a live one), so a test never has to discard
/// a generated block.
pub struct RandomOps {
    next_id: u64,
    live: Vec<Vec<u8>>,
    all_ever: Vec<Vec<u8>>,
    value_len: usize,
}

impl RandomOps {
    /// `value_len` must equal the deployment's `value_size_in_bytes()`.
    pub fn new(value_len: usize) -> Self {
        Self {
            next_id: 0,
            live: Vec::new(),
            all_ever: Vec::new(),
            value_len,
        }
    }

    fn mint_key(&mut self) -> Vec<u8> {
        let id = self.next_id;
        self.next_id += 1;
        id.to_be_bytes().to_vec()
    }

    fn random_value<R: CryptoRng + ?Sized>(&self, rng: &mut R) -> Vec<u8> {
        let mut v = vec![0u8; self.value_len];
        rng.fill_bytes(&mut v);
        v
    }

    /// Generate a block of `1..=max_ops` ops, randomly mixing insert (only
    /// when there is room to grow) with update/delete (only when something
    /// is live).
    pub fn random_block<R: CryptoRng + ?Sized>(
        &mut self,
        rng: &mut R,
        max_ops: usize,
    ) -> Vec<rrpir_keyword::KeywordOp> {
        use rrpir_keyword::KeywordOp;
        let n = 1 + rng.random_range(0..max_ops.max(1));
        let mut ops = Vec::with_capacity(n);
        for _ in 0..n {
            let choice: u32 = if self.live.is_empty() {
                0
            } else {
                rng.random_range(0..3u32)
            };
            match choice {
                0 => {
                    let key = self.mint_key();
                    let value = self.random_value(rng);
                    self.live.push(key.clone());
                    self.all_ever.push(key.clone());
                    ops.push(KeywordOp::Insert { key, value });
                }
                1 => {
                    let idx = rng.random_range(0..self.live.len());
                    let key = self.live[idx].clone();
                    let value = self.random_value(rng);
                    ops.push(KeywordOp::Update { key, value });
                }
                _ => {
                    let idx = rng.random_range(0..self.live.len());
                    let key = self.live.swap_remove(idx);
                    ops.push(KeywordOp::Delete { key });
                }
            }
        }
        ops
    }

    /// Every key ever inserted, live or since deleted -- the universe a
    /// reference-model test checks both present and absent behaviour over.
    pub fn all_ever(&self) -> &[Vec<u8>] {
        &self.all_ever
    }
}

/// Build a fresh [`KeywordServer`]/[`KeywordPublic`] pair and a matching
/// [`Oracle`], from `pairs`' initial population, for arity `C` and LWE
/// scheme `S`.
pub fn deploy<C, S, R>(
    config: KeywordConfig,
    pairs: Vec<(Vec<u8>, Vec<u8>)>,
    rng: &mut R,
) -> (KeywordServer<C, S>, KeywordPublic<S>, Oracle)
where
    C: KeywordScheme,
    S: LweScheme,
    R: CryptoRng + ?Sized,
{
    let oracle = Oracle::new(pairs.iter().cloned().collect());
    let (server, public) = KeywordServer::<C, S>::new(config, pairs, rng)
        .expect("test deployment config is always valid");
    (server, public, oracle)
}

/// A small config for fast, toy-`n` tests: `(d, z)` come from the caller's
/// choice of `C`; `num_buckets` should already be a valid shape for that
/// `C` (segmented-cuckoo checks this at construction).
pub fn small_config(num_buckets: u32, bucket_size: u32, lwe_dim: u32) -> KeywordConfig {
    KeywordConfig {
        num_buckets,
        bucket_size,
        fingerprint_bits: 32,
        value_bits: 32,
        lwe_dim,
        kappa: 20,
    }
}

/// Drive `item` into `client`, panicking with context on failure -- tests
/// use this instead of a bare `.unwrap()` so a failure names which block
/// (`step`) it happened at.
pub fn apply_item<S: LweScheme>(
    client: &mut rrpir_keyword::KeywordClient<S>,
    item: &KeywordItem<S>,
    step: usize,
) {
    client
        .apply(item)
        .unwrap_or_else(|e| panic!("client failed to apply block {step}: {e}"));
}
