//! [`KeywordServer`] — the server side of a time-travel keyword PIR
//! deployment (paper §7): `d` updatable index PIR servers, one per KV-SCF
//! segment, driven from one authoritative key-value map.
//!
//! # Purpose
//!
//! Owns the KV-SCF [`CuckooKVStore`] (fingerprints and packed values only
//! — it is not the source of truth for *which* keys exist, since a
//! fingerprint collision could otherwise be mistaken for a live key) and
//! one [`rrpir_uipir::Server`] per segment. [`KeywordServer::apply_block`]
//! is the paper's "mutation phase": validate a batch of [`KeywordOp`]s
//! against the live map atomically, apply them to the store, group the
//! touched buckets by segment, and issue one whole-record `Update` per
//! touched bucket to that segment's server — every segment advances every
//! block, even with an empty update list, so all segments' clients stay in
//! lockstep (§7: "all segments share one version counter and one pin").
//!
//! # Design / architecture
//!
//! - **The live map is the source of truth for key membership**; the
//!   store's fingerprints alone cannot distinguish "key present" from "some
//!   other key's fingerprint happens to match here" (that collision is
//!   exactly Theorem 7.1's filter term). [`KeywordServer::apply_block`]
//!   therefore validates every op's precondition (`Insert` iff absent,
//!   `Update`/`Delete` iff present) against the live map, not the store.
//! - **Whole-record updates, not per-cell deltas.** Unlike IKPIR's
//!   incremental-hint-patch path (`fold_mutations_into_row_deltas`), a
//!   touched bucket is re-read in full from `store.as_cells()` after every
//!   op in the block has been applied, and handed to
//!   [`rrpir_uipir::Server::apply_batch`] as one [`Update`] — that method's
//!   own `NetChangeTracker` computes the net per-cell transcript, so this
//!   crate never has to reason about how many times a bucket was touched
//!   within one block.
//! - **`TableFull` triggers a rebuild, not a rollback.** The KV-SCF rolls
//!   its own failed insert back, but earlier ops in the same block may
//!   already have committed; rather than manually undo them, the whole
//!   store is discarded and rebuilt fresh, at twice the buckets, from the
//!   post-block live map (which already reflects every op in the block,
//!   including the one that overflowed the old store) — see
//!   `KeywordServer::rebuild`.
//! - **A rebuild is staged entirely in locals and committed only on
//!   success.** `apply_block`'s pass 2 has already mutated `self.store`
//!   (partially, up to the op that overflowed it) by the time `rebuild`
//!   runs, so there is no clean pre-block state to fall back to if the
//!   rebuild itself fails — `rebuild` therefore never assigns to `self`
//!   until it has a fully-built replacement store and segment set in
//!   hand. A `TableFull` while repopulating the new store retries at the
//!   next doubling, up to [`MAX_REBUILD_ATTEMPTS`] times; any other error,
//!   or exhausting every attempt, is unrecoverable (the tainted old store
//!   is the only state left, and it disagrees with `self.live`), so the
//!   server is marked poisoned and every later [`KeywordServer::apply_block`]/
//!   [`KeywordServer::answer`] call returns [`KeywordError::ServerPoisoned`]
//!   instead of risking silently-wrong answers or a panic on the drifted
//!   state.
//!
//! # Related files
//!
//! - [`crate::scheme::KeywordScheme`] — the per-arity store-construction
//!   bridge this module's `new`/`rebuild` call.
//! - [`crate::client::KeywordClient`] — the matching client.
//! - [`crate::wire`] — the types this module produces/consumes.

use crate::config::KeywordConfig;
use crate::error::KeywordError;
use crate::op::KeywordOp;
use crate::scheme::KeywordScheme;
use crate::wire::{KeywordAnswer, KeywordItem, KeywordPublic, KeywordQuery};
use rand::CryptoRng;
use rrpir_lwe::{
    Database, Geometry, Layout, LweConfig, LweScheme, max_plaintext_bits, random_seed, setup,
};
use rrpir_uipir::{Server, SetupPublic, Update};
use segmented_cuckoo::{CuckooError, CuckooKVStore, CuckooParams};
use std::collections::{BTreeMap, BTreeSet};

