//! [`Client`] — the client side of a UIPIR deployment (paper §4, Fig. 3
//! online phase; §8.2 pin moves).
//!
//! # Purpose
//!
//! Holds the hint, the public matrix, and the staleness `F`, and keeps the
//! invariant `hint = A·(D_now − F)` (N1 R1). The hint changes only by a
//! *settle* ([`Client::settle_cells`] folds chosen cells of `F` into it;
//! [`Client::move_pin_by_patch`] settles all of them) or a pin move by
//! download ([`Client::move_pin_by_download`]); no query, transcript or
//! read touches it, except that an *opt-in* storage guard
//! ([`Client::set_storage_guard`], [`crate::guard`]) settles the oldest
//! stale cells at the end of [`Client::apply_transcript`] when `|supp F|`
//! exceeds its cap.
//! [`Client::query`] draws a query (fresh or from a precomputed queue);
//! [`Client::finish`] runs `Rewind` (restricted to `cols(index)`) then
//! `Recover` then `Replay` — the online phase's client half of Fig. 3 —
//! and [`Client::apply_transcript`] is `StalenessUpdate`.
//!
//! # Design / architecture
//!
//! - **The hint is sacred.** No method except the settle and pin-move
//!   methods writes `self.hint`; [`Client::apply_transcript`] only ever
//!   touches `self.staleness` and `self.version` (and, with a storage guard
//!   set, runs the same settle code when the cap is exceeded). This is the one property
//!   the whole construction exists to provide (§4: "none of them touches
//!   the hint"). Every hint write also bumps the [`HintEpoch`].
//! - **The pin is `Option`.** While only whole-state moves have happened the
//!   hint describes one version `t̄` and [`Client::pin`] is `Some(t̄)`. A
//!   settle of a *proper subset* of `F` leaves a hint of
//!   `D̄ = D_now − F` that is no version of the database: `pin()` is `None`
//!   until a whole-state move (or a settle that empties `F`) restores one.
//!   Server-side `Rewind` needs a version the server can reconstruct, so
//!   the `*_rewound` paths refuse such a client
//!   ([`UipirError::NoSingleVersionPin`]). Time travel never uses the pin
//!   value, only `F` and the archive suffix, so it is unaffected.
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
//!   [`Client::move_pin_by_patch`] is exactly "settle every cell".
//! - **The lazy form.** [`Client::read_current_lazy`] decodes `D_now[i]`
//!   directly with the secret-side correction `(sA)·F` ([`rrpir_lwe::recover_lazy`]):
//!   no `Rewind` and no `Replay`, one multiply-add per stale cell in
//!   `cols(i)`; it needs a plain (client-rewound) answer.
//!
//! # Complexity
//!
//! `query`: `O(1)` amortised with a nonempty prepared queue, else
//! `Θ(ρn)`. `finish`/`read_at_pin`: `Θ(|supp F ∩ cols(index)|)` multiply-adds
//! plus a scan of every record of `F` (Rewind — see [`mod@crate::rewind`]'s
//! module docs) `+ Θ(nw)` (Recover) `+ Θ(w)` (Replay). `apply_transcript`:
//! `O(|trans|)`. `settle_cells`/`move_pin_by_patch`: `Θ(n)` per settled
//! cell plus `O(1)` per queued prepared pair per settled cell (§4.5/§8.2).
//! `read_current_lazy`: `Θ(n·w)` + `Θ(|supp F ∩ cols(index)|)`.
//!
//! # Related files
//!
//! - [`crate::server`] — the matching server, `Server<S>`, `ServerAnswer`.
//! - [`crate::rewind::rewind`], [`crate::replay::replay`] — the two math primitives this
//!   module composes.
//! - [`crate::staleness`] — `F`, shrunk only by a settle or a pin move.
//! - [`crate::policy`] — reads [`Client::public_staleness`] to decide
//!   when to call a pin-move method.

