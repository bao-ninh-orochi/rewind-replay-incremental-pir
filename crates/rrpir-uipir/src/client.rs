//! [`Client`] — the client side of a UIPIR deployment (paper §4, Fig. 3
//! online phase; §8.2 pin moves).
//!
//! # Purpose
//!
//! Holds the hint, the public matrix, and the staleness `F` since the
//! client's pin, and never changes the hint except through an explicit
//! pin move ([`Client::move_pin_by_patch`]/[`Client::move_pin_by_download`]).
//! [`Client::query`] draws a query (fresh or from a precomputed queue);
//! [`Client::finish`] runs `Rewind` (restricted to `cols(index)`) then
//! `Recover` then `Replay` — the online phase's client half of Fig. 3 —
//! and [`Client::apply_transcript`] is `StalenessUpdate`.
//!
//! # Design / architecture
//!
//! - **The hint is sacred.** No method except the two pin-move methods
//!   writes `self.hint`; [`Client::apply_transcript`] only ever touches
//!   `self.staleness` and `self.version`. This is the one property the
//!   whole construction exists to provide (§4: "none of them touches the
//!   hint").
//! - **Client-side `Rewind` is always restricted.** [`Client::finish`]/
//!   [`Client::read_at_pin`] use [`crate::rewind::rewind_restricted`], not
//!   [`crate::rewind::rewind`]: `Recover` only ever reads `cols(index)`,
//!   so the client — unlike [`crate::server::Server::answer_rewound`],
//!   which does not yet know which columns a *different* client's
//!   `Recover` will read — can skip every entry of `F` outside them
//!   (§4, "a client that runs `Rewind` itself may skip the entries of
//!   `F` outside those columns").
//! - **Precomputation is a plain FIFO queue.** [`Pending`] hides which
//!   path (`QueryState` or `PreparedState`) produced it; `Client::finish`
//!   dispatches on it internally, so the caller never has to know whether
//!   a given query was precomputed.
//! - **A pin move never expands `F`'s meaning, only resets it.** Both
//!   [`Client::move_pin_by_patch`] and [`Client::move_pin_by_download`]
//!   move the pin to the client's *current* tracked version (`self.version`,
//!   which staleness has already been folded up to) and clear `F` — the
//!   new pin describes the database exactly, by construction.
//!
//! # Complexity
//!
//! `query`: `O(1)` amortised with a nonempty prepared queue, else
//! `Θ(ρn)`. `finish`/`read_at_pin`: `Θ(|supp F ∩ cols(index)|)` multiply-adds
//! plus a scan of every record of `F` (Rewind — see [`mod@crate::rewind`]'s
//! module docs) `+ Θ(nw)` (Recover) `+ Θ(w)` (Replay). `apply_transcript`:
//! `O(|trans|)`. `move_pin_by_patch`: `Θ(n·|supp F|)` plus `O(1)` per
//! queued prepared pair per changed cell (§4.5/§8.2).
//!
//! # Related files
//!
//! - [`crate::server`] — the matching server, `Server<S>`, `ServerAnswer`.
//! - [`crate::rewind::rewind`], [`crate::replay::replay`] — the two math primitives this
//!   module composes.
//! - [`crate::staleness`] — `F`, reset only by a pin move.
//! - [`crate::policy`] — reads [`Client::public_staleness`] to decide
//!   when to call a pin-move method.

use crate::error::UipirError;
use crate::policy::PublicStaleness;
use crate::replay::replay;
use crate::rewind::rewind_restricted;
use crate::server::{GrowthEvent, ServerAnswer, SetupPublic};
use crate::staleness::Staleness;
use crate::transcript::{Transcript, bounds_of};
use rand::CryptoRng;
use rrpir_lwe::{
    Answer, Hint, LweScheme, PreparedQuery, PreparedState, PublicMatrix, PublicParams, Query,
    QueryState, expand_public_matrix, expand_public_matrix_parallel, patch_hint,
    prepare as lwe_prepare, query as lwe_query, query_prepared, recover, recover_prepared,
    repair_prepared,
};
use std::collections::VecDeque;

/// The secret state behind a [`Pending`] query: which path produced it.
/// Never exposed — only [`Client`] itself dispatches on it.
enum PendingSecret {
    /// Drawn on the fly by [`rrpir_lwe::query`].
    Fresh(QueryState),
    /// Drawn from the precomputed queue by [`rrpir_lwe::query_prepared`].
    Prepared(PreparedState),
}