/// Choose `plaintext_bits` and the per-segment [`Layout`] (see
/// `docs/keyword.md`'s kappa-split section for the derivation): `cps =
/// ceil((f+v)/pb)` cells per slot, `w = z*cps` cells per
/// bucket record, at noise budget `kappa+1` union-bounded over all `d`
/// segments' `w` cells combined (`cells_decoded = d*w` — a keyword query
/// decodes one record per segment, `d` in total, and this crate's filter
/// term in [`crate::config`] takes the other half of the `kappa` budget).
pub(crate) fn derive_pb<S: LweScheme>(
    config: &KeywordConfig,
    arity: u32,
) -> Result<(u32, Layout), KeywordError> {
    let segment_size = config.num_buckets / arity;
    let z = config.bucket_size;
    let f = config.fingerprint_bits;
    let v = config.value_bits;
    let geometry = |pb: u32| -> Option<Geometry> {
        let cps = (f + v).div_ceil(pb);
        let w = z * cps;
        let layout = Layout::for_scheme::<S>(segment_size, w).ok()?;
        Some(Geometry {
            rows: layout.rows(),
            cells_decoded: arity * w,
        })
    };
    let pb = max_plaintext_bits::<S>(config.kappa + 1, geometry)
        .ok_or(KeywordError::NoFeasiblePlaintextBits)?;
    let cps = (f + v).div_ceil(pb);
    let w = z * cps;
    let layout = Layout::for_scheme::<S>(segment_size, w)?;
    Ok((pb, layout))
}

/// How many successive doublings `KeywordServer::rebuild` tries before
/// giving up and poisoning the server. Only a `TableFull` while
/// repopulating the new store is retried at the next doubling; every other
/// failure (filter-term/noise budget/shape) cannot be fixed by a further
/// doubling (see `crate::config`'s module docs and `derive_pb`'s own
/// monotonicity) and poisons immediately instead of spending more attempts
/// on it.
pub const MAX_REBUILD_ATTEMPTS: u32 = 4;

/// The per-segment state `build_segments` produces: one live server and
/// one wire-shippable setup bundle per segment, in segment order.
type Segments<S> = (Vec<Server<S>>, Vec<SetupPublic<S>>);

/// A fully-built replacement for a `KeywordServer`'s store and segments —
/// [`KeywordServer::attempt_rebuild`]'s success value, committed to `self`
/// only by its caller.
type RebuiltState<C, S> = (CuckooKVStore<C>, Segments<S>);

/// Run `rrpir_lwe::setup` once per segment over `store`'s current cells,
/// with a fresh seed each (never shared across segments), at `version`.
fn build_segments<C, S, R>(
    store: &CuckooKVStore<C>,
    config: &KeywordConfig,
    arity: u32,
    layout: Layout,
    pb: u32,
    version: u32,
    rng: &mut R,
) -> Result<Segments<S>, KeywordError>
where
    C: KeywordScheme,
    S: LweScheme,
    R: CryptoRng + ?Sized,
{
    let w = layout.record_cells() as usize;
    let seg_cells = layout.num_records() as usize * w;
    let cells = store.as_cells();
    let lwe_config = LweConfig::new(config.lwe_dim, pb)?;

    let mut segments = Vec::with_capacity(arity as usize);
    let mut publics = Vec::with_capacity(arity as usize);
    for sigma in 0..arity as usize {
        let start = sigma * seg_cells;
        let records = &cells[start..start + seg_cells];
        let db = Database::from_records(layout, records, pb)?;
        let seed = random_seed(rng);
        let built = setup::<S>(lwe_config, db, seed)?;
        let (server, public) = Server::new(built, version);
        segments.push(server);
        publics.push(public);
    }
    Ok((segments, publics))
}

