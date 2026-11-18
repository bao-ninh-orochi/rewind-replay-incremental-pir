//! [`KeywordClient`] — the client side of a time-travel keyword PIR
//! deployment (paper §7): `d` [`TimeTravelClient`]s sharing one KV-SCF
//! geometry, one version counter, and one pin.
//!
//! # Purpose
//!
//! A keyword query for key `x` is `d` index queries, one per segment, at
//! `x`'s candidate bucket there ([`KeywordClient::query`]); recovery scans
//! the `d·z` recovered slots for `x`'s fingerprint
//! ([`KeywordClient::finish_current`]/[`KeywordClient::finish_as_of`]), and
//! history is the union of the `d` candidate buckets' change versions
//! ([`KeywordClient::history`]).
//!
//! # Design / architecture
//!
//! - **No `C: IndexScheme` type parameter.** Everything this client needs
//!   from the KV-SCF geometry — candidate buckets, slot layout, fingerprint
//!   unpacking — is available from the plain [`CuckooParams`] value alone
//!   (see `crate::wire`'s module docs); only [`crate::server::KeywordServer`]
//!   needs the concrete scheme type, to hold a live store.
//! - **`apply`'s `Block` case pre-checks every segment's expected next
//!   version before applying any of them**, using only read-only
//!   accessors — a cheap, atomic rejection for the common
//!   out-of-order/duplicate case. That check alone does not prove
//!   `TimeTravelClient::apply_transcript` will succeed, though: a
//!   version-correct transcript can still be rejected deeper down (e.g. a
//!   staleness/running-sum overflow), so the loop that actually applies
//!   transcripts propagates that error instead of assuming it cannot
//!   happen. If it happens after one or more *other* segments in the same
//!   call already advanced, this client is marked
//!   [`KeywordClient::is_desynchronized`] and refuses every further call
//!   except a `Rebuild` (the only item that replaces it outright, so it is
//!   the sole way back).
//! - **A `KeywordPending` never outlives a rebuild.** The client tracks the
//!   rebuild `epoch` ([`KeywordItem::Rebuild`] carries it), stamps it into
//!   every [`KeywordPending`], and every finishing method rejects a
//!   mismatch ([`KeywordError::StaleKeywordQuery`]) before touching a
//!   segment: the pending's bucket choice and fingerprint come from the old
//!   KV-SCF geometry. (Each segment's own hint-epoch check additionally
//!   rejects a pending from a different deployment, but cannot see this
//!   one-level-up staleness when a rebuild reuses seeds and shape.)
//! - **`Rebuild` replaces the whole client** — `TimeTravelClient::new`
//!   pinned at the rebuild's version, one per segment — matching the paper:
//!   time travel does not reach across a rebuild, so there is nothing to
//!   carry over. This also clears any prior desynchronization.
//! - **`history` calls each segment's own `history` exactly once.** That
//!   method already does one `Rewind`+`Recover` internally and returns a
//!   step function (this record's value at its own floor and at every
//!   later version where one of its cells changed, constant in between —
//!   see `rrpir_timetravel::TimeTravelClient::history`'s doc comment); this
//!   method looks up each segment's value at every version in the union by
//!   binary-searching that step function, never by re-querying a segment
//!   per version (which would repeat the expensive part once per version
//!   instead of once per segment).
//!
//! # Related files
//!
//! - [`crate::server::KeywordServer`] — the matching server.
//! - [`crate::wire`] — the types this module consumes/produces.

use crate::error::KeywordError;
use crate::wire::{
    HistoryEntry, KeywordAnswer, KeywordItem, KeywordPending, KeywordPublic, KeywordValue,
};
use rand::CryptoRng;
use rrpir_lwe::LweScheme;
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{CellId, Client, Staleness, UipirError};
use segmented_cuckoo::{CuckooParams, unpack_slot_cells};
use std::collections::BTreeSet;
use std::ops::RangeInclusive;

/// The client side of a time-travel keyword PIR deployment, generic over
/// the LWE scheme `S`.
pub struct KeywordClient<S> {
    cuckoo: CuckooParams,
    segments: Vec<TimeTravelClient<Client<S>>>,
    /// The rebuild epoch: `0` at [`KeywordClient::new`], the epoch of the
    /// last applied [`KeywordItem::Rebuild`] afterward. Stamped into every
    /// [`KeywordPending`] and checked by every finishing method.
    epoch: u32,
    /// Set if a `Block`'s transcript was rejected after one or more other
    /// segments in the same call already advanced (see the module docs).
    desynchronized: bool,
}