/// An issued query awaiting its answer: the (public) [`Query`] to send,
/// and the secret decode material to finish it with. No public fields —
/// the secret state must never leak, and the target index (also secret:
/// revealing it defeats the point of a PIR query) is exposed only via
/// [`Pending::index`] for the crate's own [`Client`] methods to consult.
///
/// `pin` is the client's pin *at the moment this `Pending` was issued*.
/// A precomputed (`Prepared`) pair caches decode material tied to the
/// hint that was current then (`c = s·H`); if the client moves its pin
/// before this `Pending` is finished, that cached material no longer
/// matches `self.hint`, and finishing against the new pin would silently
/// decode garbage (a leftover `s·A·F_old` term, the same shape of
/// corruption Remark 4.2 warns about) rather than erroring. A `Fresh`
/// pair carries no hint-derived material — its `recover` call always
/// reads `self.hint` directly — so it is unaffected by a pin move and
/// `pin` is not checked for it.
pub struct Pending {
    query: Query,
    secret: PendingSecret,
    index: u32,
    pin: u32,
}

impl Pending {
    /// The query to send to the server.
    pub fn query(&self) -> &Query {
        &self.query
    }

    /// The record index this query targets.
    pub fn index(&self) -> u32 {
        self.index
    }
}

/// The client side of a UIPIR deployment, generic over the LWE scheme.
pub struct Client<S> {
    params: PublicParams<S>,
    matrix: PublicMatrix,
    hint: Hint,
    pin: u32,
    version: u32,
    staleness: Staleness,
    prepared: VecDeque<PreparedQuery>,
}

impl<S: LweScheme> Client<S> {
    /// Bootstrap from a [`SetupPublic`] bundle, pinned at `pin` (the
    /// version `public.hint` describes — ordinarily `0`, a fresh
    /// `Setup`). `F` starts empty (paper §4: "The client starts with `F`
    /// empty").
    pub fn new(public: &SetupPublic<S>, pin: u32) -> Self {
        let matrix = expand_public_matrix::<S>(&public.params);
        Self::from_parts(public, matrix, pin)
    }

    /// Multi-threaded twin of [`Client::new`] — identical resulting
    /// client (only the public-matrix expansion runs across cores).
    /// Bench preambles only; never a measured path.
    pub fn new_parallel(public: &SetupPublic<S>, pin: u32) -> Self {
        let matrix = expand_public_matrix_parallel::<S>(&public.params);
        Self::from_parts(public, matrix, pin)
    }

    fn from_parts(public: &SetupPublic<S>, matrix: PublicMatrix, pin: u32) -> Self {
        Self {
            params: public.params.clone(),
            matrix,
            hint: public.hint.clone(),
            pin,
            version: pin,
            staleness: Staleness::new(),
            prepared: VecDeque::new(),
        }
    }

    /// `StalenessUpdate(F, trans)` (paper §4): fold `t`'s entries into
    /// `F`.
    ///
    /// # Errors
    ///
    /// [`UipirError::VersionMismatch`] if `t`'s version is not exactly
    /// one past the client's current version — transcripts must be
    /// applied in order, one version at a time; otherwise any
    /// [`Staleness::apply`] error. On error, `F` and the version are
    /// left unchanged.
    pub fn apply_transcript(&mut self, t: &Transcript) -> Result<(), UipirError> {
        let expected = self.version + 1;
        if t.version() != expected {
            return Err(UipirError::VersionMismatch {
                expected,
                got: t.version(),
            });
        }
        let bounds = bounds_of(&self.params);
        self.staleness.apply(t, &bounds)?;
        self.version = t.version();
        Ok(())
    }

    /// `Query(i)` (paper Fig. 3): draw a query for record `index`, from
    /// the precomputed queue if nonempty, else freshly. Never touches
    /// the database or `F` (§3.1: "Query never sees the database").
    ///
    /// # Errors
    ///
    /// [`UipirError::RecordIndexOutOfRange`] if `index >= N̂`. Checked
    /// before consuming a queued prepared pair, so an invalid index
    /// never wastes one.
    pub fn query<R: CryptoRng + ?Sized>(
        &mut self,
        index: u32,
        rng: &mut R,
    ) -> Result<Pending, UipirError> {
        let num_records = self.params.layout().num_records();
        if index >= num_records {
            return Err(UipirError::RecordIndexOutOfRange {
                index,
                bound: num_records,
            });
        }
        if let Some(prepared) = self.prepared.pop_front() {
            let (query, state) = query_prepared::<S>(&self.params, prepared, index)?;
            Ok(Pending {
                query,
                secret: PendingSecret::Prepared(state),
                index,
                pin: self.pin,
            })
        } else {
            let (query, state) = lwe_query::<S, R>(&self.params, &self.matrix, index, rng)?;
            Ok(Pending {
                query,
                secret: PendingSecret::Fresh(state),
                index,
                pin: self.pin,
            })
        }
    }

