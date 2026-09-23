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
//!   accessors. This is the one failure mode reachable from a malformed or
//!   out-of-order [`KeywordItem`] (this client never advances one segment's
//!   inner client without going through `TimeTravelClient::apply_transcript`
//!   for every segment, so `TtError::Desynchronized` cannot otherwise
//!   arise) — checking it first keeps a rejected `Block` from partially
//!   desynchronizing the segments (ONR-005).
//! - **`Rebuild` replaces the whole client** — `TimeTravelClient::new`
//!   pinned at the rebuild's version, one per segment — matching the paper:
//!   time travel does not reach across a rebuild, so there is nothing to
//!   carry over.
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
use rrpir_uipir::{Client, UipirError};
use segmented_cuckoo::{CuckooParams, unpack_slot_cells};
use std::collections::BTreeSet;
use std::ops::RangeInclusive;

/// The client side of a time-travel keyword PIR deployment, generic over
/// the LWE scheme `S`.
pub struct KeywordClient<S> {
    cuckoo: CuckooParams,
    segments: Vec<TimeTravelClient<Client<S>>>,
}

impl<S: LweScheme> KeywordClient<S> {
    /// Bootstrap from a fresh [`KeywordPublic`] (paper §7: every client
    /// starts with `F` empty in every segment, pinned at version `0`).
    pub fn new(public: &KeywordPublic<S>) -> Self {
        Self::from_public_at(public, 0)
    }

    fn from_public_at(public: &KeywordPublic<S>, version: u32) -> Self {
        let segments = public
            .segments
            .iter()
            .map(|sp| TimeTravelClient::new(Client::new(sp, version)))
            .collect();
        Self {
            cuckoo: public.cuckoo,
            segments,
        }
    }

    /// Fold in one [`KeywordItem`]: a `Block`'s `d` transcripts (one per
    /// segment, atomically), or a `Rebuild`'s fresh setup (replaces this
    /// client entirely, pinned at the rebuild's version — time travel does
    /// not reach across a rebuild, so nothing here carries over).
    ///
    /// # Errors
    ///
    /// [`KeywordError::ArityMismatch`] if a `Block`'s transcript count does
    /// not match this deployment's arity, or if some segment's transcript
    /// is not at that segment's expected next version (checked for every
    /// segment before any of them is touched).
    pub fn apply(&mut self, item: &KeywordItem<S>) -> Result<(), KeywordError> {
        match item {
            KeywordItem::Rebuild {
                version, public, ..
            } => {
                *self = Self::from_public_at(public, *version);
                Ok(())
            }
            KeywordItem::Block { transcripts, .. } => {
                if transcripts.len() != self.segments.len() {
                    return Err(KeywordError::ArityMismatch {
                        expected: self.segments.len(),
                        got: transcripts.len(),
                    });
                }
                for (seg, t) in self.segments.iter().zip(transcripts) {
                    let expected = seg.inner().version() + 1;
                    if t.version() != expected {
                        return Err(KeywordError::Uipir(UipirError::VersionMismatch {
                            expected,
                            got: t.version(),
                        }));
                    }
                }
                for (seg, t) in self.segments.iter_mut().zip(transcripts) {
                    seg.apply_transcript(t)
                        .expect("version pre-checked above for every segment");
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
            segments.push(seg.inner_mut().query(local, rng)?);
        }
        Ok(KeywordPending {
            fingerprint,
            segments,
        })
    }

    fn check_answer_arity(&self, a: &KeywordAnswer) -> Result<(), KeywordError> {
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
    /// [`KeywordError::ArityMismatch`] if `a.answers.len()` does not match
    /// this deployment's arity; otherwise a wrapped time-travel error from
    /// some segment.
    pub fn finish_current(
        &self,
        p: &KeywordPending,
        a: &KeywordAnswer,
    ) -> Result<KeywordValue, KeywordError> {
        self.check_answer_arity(a)?;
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
        self.check_answer_arity(a)?;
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
    /// # Errors
    ///
    /// As [`KeywordClient::finish_current`].
    pub fn history(
        &self,
        p: &KeywordPending,
        a: &KeywordAnswer,
    ) -> Result<Vec<HistoryEntry>, KeywordError> {
        self.check_answer_arity(a)?;

        let mut versions: BTreeSet<u32> = BTreeSet::new();
        for ((seg, pending), ans) in self.segments.iter().zip(&p.segments).zip(&a.answers) {
            for (v, _) in seg.history(pending, ans)? {
                versions.insert(v);
            }
        }

        let mut out = Vec::with_capacity(versions.len());
        for t in versions {
            let mut records = Vec::with_capacity(self.segments.len());
            for ((seg, pending), ans) in self.segments.iter().zip(&p.segments).zip(&a.answers) {
                records.push(seg.finish_as_of(pending, ans, t)?);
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

    /// The current tracked version (identical across every segment).
    pub fn version(&self) -> u32 {
        self.segments[0].inner().version()
    }

    /// The current pin `t̄` (identical across every segment).
    pub fn pin(&self) -> u32 {
        self.segments[0].inner().pin()
    }

    /// This deployment's KV-SCF geometry.
    pub fn cuckoo_params(&self) -> CuckooParams {
        self.cuckoo
    }
}