/// Apply every op in `ops` to `map` in order (`Insert`/`Update` overwrite,
/// `Delete` removes) — the plain, crypto-free effect a block has on the
/// authoritative key-value map, used both to commit a successful block and
/// (via a clone) to compute the post-block map a rebuild starts from.
fn apply_ops_to_map(map: &mut BTreeMap<Vec<u8>, Vec<u8>>, ops: &[KeywordOp]) {
    for op in ops {
        match op {
            KeywordOp::Insert { key, value } | KeywordOp::Update { key, value } => {
                map.insert(key.clone(), value.clone());
            }
            KeywordOp::Delete { key } => {
                map.remove(key.as_slice());
            }
        }
    }
}

/// The server side of a time-travel keyword PIR deployment, generic over
/// the KV-SCF arity `C` and the LWE scheme `S`.
pub struct KeywordServer<C: KeywordScheme, S: LweScheme> {
    config: KeywordConfig,
    store: CuckooKVStore<C>,
    segments: Vec<Server<S>>,
    /// The authoritative key -> value map (see the module docs for why the
    /// store's fingerprints alone cannot serve this role).
    live: BTreeMap<Vec<u8>, Vec<u8>>,
    version: u32,
    epoch: u32,
    /// Set once a rebuild fails unrecoverably (see the module docs).
    /// `apply_block`/`answer` refuse with [`KeywordError::ServerPoisoned`]
    /// while this is set; there is no path back from it short of
    /// discarding this server for a fresh one.
    poisoned: bool,
}

impl<C: KeywordScheme, S: LweScheme> KeywordServer<C, S> {
    /// Build a fresh deployment from `config` and an initial `(key,
    /// value)` population, at version `0`, epoch `0`.
    ///
    /// # Errors
    ///
    /// [`KeywordError::FilterTermExceedsBudget`] /
    /// [`KeywordError::NoFeasiblePlaintextBits`] if `config` cannot meet
    /// its own budget at arity `C::ARITY`; [`KeywordError::DuplicateKey`]
    /// if `pairs` names the same key twice;
    /// [`KeywordError::ValueLengthMismatch`] if some value's length does
    /// not match `config.value_bits`; otherwise a wrapped
    /// [`CuckooError`] (e.g. `TableFull` if `pairs` does not fit at
    /// `config.num_buckets`) or [`rrpir_lwe`] error.
    pub fn new<R: CryptoRng + ?Sized>(
        config: KeywordConfig,
        pairs: Vec<(Vec<u8>, Vec<u8>)>,
        rng: &mut R,
    ) -> Result<(Self, KeywordPublic<S>), KeywordError> {
        let arity = C::ARITY;
        config.validate(arity)?;
        let (pb, layout) = derive_pb::<S>(&config, arity)?;

        let mut store = C::new_store(
            config.num_buckets,
            config.bucket_size,
            config.fingerprint_bits,
            config.value_bits,
            pb,
        )?;
        store.enable_mutation_log();

        // Validate the whole initial population before inserting any of
        // it (ONR-005: an Insert batch is just a block of Inserts, so it
        // gets the same atomicity).
        let value_len = store.value_size_in_bytes();
        let mut live = BTreeMap::new();
        for (key, value) in pairs {
            if value.len() != value_len {
                return Err(KeywordError::ValueLengthMismatch {
                    expected: value_len,
                    got: value.len(),
                });
            }
            if live.contains_key(&key) {
                return Err(KeywordError::DuplicateKey);
            }
            live.insert(key, value);
        }
        for (key, value) in &live {
            store.insert(key, value)?;
        }
        // Segments are built fresh from the populated store below, not
        // from a transcript, so the initial population's mutation log has
        // nothing to feed.
        let _ = store.drain_mutations();

        let (segments, publics) =
            build_segments::<C, S, R>(&store, &config, arity, layout, pb, 0, rng)?;
        let public = KeywordPublic {
            cuckoo: store.params(),
            segments: publics,
        };
        Ok((
            Self {
                config,
                store,
                segments,
                live,
                version: 0,
                epoch: 0,
                poisoned: false,
            },
            public,
        ))
    }