    /// Reject a [`Pending`] built from a precomputed pair whose cached
    /// decode material was computed against a hint this client no longer
    /// holds (a pin move happened while it was in flight). A `Fresh`
    /// `Pending` is never rejected here — see [`Pending`]'s doc comment.
    fn check_prepared_freshness(&self, p: &Pending) -> Result<(), UipirError> {
        if matches!(p.secret, PendingSecret::Prepared(_)) && p.pin != self.pin {
            return Err(UipirError::PreparedQueryStale {
                issued_at_pin: p.pin,
                current_pin: self.pin,
            });
        }
        Ok(())
    }

    /// Check an answer's version and length before it is used by
    /// [`Client::read_at_pin`]/[`Client::finish_rewound`] — the
    /// untrusted-input boundary a `ServerAnswer` crosses (its fields are
    /// public, so a caller can hand in one from the wrong deployment or
    /// version).
    fn check_answer(&self, a: &ServerAnswer) -> Result<(), UipirError> {
        if a.version != self.version {
            return Err(UipirError::VersionMismatch {
                expected: self.version,
                got: a.version,
            });
        }
        let expected = self.params.layout().cols() as usize;
        let got = a.answer.as_slice().len();
        if got != expected {
            return Err(UipirError::LengthMismatch {
                what: "answer",
                expected,
                got,
            });
        }
        Ok(())
    }

    fn recover_pending(&self, p: &Pending, ans: &Answer) -> Result<Vec<u32>, UipirError> {
        match &p.secret {
            PendingSecret::Fresh(st) => Ok(recover(&self.params, &self.hint, st, ans)?),
            PendingSecret::Prepared(st) => Ok(recover_prepared(&self.params, st, ans)?),
        }
    }

    /// `Rewind` (restricted to `cols(index)`) `+ Recover`: `D_{t̄}[i]`,
    /// the record as of the pin — the intermediate value Fig. 3(a)
    /// labels "records: `D_{t̄}[i]`". Time travel ([`crate::IndexReader`])
    /// stops here and runs its own bounded `Replay` instead of
    /// [`Client::finish`]'s unconditional one.
    ///
    /// # Errors
    ///
    /// [`UipirError::PreparedQueryStale`] if `p` is a precomputed pair
    /// issued before the client's most recent pin move (see [`Pending`]);
    /// [`UipirError::VersionMismatch`] if `a.version != self.version()`;
    /// [`UipirError::LengthMismatch`] if `a`'s answer is not `ω` cells, or
    /// `p`'s query no longer matches this client's layout (e.g. a row
    /// growth between `query` and `finish`); otherwise any
    /// [`rrpir_lwe::recover`]/`recover_prepared` error.
    pub fn read_at_pin(&self, p: &Pending, a: &ServerAnswer) -> Result<Vec<u32>, UipirError> {
        self.check_prepared_freshness(p)?;
        self.check_answer(a)?;
        let mut ans = a.answer.clone();
        let layout = self.params.layout();
        rewind_restricted(
            &layout,
            p.query.as_slice(),
            &self.staleness,
            ans.as_mut_slice(),
            p.index,
        )?;
        self.recover_pending(p, &ans)
    }

    /// The full online phase, client-side `Rewind`: `Rewind + Recover +
    /// Replay = D_cur[i]` (paper Fig. 3/Theorem 4.4).
    ///
    /// # Errors
    ///
    /// As [`Client::read_at_pin`].
    pub fn finish(&self, p: &Pending, a: &ServerAnswer) -> Result<Vec<u32>, UipirError> {
        let v = self.read_at_pin(p, a)?;
        Ok(replay(
            &v,
            self.staleness.record(p.index),
            self.params.config().plaintext_bits(),
        ))
    }