impl<S: LweScheme> KeywordClient<S> {
    /// Bootstrap from a fresh [`KeywordPublic`] (paper §7: every client
    /// starts with `F` empty in every segment, pinned at version `0`).
    pub fn new(public: &KeywordPublic<S>) -> Self {
        Self::from_public_at(public, 0, 0)
    }

    fn from_public_at(public: &KeywordPublic<S>, version: u32, epoch: u32) -> Self {
        let segments = public
            .segments
            .iter()
            .map(|sp| TimeTravelClient::new(Client::new(sp, version)))
            .collect();
        Self {
            cuckoo: public.cuckoo,
            segments,
            epoch,
            desynchronized: false,
        }
    }

    /// [`KeywordError::ClientDesynchronized`] if a prior `Block` left this
    /// client's segments unable to be trusted to share one version;
    /// `Ok(())` otherwise.
    fn check_desynchronized(&self) -> Result<(), KeywordError> {
        if self.desynchronized {
            return Err(KeywordError::ClientDesynchronized);
        }
        Ok(())
    }

    /// Whether a prior `Block` left this client's segments desynchronized
    /// (see the module docs). The only way forward from `true` is a fresh
    /// [`KeywordItem::Rebuild`], which replaces this client outright.
    pub fn is_desynchronized(&self) -> bool {
        self.desynchronized
    }

    /// Fold in one [`KeywordItem`]: a `Block`'s `d` transcripts (one per
    /// segment), or a `Rebuild`'s fresh setup (replaces this client
    /// entirely, pinned at the rebuild's version — time travel does not
    /// reach across a rebuild, so nothing here carries over, and any prior
    /// desynchronization is cleared).
    ///
    /// # Errors
    ///
    /// [`KeywordError::ClientDesynchronized`] for a `Block` if this client
    /// is already desynchronized (a `Rebuild` is always accepted, even
    /// then — it is the recovery path);
    /// [`KeywordError::ArityMismatch`] if a `Block`'s transcript count does
    /// not match this deployment's arity; a wrapped
    /// [`rrpir_uipir::UipirError`] if some segment's transcript is not at
    /// its expected next version (checked for every segment before any of
    /// them is touched); otherwise a wrapped time-travel error from
    /// whichever segment rejected its transcript for some other reason
    /// (e.g. a staleness/running-sum overflow) — reaching this leaves the
    /// client desynchronized (see the module docs).
    pub fn apply(&mut self, item: &KeywordItem<S>) -> Result<(), KeywordError> {
        match item {
            KeywordItem::Rebuild {
                version,
                epoch,
                public,
            } => {
                *self = Self::from_public_at(public, *version, *epoch);
                Ok(())
            }
            KeywordItem::Block { transcripts, .. } => {
                self.check_desynchronized()?;
                if transcripts.len() != self.segments.len() {
                    return Err(KeywordError::ArityMismatch {
                        expected: self.segments.len(),
                        got: transcripts.len(),
                    });
                }
                // Cheap, read-only, atomic rejection for the common
                // out-of-order/duplicate case, before touching anything.
                for (seg, t) in self.segments.iter().zip(transcripts) {
                    let expected = seg.inner().version() + 1;
                    if t.version() != expected {
                        return Err(KeywordError::Uipir(UipirError::VersionMismatch {
                            expected,
                            got: t.version(),
                        }));
                    }
                }
                // Apply for real. The version check above does not prove
                // this cannot fail (e.g. a staleness/running-sum overflow
                // is a distinct, deeper check) -- if it fails here, any
                // earlier segment in this same loop has already advanced,
                // so this client can no longer be trusted and is marked
                // desynchronized rather than silently left half-applied.
                for (seg, t) in self.segments.iter_mut().zip(transcripts) {
                    if let Err(e) = seg.apply_transcript(t) {
                        self.desynchronized = true;
                        return Err(e.into());
                    }
                }
                Ok(())
            }
        }
    }

    /// Draw a keyword query for `key`: one index query per segment, at
    /// `key`'s candidate bucket there.
    ///
    /// # Errors
    ///
    /// [`KeywordError::ArityMismatch`] if this client's segment count does
    /// not match its own `cuckoo` geometry's arity — unreachable for a
    /// `KeywordPublic` this crate's own `KeywordServer` produced, but
    /// `candidate_buckets` returns a fixed 4-slot array regardless of `d`,
    /// so this is checked before indexing into it rather than trusting a
    /// `KeywordPublic` a caller assembled some other way (ONR-005).
    /// Otherwise propagates a segment's [`rrpir_uipir::Client::query`]
    /// error (unreachable in practice: a candidate bucket's local index is
    /// always `< segment_size` by the KV-SCF's own construction).
    pub fn query<R: CryptoRng + ?Sized>(
        &mut self,
        key: &[u8],
        rng: &mut R,
    ) -> Result<KeywordPending, KeywordError> {
        self.check_desynchronized()?;
        let arity = self.cuckoo.arity();
        if self.segments.len() != arity {
            return Err(KeywordError::ArityMismatch {
                expected: arity,
                got: self.segments.len(),
            });
        }
        let (fingerprint, indices) = self.cuckoo.candidate_buckets(key);
        let segment_size = self.cuckoo.segment_size();
        let mut segments = Vec::with_capacity(self.segments.len());
        for (sigma, seg) in self.segments.iter_mut().enumerate() {
            let local = indices[sigma] % segment_size;
            segments.push(seg.query(local, rng)?);
        }
        Ok(KeywordPending {
            fingerprint,
            segments,
            epoch: self.epoch,
        })
    }

