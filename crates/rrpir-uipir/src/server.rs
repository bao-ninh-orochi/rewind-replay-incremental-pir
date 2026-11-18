//! [`Server`] — the server side of a UIPIR deployment (paper §4,
//! Fig. 1(b)/Fig. 3: `DBMutation`, `Answer`, server-side `Rewind`).
//!
//! # Purpose
//!
//! Holds the processed database `D` and answers queries at the current
//! version, exactly as the base scheme does. On top of that it applies
//! batches (`DBMutation`), optionally tracks a `Staleness` per pin so it
//! can run server-side `Rewind` for a client that sends its pin along
//! with the query (§4.5), and optionally maintains one always-current
//! hint (`enable_hint_service`) so clients can move their pin by
//! downloading a fresh hint instead of patching locally (§8.2).
//!
//! # Design / architecture
//!
//! By default the server keeps **no per-client state**: `pins` starts
//! empty and `service` starts `None`, matching §4.5 — "the server
//! answers every client at its current version, keeps no per-client
//! state, and learns nothing beyond the query and its timing" when
//! `Rewind` runs client-side. Both extensions are opt-in and each is
//! exactly what its feature needs: `pins` is a `BTreeMap<pin, Staleness>`
//! (one `F` per distinct pin in use — the server "learns the pin" and
//! nothing else, documented on [`Server::answer_rewound`]); `service` is
//! `Option<(PublicMatrix, Hint)>`, patched once per batch for every
//! subscriber rather than once per client.
//!
//! [`Server::apply_batch`] is `DBMutation`: it validates every operation
//! in `batch` before writing any of them (ONR-005 — an out-of-range
//! index, wrong-width value, or out-of-range cell anywhere in the batch
//! leaves `D` and the version untouched), then applies them in order
//! through `crate::transcript::NetChangeTracker`, which telescopes
//! repeated writes to one cell into a single net change — exactly the
//! paper's `DBMutation` (§4). The resulting [`crate::Transcript`] is
//! folded into every tracked pin's `Staleness` and (if enabled) patched
//! into the service hint, both using the *same* transcript the caller
//! receives.
//!
//! # Complexity
//!
//! `apply_batch`: `O(τw\log(τw))` for a batch of `τ` operations
//! (Proposition 4.6: `O(τw)` ignoring the log factor from grouping by
//! cell). `answer`: `Θ(ρω)`. `answer_rewound`: `answer` plus
//! `Θ(|supp F_pin|)` (Lemma 4.1). `grow_rows`: `Θ(new rows · ω)` to
//! zero-fill (no LWE multiply-add — Remark 5.3).
//!
//! # Related files
//!
//! - [`crate::client`] — the matching client, `Client<S>`.
//! - [`crate::rewind::rewind`] — the `Rewind` this module runs server-side.
//! - [`crate::staleness`] — the per-pin `F` this module tracks.

use crate::batch::Update;
use crate::error::UipirError;
use crate::rewind::rewind;
use crate::staleness::Staleness;
use crate::transcript::{NetChangeTracker, Transcript, TranscriptBounds, bounds_of};
use rrpir_lwe::{
    Answer, Database, Hint, LweScheme, PublicMatrix, PublicParams, Query, Setup, answer, patch_hint,
};
use std::collections::BTreeMap;

/// What `Setup` ships to every client (paper Fig. 1(b): the `hint`
/// arrow): the public deployment description and the hint. Plain public
/// fields — this is a wire bundle, not a type with its own invariants.
#[derive(Clone, Debug)]
pub struct SetupPublic<S> {
    /// The deployment's public params (config, layout, seed).
    pub params: PublicParams<S>,
    /// `H = A·D_0` — never changes at the server except inside
    /// [`Server`]'s optional hint service; a client's own copy changes
    /// only through an explicit pin move.
    pub hint: Hint,
}

/// One [`rrpir_lwe::Answer`] together with the version it was computed
/// at (paper Fig. 3: "output `ans'` and the current version `k`") — the
/// version `Rewind`/`Replay` must use to pick the matching `F`.
#[derive(Clone, Debug)]
pub struct ServerAnswer {
    /// `ans' = qu·D` (or, from [`Server::answer_rewound`], already
    /// rewound to the requested pin).
    pub answer: Answer,
    /// The server's version when this answer was computed.
    pub version: u32,
    /// `Some(pin)` if the server already ran `Rewind` to `pin`
    /// ([`Server::answer_rewound`]); `None` for a plain
    /// [`Server::answer`], which the *client* must rewind. Finishing
    /// methods check it against the method used, so rewinding twice (or
    /// not at all, or to the wrong pin) is a typed error rather than a
    /// silently wrong record: [`crate::Client::finish`]/`read_at_pin`
    /// require `None`; [`crate::Client::finish_rewound`]/
    /// `read_at_pin_rewound` require `Some(client pin)`.
    pub rewound_to: Option<u32>,
}