    /// Like [`Client::finish`], but for an answer the server already
    /// rewound ([`crate::server::Server::answer_rewound`]): `Recover +
    /// Replay` only, no client-side `Rewind` (§4.5, server-side
    /// placement).
    ///
    /// # Errors
    ///
    /// As [`Client::read_at_pin`].
    pub fn finish_rewound(&self, p: &Pending, a: &ServerAnswer) -> Result<Vec<u32>, UipirError> {
        self.check_prepared_freshness(p)?;
        self.check_answer(a)?;
        let v = self.recover_pending(p, &a.answer)?;
        Ok(replay(
            &v,
            self.staleness.record(p.index),
            self.params.config().plaintext_bits(),
        ))
    }

    /// Queue `count` precomputed query slots (FrodoPIR Fig. 1
    /// amortisation, [`rrpir_lwe::prepare`]). Consumed FIFO by
    /// [`Client::query`].
    pub fn prepare<R: CryptoRng + ?Sized>(&mut self, count: usize, rng: &mut R) {
        for _ in 0..count {
            self.prepared.push_back(lwe_prepare::<S, R>(
                &self.params,
                &self.matrix,
                &self.hint,
                rng,
            ));
        }
    }

    /// Move the pin to the current version by patching the hint locally
    /// (§8.2): `H ← H + A·F` ([`rrpir_lwe::patch_hint`], Eq. 2), repair
    /// every queued prepared pair ([`rrpir_lwe::repair_prepared`]), then
    /// `F ← ∅`, `t̄ ← version`. Sends no message. The result equals
    /// [`rrpir_lwe::compute_hint`] on the current database with the same
    /// seed, bit for bit (tested by `pin_moves.rs`).
    ///
    /// # Errors
    ///
    /// Propagates a [`rrpir_lwe::patch_hint`] error — unreachable in
    /// practice, since every entry in `F` was already bounds-checked
    /// against this same layout when it was accumulated.
    ///
    /// # Returns
    ///
    /// The number of multiply-adds spent: `n·|supp F|` for the patch
    /// (§4.5) plus one `O(1)` repair per `(queued prepared pair, changed
    /// cell)` pair.
    pub fn move_pin_by_patch(&mut self) -> Result<usize, UipirError> {
        let deltas = self.staleness.to_cell_deltas();
        let support = deltas.len();
        patch_hint(&self.params, &self.matrix, &mut self.hint, &deltas)?;
        for pending in self.prepared.iter_mut() {
            repair_prepared(&self.params, pending, &deltas);
        }
        let repairs = self.prepared.len() * deltas.len();
        self.staleness.clear();
        self.pin = self.version;
        let n = self.params.config().lwe_dim() as usize;
        Ok(n * support + repairs)
    }

    /// Move the pin to `version` by adopting a freshly downloaded hint
    /// (§8.2 "download") — e.g. from
    /// [`crate::server::Server::current_hint`]. Discards every queued
    /// prepared pair: their cached `c = s·H` is computed against the
    /// *old* hint and recomputing it costs `n·ω` each, the same as a
    /// fresh [`Client::prepare`] call.
    ///
    /// # Errors
    ///
    /// [`UipirError::VersionMismatch`] if `version != self.version()` —
    /// a downloaded hint can only be adopted at the version the client
    /// has already caught up to via transcripts; catch up first if it is
    /// ahead.
    pub fn move_pin_by_download(&mut self, hint: Hint, version: u32) -> Result<(), UipirError> {
        if version != self.version {
            return Err(UipirError::VersionMismatch {
                expected: self.version,
                got: version,
            });
        }
        self.hint = hint;
        self.pin = version;
        self.staleness.clear();
        self.prepared.clear();
        Ok(())
    }

    /// Extend to `e.rows` total rows (Remark 5.3): extends the public
    /// matrix from the seed (prefix-stable — no earlier row is
    /// recomputed) and updates the layout. `H`, `F`, and the pin are
    /// unchanged (`A·D` gained only zero rows). Discards any queued
    /// prepared pair: its cached `b0`/`error` are sized to the old row
    /// count and `rrpir-lwe` exposes no way to extend them, so a query
    /// into a newly available record could index past their end;
    /// discarding is exactly as costly as a pin move by download and
    /// only affects queries not yet drawn.
    ///
    /// # Errors
    ///
    /// [`UipirError::Lwe`] wrapping [`rrpir_lwe::LweError::RowsMustNotShrink`]
    /// if `e.rows` is less than the current row count.
    pub fn grow_rows(&mut self, e: &GrowthEvent) -> Result<(), UipirError> {
        let current_rows = self.params.layout().rows();
        if e.rows < current_rows {
            return Err(UipirError::Lwe(rrpir_lwe::LweError::RowsMustNotShrink {
                current: current_rows,
                requested: e.rows,
            }));
        }
        let new_layout = self.params.layout().with_rows(e.rows)?;
        self.params = self.params.with_layout(new_layout);
        self.matrix.extend_to(&self.params);
        self.prepared.clear();
        Ok(())
    }