use crate::error::UipirError;
use crate::guard::{GuardCounts, StorageGuard};
use crate::policy::PublicStaleness;
use crate::replay::replay;
use crate::rewind::{rewind, rewind_restricted};
use crate::server::{GrowthEvent, ServerAnswer, SetupPublic};
use crate::settle::{Due, FinishCounts, Finished, SettleRule, SettleTracker, TouchModel};
use crate::staleness::{CellId, Staleness, Transition};
use crate::transcript::{Transcript, bounds_of};
use rand::CryptoRng;
use rrpir_lwe::{
    Answer, CellDelta, Hint, LweScheme, PreparedQuery, PreparedState, PublicMatrix, PublicParams,
    Query, QueryState, Seed, expand_public_matrix, expand_public_matrix_parallel, patch_hint,
    prepare as lwe_prepare, query as lwe_query, query_prepared, recover, recover_lazy,
    recover_prepared, recover_prepared_lazy, repair_prepared, repair_prepared_state,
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

/// The identity of the hint (and public parameters) a [`Client`] currently
/// holds: the deployment's matrix [`Seed`] plus a monotone `generation`
/// counter. A [`Pending`] records the epoch it was issued under and every
/// finishing method compares it to the client's current one, so a query
/// that was in flight while the client's hint or deployment was replaced
/// is rejected with [`UipirError::HintEpochChanged`] instead of decoding a
/// wrong record silently.
///
/// The `generation` increases by one on every event that rewrites the
/// hint: [`Client::settle_cells`] (when it settles anything),
/// [`Client::move_pin_by_patch`], [`Client::move_pin_by_download`] and
/// [`Client::replace`]. Row growth ([`Client::grow_rows`]) leaves the
/// hint unchanged and so leaves the epoch unchanged too. The `seed` tells
/// two *different* deployments apart even when their generations
/// coincide (e.g. two freshly built clients, both at generation `0`).
///
/// What each kind of secret needs from the epoch:
///
/// - a **`Fresh`** query's secret `s` depends only on the matrix `A`
///   (hence the seed) -- its `Recover` reads the client's *current*
///   hint, which after a pin move or a settle is still `A·(D_now − F)`
///   for the answer's version -- so it survives every same-seed hint
///   change and is rejected only when the seed differs;
/// - a **`Prepared`** query caches `c = s·H` for the hint it was drawn
///   against, so it needs the *whole* epoch to match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HintEpoch {
    seed: Seed,
    generation: u64,
}

impl HintEpoch {
    fn new(seed: Seed) -> Self {
        Self {
            seed,
            generation: 0,
        }
    }

    /// The same deployment after its hint was rewritten.
    fn bumped(self) -> Self {
        Self {
            seed: self.seed,
            // A u64 generation cannot wrap in practice (one bump per pin
            // move); wrapping keeps the arithmetic explicit and total.
            generation: self.generation.wrapping_add(1),
        }
    }

    /// The matrix seed of the deployment this epoch belongs to.
    pub fn seed(&self) -> Seed {
        self.seed
    }

    /// How many times the client's hint has been rewritten since this
    /// client object was created, counting [`Client::replace`]s.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// An issued query awaiting its answer: the (public) [`Query`] to send,
/// and the secret decode material to finish it with. No public fields —
/// the secret state must never leak, and the target index (also secret:
/// revealing it defeats the point of a PIR query) is exposed only via
/// [`Pending::index`] for the crate's own [`Client`] methods to consult.
///
/// `pin` is the client's pin *at the moment this `Pending` was issued*
/// (`None` if its hint then described no single version).
/// A precomputed (`Prepared`) pair caches decode material tied to the
/// hint that was current then (`c = s·H`); if the client moves its pin or
/// settles cells before this `Pending` is finished, that cached material no longer
/// matches `self.hint`, and finishing against the new pin would silently
/// decode garbage (a leftover `s·A·F_old` term, the same shape of
/// corruption Remark 4.2 warns about) rather than erroring. A `Fresh`
/// pair carries no hint-derived material — its `recover` call always
/// reads `self.hint` directly — so it is unaffected by a pin move.
///
/// `epoch` is the client's [`HintEpoch`] at issue time. It closes the
/// remaining gap: if the client's whole deployment was replaced
/// ([`Client::replace`], e.g. an `rrpir-iipir` rebuild resize) while this
/// `Pending` was in flight, even a `Fresh` secret was drawn against a
/// matrix the client no longer holds, and when the new deployment has the
/// same shape no length check notices -- it would decode a wrong record.
pub struct Pending {
    query: Query,
    secret: PendingSecret,
    index: u32,
    pin: Option<u32>,
    epoch: HintEpoch,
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
    /// `Some(t̄)` iff the hint is `A·D_t̄` for one version (see the module docs).
    pin: Option<u32>,
    /// The version of the last whole-state hint event (construction, pin
    /// move, settle-all): what `batches_since_pin` counts from. Public data,
    /// unaffected by a partial settle.
    anchor: u32,
    version: u32,
    staleness: Staleness,
    prepared: VecDeque<PreparedQuery>,
    epoch: HintEpoch,
    /// The per-cell settle rule's bookkeeping, if one is set. Client-local:
    /// in the restricted model it depends on queried indices.
    tracker: Option<SettleTracker>,
    /// The optional storage guard ([`StorageGuard`]) and its arrival order.
    guard: Option<GuardState>,
}

/// The storage guard's state: its parameters, a `θ = ∞` full-touch tracker
/// used only as an arrival-ordered queue of the stale cells, and what it has
/// cost so far.
struct GuardState {
    cfg: StorageGuard,
    order: SettleTracker,
    totals: GuardCounts,
}

impl GuardState {
    fn new(cfg: StorageGuard, ell: u32, f: &Staleness) -> Self {
        Self {
            cfg,
            order: SettleTracker::new(SettleRule::never(TouchModel::Full), ell, f),
            totals: GuardCounts::default(),
        }
    }