/// A row-capacity growth (Remark 5.3): always the **new total** row
/// count `ρ'`, never a delta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrowthEvent {
    /// The new total row count `ρ' > ρ`.
    pub rows: u32,
}

/// The server side of a UIPIR deployment, generic over the LWE scheme.
pub struct Server<S> {
    params: PublicParams<S>,
    db: Database,
    version: u32,
    /// One `Staleness` per pin a client has asked the server to track
    /// for server-side `Rewind` (§4.5). Empty by default — no per-client
    /// state unless a client opts in via [`Server::track_pin`].
    pins: BTreeMap<u32, Staleness>,
    /// The optional always-current hint service (§8.2 "download"):
    /// `Some((A, H_cur))`, patched once per batch, shared by every
    /// client that downloads it.
    service: Option<(PublicMatrix, Hint)>,
}

impl<S: LweScheme> Server<S> {
    /// Wrap a fresh [`rrpir_lwe::setup`]/[`rrpir_lwe::setup_parallel`]
    /// output as a `Server` at `version` (`0` for a brand-new database),
    /// returning the bundle to ship to every client.
    ///
    /// The setup's expanded [`PublicMatrix`] is not retained: this
    /// server needs it only if [`Server::enable_hint_service`] is later
    /// called, at which point the caller supplies (or re-expands) it
    /// explicitly.
    pub fn new(setup: Setup<S>, version: u32) -> (Self, SetupPublic<S>) {
        let Setup {
            params,
            matrix: _,
            db,
            hint,
        } = setup;
        let public = SetupPublic {
            params: params.clone(),
            hint,
        };
        let server = Self {
            params,
            db,
            version,
            pins: BTreeMap::new(),
            service: None,
        };
        (server, public)
    }

    /// The deployment's public params.
    pub fn params(&self) -> &PublicParams<S> {
        &self.params
    }

    /// The current version (`Setup` is version `0`; each applied batch,
    /// including an empty one, increments it by one).
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The current processed database `D`.
    pub fn db(&self) -> &Database {
        &self.db
    }

    fn bounds(&self) -> TranscriptBounds {
        bounds_of(&self.params)
    }

    /// `DBMutation(D, B)` (paper §4): validate the whole batch, then
    /// apply it in order, returning the canonical [`Transcript`] of net
    /// changes.
    ///
    /// Every tracked pin's `Staleness` ([`Server::track_pin`]) and the
    /// hint service ([`Server::enable_hint_service`]), if any, are
    /// updated with the same transcript before this returns, so a caller
    /// that also polls [`Server::current_hint`] never observes a hint
    /// that lags the returned transcript.
    ///
    /// # Errors
    ///
    /// [`UipirError::RecordIndexOutOfRange`] if some `op.index >= N̂`;
    /// [`UipirError::RecordValueLengthMismatch`] if some `op.value.len()
    /// != w`; [`UipirError::CellValueOutOfRange`] if some cell is `>=
    /// p`. On any error, `D` and the version are left exactly as they
    /// were (every operation is checked before any of them is applied).
    pub fn apply_batch(&mut self, batch: &[Update]) -> Result<Transcript, UipirError> {
        let layout = self.params.layout();
        let modulus = self.params.config().plaintext_modulus();

        // Pass 1: validate every operation before touching D (ONR-005:
        // atomic — a batch either applies in full or not at all).
        for op in batch {
            if op.index >= layout.num_records() {
                return Err(UipirError::RecordIndexOutOfRange {
                    index: op.index,
                    bound: layout.num_records(),
                });
            }
            if op.value.len() != layout.record_cells() as usize {
                return Err(UipirError::RecordValueLengthMismatch {
                    expected: layout.record_cells() as usize,
                    got: op.value.len(),
                });
            }
            if let Some(&value) = op.value.iter().find(|&&v| v >= modulus) {
                return Err(UipirError::CellValueOutOfRange { value, modulus });
            }
        }

        // Pass 2: apply in order, telescoping repeated writes to one
        // cell into their net change (paper §4).
        let mut tracker = NetChangeTracker::new();
        for op in batch {
            let before = self.db.record(op.index).to_vec();
            for (cell, &new_value) in op.value.iter().enumerate() {
                tracker.touch(op.index, cell as u32, before[cell], new_value);
            }
            self.db.record_mut(op.index).copy_from_slice(&op.value);
        }

        let new_version = self.version + 1;
        let trans = Transcript::from_parts(new_version, tracker.into_entries());
        let bounds = self.bounds();

        for staleness in self.pins.values_mut() {
            staleness
                .apply(&trans, &bounds)
                .expect("a transcript this server just produced is always canonical and in range");
        }
        if let Some((matrix, hint)) = self.service.as_mut() {
            // Cannot fail: every entry in `trans` names a (record, cell)
            // this same `apply_batch` call already validated against
            // `self.params`'s layout in the pass above. Using `?` here
            // would risk returning `Err` *after* `D` was already
            // mutated in place, above -- silently breaking the
            // all-or-nothing guarantee this method documents.
            patch_hint(&self.params, matrix, hint, trans.entries())
                .expect("a transcript this server just produced only names cells within this layout's bounds");
        }

        self.version = new_version;
        Ok(trans)
    }