    /// [`KeywordError::ServerPoisoned`] if a previous rebuild failed
    /// unrecoverably; `Ok(())` otherwise. The first check in every method
    /// that reads or writes server state.
    fn check_poisoned(&self) -> Result<(), KeywordError> {
        if self.poisoned {
            return Err(KeywordError::ServerPoisoned);
        }
        Ok(())
    }

    /// Apply one block of keyword operations (paper §7's mutation phase).
    ///
    /// Validated atomically against the live map before anything is
    /// touched; on success, every segment advances by exactly one version
    /// (an untouched segment's transcript is simply empty). A `TableFull`
    /// on some `Insert` triggers `KeywordServer::rebuild` instead of
    /// returning an error.
    ///
    /// # Errors
    ///
    /// [`KeywordError::ServerPoisoned`] if an earlier rebuild already
    /// failed unrecoverably; [`KeywordError::KeyAlreadyExists`] if some
    /// `Insert` names a key already live at that point in the batch;
    /// [`KeywordError::KeyNotFound`] if some `Update`/`Delete` names a key
    /// not live at that point; [`KeywordError::ValueLengthMismatch`] if
    /// some value's length is wrong; [`KeywordError::RebuildStillFull`] if
    /// a rebuild still cannot hold the post-block live map after
    /// [`MAX_REBUILD_ATTEMPTS`] doublings (this also poisons the server —
    /// see the module docs); otherwise a wrapped
    /// [`rrpir_uipir::UipirError`] from a segment's `apply_batch`
    /// (unreachable in practice, since every `Update` this method builds
    /// is shape-correct by construction).
    pub fn apply_block<R: CryptoRng + ?Sized>(
        &mut self,
        ops: &[KeywordOp],
        rng: &mut R,
    ) -> Result<KeywordItem<S>, KeywordError> {
        self.check_poisoned()?;
        let value_len = self.store.value_size_in_bytes();

        // Pass 1: validate every op in order against an overlay of the
        // live map (read-only; nothing is touched on error).
        let mut overlay: BTreeMap<&[u8], bool> = BTreeMap::new();
        for op in ops {
            let key = op.key();
            let is_live = overlay
                .get(key)
                .copied()
                .unwrap_or_else(|| self.live.contains_key(key));
            match op {
                KeywordOp::Insert { value, .. } => {
                    if is_live {
                        return Err(KeywordError::KeyAlreadyExists);
                    }
                    if value.len() != value_len {
                        return Err(KeywordError::ValueLengthMismatch {
                            expected: value_len,
                            got: value.len(),
                        });
                    }
                    overlay.insert(key, true);
                }
                KeywordOp::Update { value, .. } => {
                    if !is_live {
                        return Err(KeywordError::KeyNotFound);
                    }
                    if value.len() != value_len {
                        return Err(KeywordError::ValueLengthMismatch {
                            expected: value_len,
                            got: value.len(),
                        });
                    }
                    overlay.insert(key, true);
                }
                KeywordOp::Delete { .. } => {
                    if !is_live {
                        return Err(KeywordError::KeyNotFound);
                    }
                    overlay.insert(key, false);
                }
            }
        }
        drop(overlay);

        // Pass 2: apply to the store in order.
        for op in ops {
            let outcome = match op {
                KeywordOp::Insert { key, value } => self.store.insert(key, value),
                KeywordOp::Update { key, value } => self.store.update(key, value),
                KeywordOp::Delete { key } => self.store.delete(key),
            };
            if let Err(e) = outcome {
                return match e {
                    CuckooError::TableFull => {
                        // Only now materialise the post-block live map:
                        // clone once and replay every op (pass 1 already
                        // proved each op valid in sequence against it).
                        let mut new_live = self.live.clone();
                        apply_ops_to_map(&mut new_live, ops);
                        self.rebuild(new_live, rng)
                    }
                    other => unreachable!(
                        "pass 1 already validated every op's key liveness and value \
                         length against the live map, so the store cannot reject \
                         {op:?}: {other}"
                    ),
                };
            }
        }

        // Success: commit the live map in place (no clone needed) and
        // turn the drained mutations into one whole-record Update per
        // touched bucket, per segment.
        apply_ops_to_map(&mut self.live, ops);

        let mutations = self.store.drain_mutations();
        let params = self.store.params();
        let segment_size = params.segment_size();
        let arity = params.arity();
        let w = (params.bucket_size * params.cells_per_slot()) as usize;

        let mut touched: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); arity];
        for m in &mutations {
            let sigma = (m.bucket / segment_size) as usize;
            let local = m.bucket % segment_size;
            touched[sigma].insert(local);
        }

        let cells = self.store.as_cells();
        let mut transcripts = Vec::with_capacity(arity);
        for (sigma, server) in self.segments.iter_mut().enumerate() {
            let updates: Vec<Update> = touched[sigma]
                .iter()
                .map(|&local| {
                    let global = sigma as u32 * segment_size + local;
                    let start = global as usize * w;
                    Update {
                        index: local,
                        value: cells[start..start + w].to_vec(),
                    }
                })
                .collect();
            transcripts.push(server.apply_batch(&updates)?);
        }

        self.version += 1;
        Ok(KeywordItem::Block {
            version: self.version,
            transcripts,
        })
    }

    /// Rebuild the filter from `new_live` (paper §7, "Rebuilds"), doubling
    /// the bucket count on each attempt: re-derive `plaintext_bits`/
    /// `Layout`, build a fresh store, insert every key of `new_live`,
    /// `Setup` every segment fresh at version `k+1` with a new seed each,
    /// and bump the epoch. Every attempt is staged in
    /// [`KeywordServer::attempt_rebuild`], touching no field of `self`, so
    /// a failed attempt (or all [`MAX_REBUILD_ATTEMPTS`] of them) leaves
    /// nothing further to undo — `self` is only ever written by the single
    /// assignment below, once a full replacement is already in hand.
    ///
    /// # Errors
    ///
    /// [`KeywordError::RebuildStillFull`] if every doubling attempt still
    /// overflows; otherwise whatever [`KeywordServer::attempt_rebuild`]
    /// returned on its last (non-retriable) failure. Either way, `self` is
    /// left [`KeywordError::ServerPoisoned`] for every later call — see
    /// the module docs for why no attempt here can safely roll back to a
    /// clean pre-block state.
    fn rebuild<R: CryptoRng + ?Sized>(
        &mut self,
        new_live: BTreeMap<Vec<u8>, Vec<u8>>,
        rng: &mut R,
    ) -> Result<KeywordItem<S>, KeywordError> {
        let arity = C::ARITY;
        let mut num_buckets = self.config.num_buckets;

        for _ in 0..MAX_REBUILD_ATTEMPTS {
            num_buckets = num_buckets.saturating_mul(2);
            let mut candidate_config = self.config;
            candidate_config.num_buckets = num_buckets;

            match self.attempt_rebuild::<R>(&candidate_config, &new_live, arity, rng) {
                Ok((store, (segments, publics))) => {
                    let new_version = self.version + 1;
                    self.config = candidate_config;
                    self.store = store;
                    self.segments = segments;
                    self.live = new_live;
                    self.version = new_version;
                    self.epoch += 1;
                    return Ok(KeywordItem::Rebuild {
                        version: self.version,
                        epoch: self.epoch,
                        public: KeywordPublic {
                            cuckoo: self.store.params(),
                            segments: publics,
                        },
                    });
                }
                Err(KeywordError::RebuildStillFull) => continue,
                Err(other) => {
                    self.poisoned = true;
                    return Err(other);
                }
            }
        }
        self.poisoned = true;
        Err(KeywordError::RebuildStillFull)
    }

    /// One rebuild attempt at `candidate_config`'s (already-doubled)
    /// `num_buckets`: validate, derive `pb`/`Layout`, build a fresh store,
    /// repopulate it from `new_live`, and `Setup` every segment — all in
    /// locals, so `self` is never touched regardless of outcome (see
    /// [`KeywordServer::rebuild`]'s doc comment).
    ///
    /// # Errors
    ///
    /// [`KeywordError::RebuildStillFull`] if `new_live` does not fit at
    /// this attempt's `num_buckets` (the caller decides whether to retry
    /// at the next doubling); [`KeywordError::FilterTermExceedsBudget`]/
    /// [`KeywordError::NoFeasiblePlaintextBits`]/a wrapped shape error
    /// otherwise (none of which a further doubling can fix — see
    /// `crate::config`'s module docs — so the caller poisons on these
    /// instead of retrying).
    fn attempt_rebuild<R: CryptoRng + ?Sized>(
        &self,
        candidate_config: &KeywordConfig,
        new_live: &BTreeMap<Vec<u8>, Vec<u8>>,
        arity: u32,
        rng: &mut R,
    ) -> Result<RebuiltState<C, S>, KeywordError> {
        // Documented no-op today (see crate::config's module docs: the
        // filter term does not depend on num_buckets, so this cannot newly
        // fail if the original config passed) — kept for fidelity to the
        // paper's rebuild sequencing and as a guard should the formula
        // ever change.
        candidate_config.validate(arity)?;
        let (pb, layout) = derive_pb::<S>(candidate_config, arity)?;

        let mut store = C::new_store(
            candidate_config.num_buckets,
            candidate_config.bucket_size,
            candidate_config.fingerprint_bits,
            candidate_config.value_bits,
            pb,
        )?;
        store.enable_mutation_log();
        for (key, value) in new_live {
            store.insert(key, value).map_err(|e| match e {
                CuckooError::TableFull => KeywordError::RebuildStillFull,
                other => KeywordError::from(other),
            })?;
        }
        let _ = store.drain_mutations();

        let new_version = self.version + 1;
        let segments = build_segments::<C, S, R>(
            &store,
            candidate_config,
            arity,
            layout,
            pb,
            new_version,
            rng,
        )?;
        Ok((store, segments))
    }

    /// Answer a [`KeywordQuery`]: one [`rrpir_uipir::Server::answer`] call
    /// per segment.
    ///
    /// # Errors
    ///
    /// [`KeywordError::ServerPoisoned`] if an earlier rebuild already
    /// failed unrecoverably; [`KeywordError::ArityMismatch`] if
    /// `q.queries.len()` does not equal this deployment's arity; otherwise
    /// a wrapped [`rrpir_uipir::UipirError`] from some segment's `answer`.
    pub fn answer(&self, q: &KeywordQuery) -> Result<KeywordAnswer, KeywordError> {
        self.check_poisoned()?;
        if q.queries.len() != self.segments.len() {
            return Err(KeywordError::ArityMismatch {
                expected: self.segments.len(),
                got: q.queries.len(),
            });
        }
        let mut answers = Vec::with_capacity(self.segments.len());
        for (server, query) in self.segments.iter().zip(&q.queries) {
            answers.push(server.answer(query)?);
        }
        Ok(KeywordAnswer { answers })
    }

    /// The current version (`new` is version `0`; every applied block,
    /// including an all-empty one or a rebuild, advances it by one).
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The current epoch: `0` at construction, incremented once per
    /// rebuild.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// This deployment's configuration (its `num_buckets` reflects any
    /// rebuild that has happened).
    pub fn config(&self) -> KeywordConfig {
        self.config
    }

    /// The KV-SCF's current public geometry.
    pub fn cuckoo_params(&self) -> CuckooParams {
        self.store.params()
    }

    /// Number of keys currently live.
    pub fn len(&self) -> usize {
        self.live.len()
    }

    /// Whether no key is currently live.
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }

    /// Whether an earlier rebuild failed unrecoverably — once `true`,
    /// every [`KeywordServer::apply_block`]/[`KeywordServer::answer`] call
    /// returns [`KeywordError::ServerPoisoned`] (see the module docs).
    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }
}