    /// The shared precondition for every finishing method below:
    /// desynchronization first (cheapest, and the caller should rejoin
    /// rather than trust anything else this client reports), then the
    /// pending's rebuild epoch, then arity.
    fn check_answer_arity(
        &self,
        p: &KeywordPending,
        a: &KeywordAnswer,
    ) -> Result<(), KeywordError> {
        self.check_desynchronized()?;
        if p.epoch != self.epoch {
            return Err(KeywordError::StaleKeywordQuery {
                issued_epoch: p.epoch,
                current_epoch: self.epoch,
            });
        }
        if a.answers.len() != self.segments.len() {
            return Err(KeywordError::ArityMismatch {
                expected: self.segments.len(),
                got: a.answers.len(),
            });
        }
        Ok(())
    }

    /// `key`'s value at the current version, or `None` (`⊥`) if absent.
    ///
    /// # Errors
    ///
    /// [`KeywordError::ClientDesynchronized`] if this client's segments no
    /// longer share one version (see the module docs — rejoin from a fresh
    /// [`KeywordItem::Rebuild`]); [`KeywordError::ArityMismatch`] if
    /// `a.answers.len()` does not match this deployment's arity; otherwise
    /// a wrapped time-travel error from some segment.
    pub fn finish_current(
        &self,
        p: &KeywordPending,
        a: &KeywordAnswer,
    ) -> Result<KeywordValue, KeywordError> {
        self.check_answer_arity(p, a)?;
        let mut records = Vec::with_capacity(self.segments.len());
        for ((seg, pending), ans) in self.segments.iter().zip(&p.segments).zip(&a.answers) {
            records.push(seg.finish_current(pending, ans)?);
        }
        Ok(self.scan(p.fingerprint, &records))
    }

    /// `key`'s value at version `t` (any version in
    /// [`KeywordClient::reach`]), or `None` (`⊥`) if absent there.
    ///
    /// # Errors
    ///
    /// As [`KeywordClient::finish_current`], plus a wrapped
    /// `TtError::VersionOutOfReach` if `t` is outside
    /// [`KeywordClient::reach`].
    pub fn finish_as_of(
        &self,
        p: &KeywordPending,
        a: &KeywordAnswer,
        t: u32,
    ) -> Result<KeywordValue, KeywordError> {
        self.check_answer_arity(p, a)?;
        let mut records = Vec::with_capacity(self.segments.len());
        for ((seg, pending), ans) in self.segments.iter().zip(&p.segments).zip(&a.answers) {
            records.push(seg.finish_as_of(pending, ans, t)?);
        }
        Ok(self.scan(p.fingerprint, &records))
    }