    /// The current pin `t̄` — the version the client's hint describes.
    pub fn pin(&self) -> u32 {
        self.pin
    }

    /// The current tracked version (the highest version whose transcript
    /// has been folded into `F` via [`Client::apply_transcript`]).
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The client's live staleness `F`.
    pub fn staleness(&self) -> &Staleness {
        &self.staleness
    }

    /// The public view of staleness a [`crate::policy::PinPolicy`] is
    /// allowed to see: `|supp F|`, `n`, and batches since the pin — never
    /// a per-record count, which would leak which record a query
    /// touched.
    pub fn public_staleness(&self) -> PublicStaleness {
        PublicStaleness {
            support: self.staleness.support(),
            lwe_dim: self.params.config().lwe_dim(),
            batches_since_pin: self.version - self.pin,
        }
    }

    /// The deployment's public params.
    pub fn params(&self) -> &PublicParams<S> {
        &self.params
    }

    /// The client's current hint (changes only via a pin move).
    pub fn hint(&self) -> &Hint {
        &self.hint
    }

    /// Number of precomputed query slots still queued.
    pub fn prepared_len(&self) -> usize {
        self.prepared.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::Update;
    use crate::server::Server;
    use rand::SeedableRng;
    use rand_chacha::ChaCha20Rng;
    use rrpir_lwe::{Database, Frodo, Layout, LweConfig, setup};

    fn deploy() -> (Server<Frodo>, SetupPublic<Frodo>) {
        let layout = Layout::new(4, 2, 1).unwrap();
        let config = LweConfig::new(32, 8).unwrap();
        let db = Database::from_records(layout, &[1, 2, 3, 4, 5, 6, 7, 8], 8).unwrap();
        let setup = setup::<Frodo>(config, db, [9u8; 32]).unwrap();
        Server::new(setup, 0)
    }

    #[test]
    fn new_client_starts_at_pin_with_empty_staleness() {
        let (_server, public) = deploy();
        let client = Client::<Frodo>::new(&public, 0);
        assert_eq!(client.pin(), 0);
        assert_eq!(client.version(), 0);
        assert!(client.staleness().is_empty());
        assert_eq!(client.prepared_len(), 0);
    }

    #[test]
    fn apply_transcript_rejects_wrong_version() {
        let (mut server, public) = deploy();
        let mut client = Client::<Frodo>::new(&public, 0);
        let t2 = {
            server
                .apply_batch(&[Update {
                    index: 0,
                    value: vec![9, 9],
                }])
                .unwrap();
            server
                .apply_batch(&[Update {
                    index: 1,
                    value: vec![1, 1],
                }])
                .unwrap()
        };
        // t2's version is 2, but the client is still at version 0.
        assert_eq!(
            client.apply_transcript(&t2),
            Err(UipirError::VersionMismatch {
                expected: 1,
                got: 2
            })
        );
        assert_eq!(client.version(), 0, "version unchanged on error");
    }

    #[test]
    fn query_rejects_out_of_range_index() {
        let (_server, public) = deploy();
        let mut client = Client::<Frodo>::new(&public, 0);
        let mut rng = ChaCha20Rng::from_seed([1u8; 32]);
        assert!(matches!(
            client.query(4, &mut rng),
            Err(UipirError::RecordIndexOutOfRange { index: 4, bound: 4 })
        ));
    }

    #[test]
    fn end_to_end_query_without_mutation() {
        let (server, public) = deploy();
        let mut client = Client::<Frodo>::new(&public, 0);
        let mut rng = ChaCha20Rng::from_seed([2u8; 32]);
        let pending = client.query(1, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let record = client.finish(&pending, &ans).unwrap();
        assert_eq!(record, vec![3, 4]);
    }
}