    /// Feed one `F` membership change: the guard's order is the rule's
    /// (a cell keeps its place across cancellation and re-entry; see
    /// [`SettleTracker::observe`]).
    fn observe(&mut self, cell: CellId, change: Transition) {
        self.order.observe(cell, change);
    }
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
            pin: Some(pin),
            anchor: pin,
            version: pin,
            staleness: Staleness::with_residue_classes(public.params.layout().records_per_row()),
            prepared: VecDeque::new(),
            epoch: HintEpoch::new(public.params.seed()),
            tracker: None,
            guard: None,
        }
    }

    /// Replace this client's whole deployment with `public`, pinned at
    /// `pin` -- what an `rrpir-iipir` rebuild resize does (a scheduled pin
    /// move to a freshly built deployment, §6.3). Equivalent to
    /// [`Client::new`] (same matrix expansion cost, `F ← ∅`, version =
    /// `pin`, the prepared queue dropped), except that the client's
    /// [`HintEpoch`] *continues* instead of restarting: the new epoch
    /// carries the new seed and a strictly larger generation, so every
    /// [`Pending`] issued before the replacement is rejected
    /// ([`UipirError::HintEpochChanged`]) -- even one whose old and new
    /// seeds happen to coincide.
    pub fn replace(&mut self, public: &SetupPublic<S>, pin: u32) {
        let epoch = HintEpoch {
            seed: public.params.seed(),
            generation: self.epoch.generation.wrapping_add(1),
        };
        let matrix = expand_public_matrix::<S>(&public.params);
        let rule = self.settle_rule();
        let guard = self.storage_guard();
        *self = Self::from_parts(public, matrix, pin);
        self.epoch = epoch;
        self.set_settle_rule(rule);
        self.set_storage_guard(guard);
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
    ///
    /// With a storage guard set ([`Client::set_storage_guard`]) the guard
    /// runs at the end of this call (see [`crate::guard`]); what it settled
    /// is added to [`Client::guard_totals`], or returned by
    /// [`Client::apply_transcript_counted`]. Without one nothing else happens.
    pub fn apply_transcript(&mut self, t: &Transcript) -> Result<(), UipirError> {
        self.apply_transcript_counted(t).map(|_| ())
    }

    /// [`Client::apply_transcript`], returning what the storage guard did in
    /// this call (all zero when no guard is set or it did not trigger).
    ///
    /// # Errors
    ///
    /// As [`Client::apply_transcript`]. If the guard's settle failed
    /// (unreachable: every entry in `F` was validated on arrival) the
    /// transcript stays applied and `F` is unchanged by the failed settle.
    pub fn apply_transcript_counted(&mut self, t: &Transcript) -> Result<GuardCounts, UipirError> {
        let expected = self.version + 1;
        if t.version() != expected {
            return Err(UipirError::VersionMismatch {
                expected,
                got: t.version(),
            });
        }
        let bounds = bounds_of(&self.params);
        let tracker = &mut self.tracker;
        let guard = &mut self.guard;
        if tracker.is_none() && guard.is_none() {
            self.staleness.apply(t, &bounds)?;
        } else {
            self.staleness.apply_observed(t, &bounds, |cell, change| {
                if let Some(tr) = tracker.as_mut() {
                    tr.observe(cell, change);
                }
                if let Some(g) = guard.as_mut() {
                    g.observe(cell, change);
                }
            })?;
        }
        self.version = t.version();
        self.enforce_storage_guard()
    }

    /// Opt in to (or, with `None`, out of) the storage guard
    /// ([`StorageGuard`], module [`crate::guard`]): a cap on `|supp F|`
    /// enforced at the end of every [`Client::apply_transcript`]. Cells
    /// already stale are ordered by `(record, cell)`. Setting a guard does
    /// not itself settle anything; call [`Client::enforce_storage_guard`] to
    /// enforce it now. The accumulated [`Client::guard_totals`] restart at
    /// zero. Client-local; nothing is sent.
    pub fn set_storage_guard(&mut self, guard: Option<StorageGuard>) {
        let ell = self.params.layout().records_per_row();
        self.guard = guard.map(|g| GuardState::new(g, ell, &self.staleness));
    }

    /// The storage guard in force, if any.
    pub fn storage_guard(&self) -> Option<StorageGuard> {
        self.guard.as_ref().map(|g| g.cfg)
    }

    /// Everything the storage guard has settled since it was set.
    pub fn guard_totals(&self) -> GuardCounts {
        self.guard.as_ref().map(|g| g.totals).unwrap_or_default()
    }

    /// Enforce the storage guard now: if `|supp F|` exceeds the cap, settle
    /// the oldest stale cells down to the low-water mark
    /// ([`Client::settle_cells`] semantics, including the epoch bump).
    /// Returns what this call settled; all zero without a guard or below
    /// the cap.
    ///
    /// # Errors
    ///
    /// As [`Client::settle_cells`].
    pub fn enforce_storage_guard(&mut self) -> Result<GuardCounts, UipirError> {
        let Some(g) = self.guard.as_mut() else {
            return Ok(GuardCounts::default());
        };
        let excess = g.cfg.excess(self.staleness.support());
        if excess == 0 {
            return Ok(GuardCounts::default());
        }
        let cells = g.order.pop_oldest(excess, &self.staleness);
        let (settled_cells, settle_madds) = self.settle_impl(&cells, None)?;
        let counts = GuardCounts {
            runs: 1,
            settled_cells,
            settle_madds,
        };
        if let Some(g) = self.guard.as_mut() {
            g.totals = g.totals.plus(counts);
        }
        Ok(counts)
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
                epoch: self.epoch,
            })
        } else {
            let (query, state) = lwe_query::<S, R>(&self.params, &self.matrix, index, rng)?;
            Ok(Pending {
                query,
                secret: PendingSecret::Fresh(state),
                index,
                pin: self.pin,
                epoch: self.epoch,
            })
        }
    }

    /// Reject a [`Pending`] whose secret no longer matches this client's
    /// hint or deployment (see [`HintEpoch`] for what each kind of secret
    /// needs):
    ///
    /// - a precomputed pair issued under a different pin (a pin move, or a
    ///   settle that left no single-version pin) gets the more specific
    ///   [`UipirError::PreparedQueryStale`];
    /// - any other mismatch -- a different deployment (seed), or a
    ///   precomputed pair whose hint generation changed -- is
    ///   [`UipirError::HintEpochChanged`].
    ///
    /// A `Fresh` `Pending` is *not* rejected by a same-seed pin move or
    /// settle: its `Recover` reads the current hint, which still describes
    /// `D_now − F` for the version the answer is at.
    fn check_pending(&self, p: &Pending) -> Result<(), UipirError> {
        let prepared = matches!(p.secret, PendingSecret::Prepared(_));
        if prepared && p.pin != self.pin {
            return Err(UipirError::PreparedQueryStale {
                issued_at_pin: p.pin,
                current_pin: self.pin,
            });
        }
        let stale = if prepared {
            p.epoch != self.epoch
        } else {
            p.epoch.seed != self.epoch.seed
        };
        if stale {
            return Err(UipirError::HintEpochChanged {
                issued: p.epoch,
                current: self.epoch,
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

    /// [`UipirError::RewindPlacementMismatch`] unless `a` carries exactly
    /// the rewind marker the calling method needs: `None` when the client
    /// rewinds (`server_rewound == false`), the client's own pin when the
    /// server already did.
    fn check_placement(&self, a: &ServerAnswer, server_rewound: bool) -> Result<(), UipirError> {
        let expected = if server_rewound {
            // The server rewinds to a version; a client that settled cells
            // individually has none to name (and the server cannot know
            // its `F`), so it can never decode such an answer.
            Some(self.pin.ok_or(UipirError::NoSingleVersionPin)?)
        } else {
            None
        };
        if a.rewound_to != expected {
            return Err(UipirError::RewindPlacementMismatch {
                expected,
                got: a.rewound_to,
            });
        }
        Ok(())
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
    /// [`UipirError::HintEpochChanged`] if the client's hint or deployment
    /// was replaced since `p` was issued (see [`HintEpoch`]);
    /// [`UipirError::VersionMismatch`] if `a.version != self.version()`;
    /// [`UipirError::LengthMismatch`] if `a`'s answer is not `ω` cells, or
    /// `p`'s query no longer matches this client's layout (e.g. a row
    /// growth between `query` and `finish`);
    /// [`UipirError::RewindPlacementMismatch`] if `a` was already rewound
    /// by the server (use [`Client::read_at_pin_rewound`]); otherwise any
    /// [`rrpir_lwe::recover`]/`recover_prepared` error.
    pub fn read_at_pin(&self, p: &Pending, a: &ServerAnswer) -> Result<Vec<u32>, UipirError> {
        self.check_pending(p)?;
        self.check_answer(a)?;
        self.check_placement(a, false)?;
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

    /// `Recover` alone, for an answer the *server* already rewound to this
    /// client's pin ([`crate::server::Server::answer_rewound`]): `D_{t̄}[i]`
    /// exactly as [`Client::read_at_pin`] returns it, with no client-side
    /// `Rewind` (§4.5, server-side placement). This is the as-of
    /// counterpart of [`Client::finish_rewound`]: time travel
    /// ([`crate::IndexReader::read_at_pin_rewound`]) stops here and runs its
    /// own bounded `Replay`.
    ///
    /// # Errors
    ///
    /// As [`Client::read_at_pin`], except that
    /// [`UipirError::RewindPlacementMismatch`] is raised when `a` was *not*
    /// rewound by the server to exactly this client's pin.
    pub fn read_at_pin_rewound(
        &self,
        p: &Pending,
        a: &ServerAnswer,
    ) -> Result<Vec<u32>, UipirError> {
        self.check_pending(p)?;
        self.check_answer(a)?;
        self.check_placement(a, true)?;
        self.recover_pending(p, &a.answer)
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
    /// As [`Client::read_at_pin_rewound`].
    pub fn finish_rewound(&self, p: &Pending, a: &ServerAnswer) -> Result<Vec<u32>, UipirError> {
        let v = self.read_at_pin_rewound(p, a)?;
        Ok(replay(
            &v,
            self.staleness.record(p.index),
            self.params.config().plaintext_bits(),
        ))
    }

    /// The lazy, secret-side form of the whole online decode (audit E1):
    /// `D_now[i]` straight from a plain answer, with `(sA)·F` subtracted
    /// during `Recover` instead of `Rewind` before it, and no `Replay`.
    /// Equals [`Client::finish`] (tested bit-exactly); costs one
    /// multiply-add per stale cell in `cols(index)`, the same count
    /// [`crate::rewind::rewind_restricted`] pays. Never settles and never
    /// touches `F`, the hint or any counter.
    ///
    /// # Errors
    ///
    /// As [`Client::read_at_pin`] (the answer must be one the client would
    /// rewind: `rewound_to == None`), plus [`UipirError::Lwe`] if `p`'s
    /// secret `sA` no longer matches the layout (a row growth since the
    /// query).
    pub fn read_current_lazy(&self, p: &Pending, a: &ServerAnswer) -> Result<Vec<u32>, UipirError> {
        Ok(self.read_current_lazy_counted(p, a)?.0)
    }

    /// [`Client::read_current_lazy`] that also returns the number of
    /// multiply-adds spent on the correction.
    ///
    /// # Errors
    ///
    /// As [`Client::read_current_lazy`].
    pub fn read_current_lazy_counted(
        &self,
        p: &Pending,
        a: &ServerAnswer,
    ) -> Result<(Vec<u32>, usize), UipirError> {
        self.check_pending(p)?;
        self.check_answer(a)?;
        self.check_placement(a, false)?;
        let ell = self.params.layout().records_per_row();
        let stale = self
            .staleness
            .records_with_residue(ell, p.index % ell)
            .flat_map(|(record, cells)| {
                cells.iter().map(move |&(cell, delta)| CellDelta {
                    record,
                    cell,
                    delta,
                })
            });
        Ok(match &p.secret {
            PendingSecret::Fresh(st) => {
                recover_lazy(&self.params, &self.hint, st, &a.answer, stale)?
            }
            PendingSecret::Prepared(st) => {
                recover_prepared_lazy(&self.params, st, &a.answer, stale)?
            }
        })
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

    /// Fold `deltas` into the hint and every queued prepared pair, and
    /// return the multiply-adds spent: `n` per delta for the patch plus one
    /// `O(1)` repair per (queued pair, delta). Touches neither `F`, the pin
    /// nor the epoch: the callers do, once this has succeeded.
    fn fold_into_hint(&mut self, deltas: &[CellDelta]) -> Result<usize, UipirError> {
        patch_hint(&self.params, &self.matrix, &mut self.hint, deltas)?;
        for pending in self.prepared.iter_mut() {
            repair_prepared(&self.params, pending, deltas);
        }
        let n = self.params.config().lwe_dim() as usize;
        let repairs = self.prepared.len().saturating_mul(deltas.len());
        Ok(n.saturating_mul(deltas.len()).saturating_add(repairs))
    }

    /// Settle `cells`: fold their current `F` entries into the hint
    /// (`H[:,x] ← H[:,x] + F[r,x]·A[:,r]`, [`rrpir_lwe::patch_hint`], one
    /// batched call) and remove them from `F`, so the invariant `hint =
    /// A·(D_now − F)` keeps holding (N1 R1). Every queued prepared pair is
    /// repaired ([`rrpir_lwe::repair_prepared`]). Sends no message.
    ///
    /// Cells that are not stale (never changed, already settled, repeated)
    /// are ignored. If any cell was settled the [`HintEpoch`] generation is
    /// bumped, so every in-flight *prepared* [`Pending`] is rejected
    /// ([`UipirError::PreparedQueryStale`]/[`UipirError::HintEpochChanged`])
    /// while *fresh* ones stay valid (their `Recover` reads the live hint),
    /// exactly as for a pin move. A settle that leaves `F` nonempty leaves
    /// the client with no single-version pin ([`Client::pin`] is `None`);
    /// one that empties `F` makes the hint `A·D_now`, pinned at the current
    /// version. The numeric pin of the other layers is never needed:
    /// time-travel reads use `F` and the archive suffix only.
    ///
    /// # Errors
    ///
    /// Propagates a [`rrpir_lwe::patch_hint`] error — unreachable in
    /// practice, since every entry in `F` was already bounds-checked against
    /// this same layout when it was accumulated; `F` is restored if it
    /// happens.
    ///
    /// # Returns
    ///
    /// The multiply-adds spent: `n` per settled cell plus one repair per
    /// (queued prepared pair, settled cell).
    pub fn settle_cells(&mut self, cells: &[CellId]) -> Result<usize, UipirError> {
        Ok(self.settle_impl(cells, None)?.1)
    }

    /// [`Client::settle_cells`], additionally keeping `in_hand` (the query
    /// being finished) valid: a precomputed one has its `c` repaired and
    /// both kinds adopt the new epoch and pin. Returns `(cells settled,
    /// multiply-adds)`; the latter counts the in-hand repair too.
    fn settle_impl(
        &mut self,
        cells: &[CellId],
        in_hand: Option<&mut Pending>,
    ) -> Result<(usize, usize), UipirError> {
        let deltas = self.staleness.settle(cells);
        if deltas.is_empty() {
            // Nothing in `F` to fold in; a named cell that was tracked while
            // cancelled is settled for free (its count ends, as in the model).
            self.forget_cells(cells);
            return Ok((0, 0));
        }
        let mut spent = match self.fold_into_hint(&deltas) {
            Ok(spent) => spent,
            Err(e) => {
                self.staleness.reinsert(&deltas);
                self.resync_tracker();
                return Err(e);
            }
        };
        self.forget_cells(cells);
        self.epoch = self.epoch.bumped();
        if self.staleness.is_empty() {
            self.pin = Some(self.version);
            self.anchor = self.version;
        } else {
            self.pin = None;
        }
        if let Some(p) = in_hand {
            if let PendingSecret::Prepared(state) = &mut p.secret {
                repair_prepared_state(&self.params, state, &deltas);
                spent = spent.saturating_add(deltas.len());
            }
            p.epoch = self.epoch;
            p.pin = self.pin;
        }
        Ok((deltas.len(), spent))
    }

    /// The named cells were settled: end their counts (and their places in
    /// the guard's order). A named cell that was cancelled, hence not in `F`
    /// and not folded into the hint, ends its count too.
    fn forget_cells(&mut self, cells: &[CellId]) {
        for &cell in cells {
            if let Some(tracker) = self.tracker.as_mut() {
                tracker.forget(cell);
            }
            if let Some(g) = self.guard.as_mut() {
                g.order.forget(cell);
            }
        }
    }

    /// `F` was cleared by a whole-state move: forget every tracked cell.
    fn clear_trackers(&mut self) {
        if let Some(tracker) = self.tracker.as_mut() {
            tracker.clear();
        }
        if let Some(g) = self.guard.as_mut() {
            g.order.clear();
        }
    }

    /// Rebuild the rule's bookkeeping from `F` (counts restart at zero):
    /// only after a failed settle, which cannot happen for entries this
    /// client validated itself.
    fn resync_tracker(&mut self) {
        let ell = self.params.layout().records_per_row();
        if let Some(g) = self.guard.as_mut() {
            g.order = SettleTracker::new(SettleRule::never(TouchModel::Full), ell, &self.staleness);
        }
        if let Some(tracker) = &self.tracker {
            let rule = tracker.rule();
            self.tracker = Some(SettleTracker::new(
                rule,
                self.params.layout().records_per_row(),
                &self.staleness,
            ));
        }
    }

    /// Opt in to (or, with `None`, out of) the per-cell break-even rule
    /// `BE(θ)` ([`SettleRule`]), applied by [`Client::finish_counted`].
    /// Cells that are already stale start counting from now (a cell that
    /// has cancelled before the rule is set is not known to it). The rule is
    /// client-local state; nothing about it is sent, and
    /// [`Client::public_staleness`] (all a [`crate::PinPolicy`] sees) does
    /// not depend on it. Existing [`crate::PinPolicy`] types keep working
    /// unchanged next to it.
    pub fn set_settle_rule(&mut self, rule: Option<SettleRule>) {
        self.tracker = rule.map(|r| {
            SettleTracker::new(r, self.params.layout().records_per_row(), &self.staleness)
        });
    }

    /// The per-cell rule in force, if any.
    pub fn settle_rule(&self) -> Option<SettleRule> {
        self.tracker.as_ref().map(SettleTracker::rule)
    }

    /// The full online decode with the per-cell rule applied and exact op
    /// counts: for the cells this query would touch for the `θ`-th time
    /// (counted in the stale-until-settled model of [`crate::settle`]: a
    /// cell whose `F` entry cancelled is still counted), those nonzero in
    /// `F` are settled first and those back at zero are *retired* for free
    /// ([`FinishCounts::retired_cells`]; nothing to patch, the hint is
    /// untouched). A settle is [`Client::settle_cells`] semantics, including the
    /// epoch bump, so every *other* in-flight precomputed query is
    /// rejected, and the repair of `p` itself if it is a precomputed one),
    /// then `Rewind` ([`TouchModel::Full`] runs the full
    /// [`crate::rewind::rewind`], [`TouchModel::Restricted`], and the
    /// no-rule default, the restricted one), `Recover`, `Replay`, and
    /// finally count the touch. Equals [`Client::finish`] in its output.
    /// With no rule set nothing is settled and only the restricted
    /// `rewind_madds` is reported.
    ///
    /// `p` is updated in place when a settle happens (it adopts the new
    /// hint epoch) so it stays finishable; it is not otherwise changed.
    ///
    /// # Errors
    ///
    /// As [`Client::finish`]; every check runs before anything is settled,
    /// so an error leaves the client unchanged.
    pub fn finish_counted(
        &mut self,
        p: &mut Pending,
        a: &ServerAnswer,
    ) -> Result<Finished, UipirError> {
        self.check_pending(p)?;
        self.check_answer(a)?;
        self.check_placement(a, false)?;
        let layout = self.params.layout();
        let rows = layout.rows() as usize;
        if p.query.as_slice().len() != rows {
            return Err(UipirError::LengthMismatch {
                what: "query",
                expected: rows,
                got: p.query.as_slice().len(),
            });
        }

        let due = match self.tracker.as_mut() {
            Some(tracker) => tracker.due(p.index, &self.staleness),
            None => Due::default(),
        };
        let retired_cells = due.retired;
        let (settled_cells, settle_madds) = self.settle_impl(&due.settle, Some(p))?;

        let mut ans = a.answer.clone();
        let full = matches!(
            self.tracker.as_ref().map(|t| t.rule().touch),
            Some(TouchModel::Full)
        );
        let rewind_madds = if full {
            rewind(
                &layout,
                p.query.as_slice(),
                &self.staleness,
                ans.as_mut_slice(),
            )?
        } else {
            rewind_restricted(
                &layout,
                p.query.as_slice(),
                &self.staleness,
                ans.as_mut_slice(),
                p.index,
            )?
        };
        let v = self.recover_pending(p, &ans)?;
        let record = replay(
            &v,
            self.staleness.record(p.index),
            self.params.config().plaintext_bits(),
        );
        if let Some(tracker) = self.tracker.as_mut() {
            tracker.touch(p.index);
        }
        Ok(Finished {
            record,
            counts: FinishCounts {
                rewind_madds,
                settled_cells,
                retired_cells,
                settle_madds,
            },
        })
    }

    /// Move the pin to the current version by patching the hint locally
    /// (§8.2): settle *every* cell of `F` ([`Client::settle_cells`] on all of
    /// it, `H ← H + A·F`, [`rrpir_lwe::patch_hint`], Eq. 2), repair every
    /// queued prepared pair ([`rrpir_lwe::repair_prepared`]), then
    /// `F ← ∅`, `t̄ ← version`. Always bumps the epoch, even with `F = ∅`.
    /// Sends no message. The result equals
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
        let spent = self.fold_into_hint(&deltas)?;
        self.staleness.clear();
        self.clear_trackers();
        self.pin = Some(self.version);
        self.anchor = self.version;
        self.epoch = self.epoch.bumped();
        Ok(spent)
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
        self.clear_trackers();
        self.hint = hint;
        self.pin = Some(version);
        self.anchor = version;
        self.epoch = self.epoch.bumped();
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

    /// The current pin `t̄` — the version the client's hint describes —
    /// or `None` if it describes no single version because cells were
    /// settled individually ([`Client::settle_cells`]) and some are still
    /// stale. Restored by [`Client::move_pin_by_patch`],
    /// [`Client::move_pin_by_download`], or a settle that empties `F`.
    pub fn pin(&self) -> Option<u32> {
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
    /// allowed to see: `|supp F|`, `n`, and batches since the last
    /// whole-state hint event (construction, pin move, or a settle that
    /// emptied `F`) — never a per-record count, which would leak which
    /// record a query touched, nor anything about which cells a rule
    /// settled.
    pub fn public_staleness(&self) -> PublicStaleness {
        PublicStaleness {
            support: self.staleness.support(),
            lwe_dim: self.params.config().lwe_dim(),
            batches_since_pin: self.version.saturating_sub(self.anchor),
        }
    }

    /// The identity of the hint this client currently holds; changes on
    /// every hint write (a settle that settled something, a pin move) and
    /// every [`Client::replace`], never otherwise.
    pub fn hint_epoch(&self) -> HintEpoch {
        self.epoch
    }

    /// The deployment's public params.
    pub fn params(&self) -> &PublicParams<S> {
        &self.params
    }

    /// The client's current hint, `A·(D_now − F)` (changes only via a settle
    /// or a pin move).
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
        assert_eq!(client.pin(), Some(0));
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

    /// A second deployment with the same layout and contents as
    /// [`deploy`] but a different seed.
    fn deploy_other_seed() -> (Server<Frodo>, SetupPublic<Frodo>) {
        let layout = Layout::new(4, 2, 1).unwrap();
        let config = LweConfig::new(32, 8).unwrap();
        let db = Database::from_records(layout, &[1, 2, 3, 4, 5, 6, 7, 8], 8).unwrap();
        let setup = setup::<Frodo>(config, db, [10u8; 32]).unwrap();
        Server::new(setup, 0)
    }

    fn is_epoch_error<T: std::fmt::Debug>(r: Result<T, UipirError>) -> bool {
        matches!(r, Err(UipirError::HintEpochChanged { .. }))
    }

    /// Audit C1 5(a): replacing the deployment under an in-flight query
    /// must be an error in every finishing path, for both secret kinds,
    /// even though the new deployment has identical lengths.
    #[test]
    fn replace_rejects_queries_in_flight_in_every_finish_path() {
        for prepared in [false, true] {
            let (_server, public) = deploy();
            let (server_b, public_b) = deploy_other_seed();
            let mut client = Client::<Frodo>::new(&public, 0);
            let mut rng = ChaCha20Rng::from_seed([3u8; 32]);
            if prepared {
                client.prepare(1, &mut rng);
            }
            let pending = client.query(1, &mut rng).unwrap();
            let before = client.hint_epoch();

            client.replace(&public_b, 0);
            assert_ne!(client.hint_epoch(), before);
            assert!(client.hint_epoch().generation() > before.generation());
            assert_eq!(client.hint_epoch().seed(), [10u8; 32]);

            let ans = server_b.answer(pending.query()).unwrap();
            assert!(
                is_epoch_error(client.read_at_pin(&pending, &ans)),
                "prepared={prepared}"
            );
            assert!(
                is_epoch_error(client.finish(&pending, &ans)),
                "prepared={prepared}"
            );
            assert!(
                is_epoch_error(client.finish_rewound(&pending, &ans)),
                "prepared={prepared}"
            );

            // A query drawn after the replacement works.
            let pending = client.query(1, &mut rng).unwrap();
            let ans = server_b.answer(pending.query()).unwrap();
            assert_eq!(client.finish(&pending, &ans).unwrap(), vec![3, 4]);
        }
    }

    /// Even when the replacement deployment has the *same seed* (so the
    /// seed identity cannot tell them apart), a precomputed query is
    /// rejected by the generation counter: its cached `c = s·H` belongs
    /// to the old hint.
    #[test]
    fn replace_with_the_same_seed_still_rejects_a_prepared_query() {
        let (_server, public) = deploy();
        let mut client = Client::<Frodo>::new(&public, 0);
        let mut rng = ChaCha20Rng::from_seed([4u8; 32]);
        client.prepare(1, &mut rng);
        let pending = client.query(1, &mut rng).unwrap();
        client.replace(&public, 0);
        let (server, _) = deploy();
        let ans = server.answer(pending.query()).unwrap();
        assert!(is_epoch_error(client.finish(&pending, &ans)));
    }

    /// A pin move rewrites the hint, so the epoch changes; a `Fresh`
    /// query still decodes across it (same seed: its secret depends only
    /// on `A`), a `Prepared` one does not.
    #[test]
    fn pin_moves_bump_the_epoch_but_only_prepared_queries_care() {
        let (mut server, public) = deploy();
        let mut client = Client::<Frodo>::new(&public, 0);
        let mut rng = ChaCha20Rng::from_seed([5u8; 32]);
        let g0 = client.hint_epoch().generation();
        let pending = client.query(1, &mut rng).unwrap();
        let t = server
            .apply_batch(&[Update {
                index: 1,
                value: vec![30, 40],
            }])
            .unwrap();
        client.apply_transcript(&t).unwrap();
        assert_eq!(
            client.hint_epoch().generation(),
            g0,
            "a transcript never touches the hint, so never the epoch"
        );
        client.move_pin_by_patch().unwrap();
        assert_eq!(client.hint_epoch().generation(), g0 + 1);
        let ans = server.answer(pending.query()).unwrap();
        assert_eq!(client.finish(&pending, &ans).unwrap(), vec![30, 40]);
    }

    /// Pure row growth leaves the hint, and so the epoch, unchanged. A
    /// query issued before the growth has the old length `ρ`; the
    /// client-side `Rewind` path rejects it with a typed length error (it
    /// is never decoded silently).
    #[test]
    fn row_growth_keeps_the_epoch_and_length_checks_reject_old_queries() {
        let (mut server, public) = deploy();
        let mut client = Client::<Frodo>::new(&public, 0);
        let mut rng = ChaCha20Rng::from_seed([6u8; 32]);
        let pending = client.query(1, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let before = client.hint_epoch();
        let event = server.grow_rows(6).unwrap();
        client.grow_rows(&event).unwrap();
        assert_eq!(client.hint_epoch(), before);
        assert!(matches!(
            client.finish(&pending, &ans),
            Err(UipirError::LengthMismatch { what: "query", .. })
        ));
    }

    /// The server-rewound path never runs a client-side `Rewind`, so it has
    /// no query-length check to trip over a row growth -- and none is
    /// needed: the answer was computed from the old database (whose extra
    /// rows are zeros in the new one), the hint is unchanged by the growth,
    /// and a record's column does not depend on the row count, so the
    /// decode is still exact. Pinned here so the two paths' different
    /// behaviour across a growth is a documented decision, not an accident.
    #[test]
    fn server_rewound_answer_still_decodes_across_row_growth() {
        let (mut server, public) = deploy();
        let mut client = Client::<Frodo>::new(&public, 0);
        let mut rng = ChaCha20Rng::from_seed([7u8; 32]);
        server.track_pin(0).unwrap();
        let pending = client.query(1, &mut rng).unwrap();
        let ans = server.answer_rewound(pending.query(), 0).unwrap();
        let event = server.grow_rows(6).unwrap();
        client.grow_rows(&event).unwrap();
        assert_eq!(client.finish_rewound(&pending, &ans).unwrap(), vec![3, 4]);
    }
}