    /// `key`'s whole retained history from one query (paper §7: "one
    /// keyword query yields the key's retained history since the
    /// rebuild"): the union of every segment's own change versions
    /// (including the floor of [`KeywordClient::reach`]), each paired with
    /// `key`'s value at that version.
    ///
    /// # Complexity
    ///
    /// One `Rewind`+`Recover` per segment (`d` total, each segment's own
    /// [`rrpir_timetravel::TimeTravelClient::history`] call), plus `O(W log
    /// h)` cheap, LWE-free lookups for `W` = the size of the version union
    /// and `h` = the largest per-segment history length — never `O(W)`
    /// `Recover`s. This matches Theorem 6.1's remark that one query yields
    /// a record's whole retained history: the version `t` only ever
    /// selects *which* already-recovered step to report, the same way
    /// [`KeywordClient::finish_as_of`] never re-sends the query.
    ///
    /// # Errors
    ///
    /// As [`KeywordClient::finish_current`].
    pub fn history(
        &self,
        p: &KeywordPending,
        a: &KeywordAnswer,
    ) -> Result<Vec<HistoryEntry>, KeywordError> {
        self.check_answer_arity(p, a)?;

        // One `history()` call per segment: each already does exactly one
        // Rewind+Recover internally and returns a step function (sorted,
        // starting at the shared floor -- see the module docs). No further
        // per-segment Recover happens below; every other version's value
        // is read off these same steps.
        let mut per_segment: Vec<Vec<(u32, Vec<u32>)>> = Vec::with_capacity(self.segments.len());
        let mut versions: BTreeSet<u32> = BTreeSet::new();
        for ((seg, pending), ans) in self.segments.iter().zip(&p.segments).zip(&a.answers) {
            let steps = seg.history(pending, ans)?;
            versions.extend(steps.iter().map(|&(v, _)| v));
            per_segment.push(steps);
        }

        let mut out = Vec::with_capacity(versions.len());
        for t in versions {
            let mut records = Vec::with_capacity(per_segment.len());
            for steps in &per_segment {
                // The value in effect at `t`: the latest step at or before
                // it. `idx > 0` always, because every segment's steps
                // start at the shared floor and `t` is itself drawn from
                // the union of all segments' own (>= floor) versions.
                let idx = steps.partition_point(|&(v, _)| v <= t);
                debug_assert!(idx > 0, "t must be >= every segment's floor");
                records.push(steps[idx - 1].1.clone());
            }
            out.push((t, self.scan(p.fingerprint, &records)));
        }
        Ok(out)
    }

    /// Scan `records` (one recovered bucket per segment, `w` cells each)
    /// for `fingerprint`, checking every one of the `z` slots in each
    /// bucket. Returns the first match's value, or `None` if `fingerprint`
    /// is in none of the `d*z` slots.
    fn scan(&self, fingerprint: u64, records: &[Vec<u32>]) -> Option<Vec<u8>> {
        let z = self.cuckoo.bucket_size;
        let cps = self.cuckoo.cells_per_slot();
        for record in records {
            for slot in 0..z {
                let start = (slot * cps) as usize;
                let end = start + cps as usize;
                let (fp, value) = unpack_slot_cells(&self.cuckoo, &record[start..end]);
                if fp == fingerprint {
                    return Some(value);
                }
            }
        }
        None
    }

    /// The versions this client can currently answer an as-of query for
    /// (identical across every segment by construction).
    pub fn reach(&self) -> RangeInclusive<u32> {
        self.segments[0].reach()
    }

    /// The rebuild epoch this client is at: `0` until a
    /// [`KeywordItem::Rebuild`] is applied, then that item's `epoch`.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// The current tracked version (identical across every segment).
    pub fn version(&self) -> u32 {
        self.segments[0].inner().version()
    }

    /// The current pin `t̄`: `Some(t̄)` while every segment's hint describes
    /// the same single version (always, unless cells were settled
    /// individually with [`KeywordClient::settle_cells`] and some are still
    /// stale), else `None`.
    pub fn pin(&self) -> Option<u32> {
        let first = self.segments[0].inner().pin()?;
        self.segments
            .iter()
            .all(|s| s.inner().pin() == Some(first))
            .then_some(first)
    }

    /// Settle the named stale cells of segment `segment` into its hint
    /// ([`TimeTravelClient::settle_cells`]); returns the multiply-adds
    /// spent. Cells are named in the segment's own index space
    /// `(bucket, κ)`. Every reading method keeps decoding exactly: as-of
    /// reads use each segment's `F` and the archive suffix, never a pin.
    /// Sends nothing; segments may be settled independently.
    ///
    /// # Errors
    ///
    /// [`KeywordError::ClientDesynchronized`] as for every call;
    /// [`KeywordError::SegmentOutOfRange`] if `segment >= d`; otherwise a
    /// wrapped time-travel/UIPIR error.
    pub fn settle_cells(
        &mut self,
        segment: usize,
        cells: &[CellId],
    ) -> Result<usize, KeywordError> {
        self.check_desynchronized()?;
        let arity = self.segments.len();
        let seg = self
            .segments
            .get_mut(segment)
            .ok_or(KeywordError::SegmentOutOfRange { segment, arity })?;
        Ok(seg.settle_cells(cells)?)
    }

    /// Segment `segment`'s live staleness `F` (what its next settle
    /// chooses from).
    ///
    /// # Errors
    ///
    /// [`KeywordError::SegmentOutOfRange`] if `segment >= d`.
    pub fn segment_staleness(&self, segment: usize) -> Result<&Staleness, KeywordError> {
        let arity = self.segments.len();
        self.segments
            .get(segment)
            .map(|s| s.inner().staleness())
            .ok_or(KeywordError::SegmentOutOfRange { segment, arity })
    }

    /// This deployment's KV-SCF geometry.
    pub fn cuckoo_params(&self) -> CuckooParams {
        self.cuckoo
    }
}