    /// `Answer(qu, D)` (paper Fig. 3) at the current version.
    ///
    /// # Errors
    ///
    /// Propagates [`rrpir_lwe::LweError::VectorLengthMismatch`] (via
    /// [`UipirError::Lwe`]) if `q`'s length does not match this
    /// deployment's `ρ`.
    pub fn answer(&self, q: &Query) -> Result<ServerAnswer, UipirError> {
        let ans = answer(&self.db, q)?;
        Ok(ServerAnswer {
            answer: ans,
            version: self.version,
            rewound_to: None,
        })
    }

    /// Start tracking `pin` for server-side `Rewind`
    /// ([`Server::answer_rewound`]): the server begins recording an
    /// empty `Staleness` for it, folding in every later batch.
    ///
    /// # Errors
    ///
    /// [`UipirError::VersionMismatch`] if `pin != self.version()` — a
    /// pin can only start being tracked at the version it currently
    /// describes; an already-stale pin must first be brought current via
    /// transcripts before it can be tracked.
    pub fn track_pin(&mut self, pin: u32) -> Result<(), UipirError> {
        if pin != self.version {
            return Err(UipirError::VersionMismatch {
                expected: self.version,
                got: pin,
            });
        }
        self.pins.insert(pin, Staleness::new());
        Ok(())
    }

    /// Stop tracking `pin`. A no-op if it was not tracked.
    pub fn untrack_pin(&mut self, pin: u32) {
        self.pins.remove(&pin);
    }

    /// Server-side `Rewind` (§4.5): answer at the current version, then
    /// rewind to `pin` using the `Staleness` this server has tracked for
    /// it since [`Server::track_pin`]. The server thus learns `pin`
    /// (documented in the module docs) but the client still needs its
    /// own copy of `F[i]` for `Replay`, so nothing here reduces client
    /// storage — only client-side multiply-adds (§4.5).
    ///
    /// # Errors
    ///
    /// [`UipirError::PinNotTracked`] if `pin` is not currently tracked;
    /// otherwise as [`Server::answer`], or a [`rewind`] error if `q`'s
    /// length has drifted from this server's current layout (e.g. a row
    /// growth between the query being issued and answered).
    pub fn answer_rewound(&self, q: &Query, pin: u32) -> Result<ServerAnswer, UipirError> {
        let staleness = self
            .pins
            .get(&pin)
            .ok_or(UipirError::PinNotTracked { pin })?;
        let mut ans = answer(&self.db, q)?;
        let layout = self.params.layout();
        rewind(&layout, q.as_slice(), staleness, ans.as_mut_slice())?;
        Ok(ServerAnswer {
            answer: ans,
            version: self.version,
            rewound_to: Some(pin),
        })
    }

    /// Turn on the always-current hint service (§8.2 "download"): from
    /// now on, every [`Server::apply_batch`] also patches `(matrix,
    /// hint)` in step, and [`Server::current_hint`] serves the result.
    ///
    /// `matrix` must already have (at least) `self.params().layout().rows()`
    /// rows and `hint` must already equal `A·D` at the current version —
    /// typically the same `(matrix, hint)` [`rrpir_lwe::setup`] produced,
    /// or a later download itself. Not re-verified: an inconsistent pair
    /// silently serves a wrong hint to every future downloader, which is
    /// a caller bug, not a validated boundary (this method's caller is
    /// this crate's own operator code, not a network peer).
    pub fn enable_hint_service(&mut self, matrix: PublicMatrix, hint: Hint) {
        self.service = Some((matrix, hint));
    }

    /// The current-version hint and its version, if the hint service is
    /// enabled — what [`crate::client::Client::move_pin_by_download`]
    /// consumes.
    pub fn current_hint(&self) -> Option<(&Hint, u32)> {
        self.service.as_ref().map(|(_, hint)| (hint, self.version))
    }

    /// Grow the database to `rows` total rows (Remark 5.3): appends
    /// zero-filled rows (same `ℓ`, `w`), extends the service matrix if
    /// enabled (so a later patch touching a newly-available record does
    /// not panic on an unexpanded [`PublicMatrix`]), and leaves the
    /// version and every hint (service or client) unchanged — `A·D`
    /// gains only rows of zeros, which contribute nothing to `H`.
    ///
    /// # Errors
    ///
    /// [`UipirError::Lwe`] wrapping [`rrpir_lwe::LweError::RowsMustNotShrink`]
    /// if `rows` is less than the current row count.
    pub fn grow_rows(&mut self, rows: u32) -> Result<GrowthEvent, UipirError> {
        self.db.grow_rows(rows)?;
        let new_layout = *self.db.layout();
        self.params = self.params.with_layout(new_layout);
        if let Some((matrix, _)) = self.service.as_mut() {
            matrix.extend_to(&self.params);
        }
        Ok(GrowthEvent { rows })
    }
}
