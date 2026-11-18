//! [`TimeTravelClient`] — the as-of query (paper §6.1, Fig. 5), history,
//! retention, and joining/moved-pin support, generic over any
//! [`IndexReader`] (Theorem 6.1).
//!
//! # Purpose
//!
//! Wraps an updatable-or-incremental index PIR client `C` with a
//! client-side [`ArchiveIndex`], so that after an *ordinary* query (Fig.
//! 5, steps 1-3 — unchanged, and run entirely through `C`) the client can
//! finish it at any retained version instead of only `cur`
//! ([`TimeTravelClient::finish_as_of`]), or read the record's whole
//! retained history from that one query
//! ([`TimeTravelClient::history`]). The target version never appears
//! anywhere upstream of these two methods: [`IndexReader::read_at_pin`]
//! (which the query path runs) has no version parameter at all, so
//! nothing the client sends before the server has answered can depend on
//! `t` (paper §3.3/§6: "the target version `t` never reaches the
//! server").
//!
//! # Design / architecture
//!
//! - **Generic over `C: IndexReader`, never specialised.** This is what
//!   makes Theorem 6.1 — "the construction of §4, or the IIPIR of §5 over
//!   it" — apply uniformly: `rrpir-uipir::Client<S>` implements
//!   [`IndexReader`] today, and any future incremental-index-PIR client
//!   over §5 that implements it will too, with no change here; every
//!   method in this module is written only against that trait.
//! - **As-of Replay without a stored `P(t̄)`.** The paper's Eq. (4) gives
//!   `F_{t1→t2}[i] = P(t2) − P(t1)` for two archive-relative versions;
//!   taking `t1 = t̄` would need a value the index stores *for the pin*.
//!   Instead this crate computes `F_{t̄→t}[i] = F_{t̄→k}[i] − (P(k) −
//!   P(t))`, where `F_{t̄→k}` is `inner`'s own live
//!   [`rrpir_uipir::Staleness`] (already needed for an ordinary query)
//!   and `P(k) − P(t)` is [`ArchiveIndex::suffix`]. The two are equal
//!   whenever the index happens to reach back to `t̄` (by Eq. (4) applied
//!   twice and telescoped), but the right-hand side needs no assumption
//!   about where `t̄` sits relative to the archive's floor at all — the
//!   live `F` already carries everything from `t̄` to `k`, so the archive
//!   only ever has to reach `t`, never `t̄`. This is what makes retention
//!   (§6.3) independent of the pin, and correct across every pin move: a
//!   moved pin only changes what `read_at_pin`/`staleness` return, never
//!   how this crate's internal combining step (`value_at`) uses them.
//! - **`inner`/`index` always advance together.** [`TimeTravelClient::new`]
//!   and [`TimeTravelClient::join`] both start them at the same version,
//!   and [`TimeTravelClient::apply_transcript`] is the *only* place
//!   either one changes after that, so `index.latest() == inner.version()`
//!   is an invariant good for the whole struct's lifetime. That method is
//!   two-phase (validate against the index's bound, let `inner` validate
//!   and apply against its own, then commit the index), so a transcript one
//!   side rejects leaves both sides untouched; there is no `.expect` on
//!   caller-supplied data.
//! - **`join` bypasses `inner` entirely for validation.** A newly joining
//!   client cannot yet trust anything decoded through its own (freshly
//!   downloaded) hint, so the archive slice is checked against `inner`'s
//!   *declared shape* (`num_records`/`record_cells`/`plaintext_bits`)
//!   rather than by asking `inner` to decode anything.
//!
//! # Complexity
//!
//! `apply_transcript`: whatever `C::apply_transcript` costs, plus
//! `O(|t|)` for the index. `finish_as_of`/`finish_current`: `C`'s
//! `read_at_pin` cost plus `O(w log h)` (one [`ArchiveIndex::suffix`]
//! call). `history`: the same, plus `O(m log h)` for `m` retained change
//! versions. `join`: `O(|archive|)`.
//!
//! # Related files
//!
//! - [`crate::index::ArchiveIndex`] — the running-sum structure this
//!   wraps.
//! - `rrpir_uipir::IndexReader` — the generic surface `C` must implement.

use crate::error::TtError;
use crate::index::ArchiveIndex;
use rand::CryptoRng;
use rrpir_lwe::Hint;
use rrpir_uipir::{
    CellId, IndexClient, IndexReader, ServerAnswer, Transcript, TranscriptBounds, UipirError,
};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;

/// Where an answer's `Rewind` was run: by the client (a plain
/// `Server::answer`) or already by the server (`Server::answer_rewound`).
#[derive(Clone, Copy)]
enum Rewind {
    Client,
    Server,
}

/// A time-travel index PIR client (paper §6): pairs any updatable- or
/// incremental-index-PIR client `C` (via [`IndexReader`]) with a
/// client-side [`ArchiveIndex`], and answers as-of queries, history, and
/// retention on top of it.
pub struct TimeTravelClient<C> {
    inner: C,
    index: ArchiveIndex,
}

impl<C: IndexReader> TimeTravelClient<C> {
    /// Wrap `inner` as of its current version, with an archive index
    /// reaching back only that far (paper §6, Theorem 6.1 — pinned at `0`
    /// for a brand-new `inner`).
    pub fn new(inner: C) -> Self {
        let base = inner.version();
        Self {
            index: ArchiveIndex::new(base),
            inner,
        }
    }

    /// Join at `base` (paper §6.3, "joining client"): `inner` is a fresh
    /// client already caught up to its current version, and `archive` is
    /// the server's transcripts for `base+1 ..= inner.version()`, in
    /// order (typically [`crate::VersionArchive::since`]`(base)`).
    /// Ingested into the index only — `inner`'s own hint is assumed to
    /// already reflect them, giving reach `[base, inner.version()]`.
    ///
    /// Validates every transcript in `archive` itself, against `inner`'s
    /// declared shape, independently of whatever `inner` would decode
    /// (see the module docs).
    ///
    /// # Errors
    ///
    /// Any [`ArchiveIndex::ingest`] error (a malformed transcript, or one
    /// out of order within `archive`); [`TtError::JoinIncomplete`] if
    /// `archive`, ingested from `base`, does not reach exactly
    /// `inner.version()` (too few transcripts or too many).
    pub fn join(inner: C, base: u32, archive: &[Transcript]) -> Result<Self, TtError> {
        let bounds = TranscriptBounds {
            num_records: inner.num_records(),
            record_cells: inner.record_cells(),
            plaintext_bits: inner.plaintext_bits(),
        };
        let mut index = ArchiveIndex::new(base);
        for t in archive {
            index.ingest(t, &bounds)?;
        }
        let target = inner.version();
        if index.latest() != target {
            return Err(TtError::JoinIncomplete {
                base,
                reached: index.latest(),
                target,
            });
        }
        Ok(Self { inner, index })
    }

    fn bounds(&self) -> TranscriptBounds {
        TranscriptBounds {
            num_records: self.inner.num_records(),
            record_cells: self.inner.record_cells(),
            plaintext_bits: self.inner.plaintext_bits(),
        }
    }

    /// `StalenessUpdate`, extended: fold `t` into both `inner` and the
    /// archive index, keeping them in lockstep so
    /// [`TimeTravelClient::reach`] always extends together with `inner`'s
    /// version.
    ///
    /// Two-phase, so a rejection from *either* side leaves *both*
    /// untouched: (1) check `inner` and the index are in lockstep;
    /// (2) [`ArchiveIndex::prepare`] validates `t` against the index's
    /// bound (running sums relative to the archive base) without writing;
    /// (3) `inner`'s own [`IndexReader::apply_transcript`] validates `t`
    /// against *its* bound (sums relative to the pin) and, being atomic,
    /// writes only on success; (4) only then [`ArchiveIndex::commit`] the
    /// already-validated plan. The two bounds differ after a pin move (`F`
    /// restarts from zero, the index's sums do not), so a canonical
    /// transcript can satisfy one and not the other; checking only one
    /// before mutating is what used to panic here.
    ///
    /// # Errors
    ///
    /// [`TtError::Desynchronized`] if `index.latest() != inner.version()`
    /// — checked first, before either side is touched; only reachable
    /// through an [`IndexClient`] that breaks its contract (see
    /// [`TtError::Desynchronized`]). Otherwise any
    /// [`ArchiveIndex::prepare`] error
    /// ([`TtError::RunningSumOutOfRange`], [`TtError::VersionMismatch`],
    /// a malformed transcript), or any error `inner`'s own
    /// [`IndexReader::apply_transcript`] returns. On every error neither
    /// `inner` nor the index has changed.
    pub fn apply_transcript(&mut self, t: &Transcript) -> Result<(), TtError> {
        self.check_in_step()?;
        let bounds = self.bounds();
        let plan = self.index.prepare(t, &bounds)?;
        self.inner.apply_transcript(t)?;
        // `plan` was prepared from this very index state and nothing has
        // touched the index since, so this cannot be refused.
        self.index.commit(plan)
    }

    /// [`TtError::Desynchronized`] unless `index.latest() == inner.version()`
    /// -- the invariant every method below relies on.
    fn check_in_step(&self) -> Result<(), TtError> {
        let index_latest = self.index.latest();
        let inner_version = self.inner.version();
        if index_latest != inner_version {
            return Err(TtError::Desynchronized {
                index_latest,
                inner_version,
            });
        }
        Ok(())
    }

    /// The wrapped index-PIR client.
    pub fn inner(&self) -> &C {
        &self.inner
    }

    /// The versions this client can currently answer an as-of query for:
    /// the archive index's floor through its latest ingested version (which
    /// equals `inner`'s version; see the lockstep invariant).
    pub fn reach(&self) -> RangeInclusive<u32> {
        self.index.base()..=self.index.latest()
    }

    /// The first half of every finishing method: `Rewind + Recover` to the
    /// pin, with the `Rewind` run where `placement` says it was.
    fn read_pin(
        &self,
        p: &C::Pending,
        a: &ServerAnswer,
        placement: Rewind,
    ) -> Result<(u32, Vec<u32>), TtError> {
        self.check_in_step()?;
        Ok(match placement {
            Rewind::Client => self.inner.read_at_pin(p, a)?,
            Rewind::Server => self.inner.read_at_pin_rewound(p, a)?,
        })
    }

    fn finish_as_of_with(
        &self,
        p: &C::Pending,
        a: &ServerAnswer,
        t: u32,
        placement: Rewind,
    ) -> Result<C::Record, TtError> {
        let (record, v) = self.read_pin(p, a, placement)?;
        let out = self.value_at(record, t, &v)?;
        Ok(self.inner.decode(out))
    }

    fn history_with(
        &self,
        p: &C::Pending,
        a: &ServerAnswer,
        placement: Rewind,
    ) -> Result<Vec<(u32, C::Record)>, TtError> {
        let (record, v) = self.read_pin(p, a, placement)?;
        let floor = self.index.base();
        let mut versions: Vec<u32> = self
            .index
            .change_versions(record)
            .into_iter()
            .filter(|&ver| ver > floor)
            .collect();
        versions.sort_unstable();
        versions.dedup();

        let mut out = Vec::with_capacity(versions.len() + 1);
        let at_floor = self.value_at(record, floor, &v)?;
        out.push((floor, self.inner.decode(at_floor)));
        for ver in versions {
            let value = self.value_at(record, ver, &v)?;
            out.push((ver, self.inner.decode(value)));
        }
        Ok(out)
    }

    /// `D_cur[i]` for the record `p`/`a` were queried and answered for —
    /// equivalent to `finish_as_of(p, a, inner.version())`, provided so a
    /// caller driving only the [`IndexReader`] surface never needs a
    /// second, concrete-typed "finish" path for the non-as-of case.
    ///
    /// `a` must be a plain answer the *client* still rewinds
    /// ([`rrpir_uipir::Server::answer`]); for one the server already
    /// rewound use [`TimeTravelClient::finish_current_rewound`].
    ///
    /// # Errors
    ///
    /// Any [`IndexReader::read_at_pin`] error.
    pub fn finish_current(&self, p: &C::Pending, a: &ServerAnswer) -> Result<C::Record, TtError> {
        self.finish_as_of(p, a, self.inner.version())
    }

    /// The as-of query (paper Fig. 5): `D_t[i]` for the record `p`/`a`
    /// were queried and answered for, at any retained version `t`
    /// ([`TimeTravelClient::reach`]), before or after `inner`'s pin. `t`
    /// is a parameter only of this step — steps 1-3 (`p`, `a`) were
    /// already fixed before `t` is ever named, so nothing sent to (or
    /// received from) the server can depend on it.
    ///
    /// `a` must be a plain answer the *client* still rewinds; for one the
    /// server already rewound use [`TimeTravelClient::finish_as_of_rewound`]
    /// (passing the wrong kind is a typed error, never a wrong value).
    ///
    /// # Errors
    ///
    /// Any [`IndexReader::read_at_pin`] error, or
    /// [`TtError::VersionOutOfReach`] if `t` is outside
    /// [`TimeTravelClient::reach`].
    pub fn finish_as_of(
        &self,
        p: &C::Pending,
        a: &ServerAnswer,
        t: u32,
    ) -> Result<C::Record, TtError> {
        self.finish_as_of_with(p, a, t, Rewind::Client)
    }

    /// [`TimeTravelClient::finish_current`] for an answer the *server*
    /// already rewound to this client's pin (`Server::answer_rewound`,
    /// §4.5 server-side placement): `Recover` then `Replay` to the current
    /// version, with no client-side `Rewind`.
    ///
    /// # Errors
    ///
    /// Any [`IndexReader::read_at_pin_rewound`] error, notably
    /// [`UipirError::RewindPlacementMismatch`] (wrapped in
    /// [`TtError::Uipir`]) for an answer that was not rewound by the server
    /// to exactly this client's pin.
    pub fn finish_current_rewound(
        &self,
        p: &C::Pending,
        a: &ServerAnswer,
    ) -> Result<C::Record, TtError> {
        self.finish_as_of_rewound(p, a, self.inner.version())
    }

    /// [`TimeTravelClient::finish_as_of`] for an answer the *server*
    /// already rewound to this client's pin. The server learns the pin (and
    /// keeps `F` for it); `t` is still named only here, after the answer
    /// arrived, so it never reaches the server.
    ///
    /// # Errors
    ///
    /// As [`TimeTravelClient::finish_current_rewound`], plus
    /// [`TtError::VersionOutOfReach`] if `t` is outside
    /// [`TimeTravelClient::reach`].
    pub fn finish_as_of_rewound(
        &self,
        p: &C::Pending,
        a: &ServerAnswer,
        t: u32,
    ) -> Result<C::Record, TtError> {
        self.finish_as_of_with(p, a, t, Rewind::Server)
    }

    /// Step 4 of the as-of query (paper Fig. 5) alone: move `record`'s
    /// value at the pin (`v_pin = D_{t̄}[record]`, what
    /// [`IndexReader::read_at_pin`] returns) to version `t`, with no Rewind
    /// or Recover. [`TimeTravelClient::finish_as_of`] is `read_at_pin`
    /// followed by exactly this, so this is the part of an as-of read that
    /// depends on `t` -- the step a benchmark times on its own.
    ///
    /// # Errors
    ///
    /// [`TtError::VersionOutOfReach`] if `t` is outside
    /// [`TimeTravelClient::reach`];
    /// [`rrpir_uipir::UipirError::RecordIndexOutOfRange`] or
    /// [`rrpir_uipir::UipirError::LengthMismatch`] (wrapped in
    /// [`TtError::Uipir`]) if `record` is out of range or `v_pin` is not
    /// exactly one record wide -- checked here because, unlike
    /// `finish_as_of`, this method takes `v_pin` from the caller.
    pub fn replay_to(&self, record: u32, v_pin: &[u32], t: u32) -> Result<C::Record, TtError> {
        self.check_in_step()?;
        let num_records = self.inner.num_records();
        if record >= num_records {
            return Err(TtError::Uipir(UipirError::RecordIndexOutOfRange {
                index: record,
                bound: num_records,
            }));
        }
        let width = self.inner.record_cells() as usize;
        if v_pin.len() != width {
            return Err(TtError::Uipir(UipirError::LengthMismatch {
                what: "v_pin",
                expected: width,
                got: v_pin.len(),
            }));
        }
        let out = self.value_at(record, t, v_pin)?;
        Ok(self.inner.decode(out))
    }

    /// `D_t[i]`, given `i`'s value at the pin (`v_pin`, i.e.
    /// `D_{t̄}[i]`) and the as-of-Replay identity derived in the module
    /// docs from the paper's Eq. (4): combine `inner`'s live
    /// `F_{t̄→k}[i]` with `-`[`ArchiveIndex::suffix`]`(record, t)` and run
    /// the same [`rrpir_uipir::replay`] the base construction uses for
    /// `cur`.
    fn value_at(&self, record: u32, t: u32, v_pin: &[u32]) -> Result<Vec<u32>, TtError> {
        let suffix = self.index.suffix(record, t)?;
        let f = self.inner.staleness().record(record);
        let delta = combine(f, &suffix, record)?;
        let delta = if delta.is_empty() {
            None
        } else {
            Some(delta.as_slice())
        };
        Ok(rrpir_uipir::replay(
            v_pin,
            delta,
            self.inner.plaintext_bits(),
        ))
    }

    /// The full retained history of one record from a single query (paper
    /// §6.1's footnote, "one query yields the whole retained history"):
    /// its value at the base of [`TimeTravelClient::reach`] and at every
    /// later version in the reach where one of its cells changed —
    /// constant in between.
    ///
    /// `a` must be a plain answer the *client* rewinds; see
    /// [`TimeTravelClient::history_rewound`] for a server-rewound one.
    ///
    /// # Errors
    ///
    /// Any [`IndexReader::read_at_pin`] error.
    pub fn history(
        &self,
        p: &C::Pending,
        a: &ServerAnswer,
    ) -> Result<Vec<(u32, C::Record)>, TtError> {
        self.history_with(p, a, Rewind::Client)
    }

    /// [`TimeTravelClient::history`] for an answer the *server* already
    /// rewound to this client's pin.
    ///
    /// # Errors
    ///
    /// Any [`IndexReader::read_at_pin_rewound`] error.
    pub fn history_rewound(
        &self,
        p: &C::Pending,
        a: &ServerAnswer,
    ) -> Result<Vec<(u32, C::Record)>, TtError> {
        self.history_with(p, a, Rewind::Server)
    }

    /// Advance the retention floor to `floor` (§6.3): forgets archive
    /// data at or before it, shrinking [`TimeTravelClient::reach`] from
    /// below. A `floor` at or below the current floor is a no-op —
    /// retention only ever moves forward.
    ///
    /// # Errors
    ///
    /// [`TtError::VersionOutOfReach`] if `floor > inner.version()` — a
    /// client cannot retain data past a version it has not reached yet.
    pub fn prune_before(&mut self, floor: u32) -> Result<(), TtError> {
        let latest = self.inner.version();
        if floor > latest {
            return Err(TtError::VersionOutOfReach {
                requested: floor,
                floor: self.index.base(),
                latest,
            });
        }
        self.index.prune_before(floor);
        Ok(())
    }
}

impl<C: IndexClient> TimeTravelClient<C> {
    /// `Query(index)` on the wrapped client (Fig. 5 steps 1-3): draw a
    /// query for record `index`. Nothing about it depends on a target
    /// version, which is only named at the finishing step.
    ///
    /// # Errors
    ///
    /// As [`IndexClient::query`], wrapped in [`TtError::Uipir`].
    pub fn query<R: CryptoRng + ?Sized>(
        &mut self,
        index: u32,
        rng: &mut R,
    ) -> Result<C::Pending, TtError> {
        Ok(self.inner.query(index, rng)?)
    }

    /// Queue `count` precomputed query slots on the wrapped client (see
    /// [`IndexClient::prepare`]).
    pub fn prepare<R: CryptoRng + ?Sized>(&mut self, count: usize, rng: &mut R) {
        self.inner.prepare(count, rng);
    }

    /// Move the wrapped client's pin to its current version by patching
    /// the hint locally; returns the multiply-adds spent. Safe at any
    /// time: the archive index names records, not the pin, and as-of reads
    /// combine the client's live `F` with one archive lookup, so a moved
    /// pin changes nothing about their results (module docs; tests
    /// `pin_moves.rs`).
    ///
    /// # Errors
    ///
    /// As [`IndexClient::move_pin_by_patch`], wrapped in [`TtError::Uipir`].
    pub fn move_pin_by_patch(&mut self) -> Result<usize, TtError> {
        let spent = self.inner.move_pin_by_patch()?;
        self.check_in_step()?;
        Ok(spent)
    }

    /// Settle the named stale cells of the wrapped client into its hint
    /// ([`IndexClient::settle_cells`]); returns the multiply-adds spent.
    /// Safe at any time, with or without a pin in the window: an as-of read
    /// is `D_t[i] = D̄[i] + F[i] − F_{t→k}[i]`, where `D̄` is whatever the
    /// hint describes, `F` is the client's live staleness (which a settle
    /// shrinks in step with `D̄`) and `F_{t→k}` comes from the archive, which
    /// no settle touches (module docs; tests `partial_settle.rs`).
    ///
    /// # Errors
    ///
    /// As [`IndexClient::settle_cells`], wrapped in [`TtError::Uipir`].
    pub fn settle_cells(&mut self, cells: &[CellId]) -> Result<usize, TtError> {
        let spent = self.inner.settle_cells(cells)?;
        self.check_in_step()?;
        Ok(spent)
    }

    /// Move the wrapped client's pin to `version` by adopting a downloaded
    /// hint. Same safety as [`TimeTravelClient::move_pin_by_patch`].
    ///
    /// # Errors
    ///
    /// As [`IndexClient::move_pin_by_download`], wrapped in
    /// [`TtError::Uipir`].
    pub fn move_pin_by_download(&mut self, hint: Hint, version: u32) -> Result<(), TtError> {
        self.inner.move_pin_by_download(hint, version)?;
        self.check_in_step()
    }

    /// Fold in a layout event (an `rrpir-iipir` resize or growth; a row
    /// growth for a plain UIPIR). Never advances the version, so the
    /// archive index needs no update: it names records, not matrix
    /// positions, and a resize changes no record's value (paper §6.3, the
    /// "moved pin" case). Version-advancing batches go through
    /// [`TimeTravelClient::apply_transcript`] instead.
    ///
    /// # Errors
    ///
    /// As [`IndexClient::apply_layout_event`], wrapped in
    /// [`TtError::Uipir`].
    pub fn apply_layout_event(&mut self, event: &C::LayoutEvent) -> Result<(), TtError> {
        self.inner.apply_layout_event(event)?;
        self.check_in_step()
    }
}

/// `f − suffix`, merged over each side's sparse `(cell, value)` entries,
/// dropping cells that net to zero. `f` (`inner`'s live `F[record]`) and
/// `suffix` ([`ArchiveIndex::suffix`]'s output) are each already checked
/// differences of in-range database values (see `index`'s module docs),
/// so their combination — `D_t[i] − D_{t̄}[i]`, Remark 4.2's invariant
/// applied to the target version — is too; `checked_sub` here guards that
/// rather than assuming it silently, since `suffix` ultimately traces
/// back to whatever archive a caller supplied to
/// [`TimeTravelClient::join`].
fn combine(
    f: Option<&[(u32, i32)]>,
    suffix: &[(u32, i32)],
    record: u32,
) -> Result<Vec<(u32, i32)>, TtError> {
    let mut merged: BTreeMap<u32, i32> = BTreeMap::new();
    if let Some(entries) = f {
        for &(cell, delta) in entries {
            merged.insert(cell, delta);
        }
    }
    for &(cell, delta) in suffix {
        let entry = merged.entry(cell).or_insert(0);
        *entry = entry
            .checked_sub(delta)
            .ok_or(TtError::RunningSumOutOfRange { record, cell })?;
    }
    Ok(merged.into_iter().filter(|&(_, d)| d != 0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rrpir_lwe::{Database, Frodo, Layout, LweConfig, setup};
    use rrpir_uipir::{Client, Server, Update};

    fn deploy() -> (Server<Frodo>, rrpir_uipir::SetupPublic<Frodo>) {
        let layout = Layout::new(4, 2, 1).unwrap();
        let config = LweConfig::new(32, 8).unwrap();
        let db = Database::from_records(layout, &[1, 2, 3, 4, 5, 6, 7, 8], 8).unwrap();
        let built = setup::<Frodo>(config, db, [6u8; 32]).unwrap();
        Server::new(built, 0)
    }

    #[test]
    fn new_client_reaches_only_its_own_construction_version() {
        let (_server, public) = deploy();
        let client = Client::<Frodo>::new(&public, 0);
        let tt = TimeTravelClient::new(client);
        assert_eq!(tt.reach(), 0..=0);
    }

    #[test]
    fn apply_transcript_keeps_inner_and_index_in_lockstep() {
        let (mut server, public) = deploy();
        let client = Client::<Frodo>::new(&public, 0);
        let mut tt = TimeTravelClient::new(client);

        let trans = server
            .apply_batch(&[Update {
                index: 1,
                value: vec![50, 60],
            }])
            .unwrap();
        tt.apply_transcript(&trans).unwrap();
        assert_eq!(tt.reach(), 0..=1);
        assert_eq!(tt.inner().version(), 1);
    }

    /// An [`IndexClient`] that breaks the trait's contract: its pin move
    /// also advances the wrapped client's version by one transcript. This is
    /// the hazard the removed `inner_mut()` used to expose to every caller;
    /// `TimeTravelClient` must now report it (typed, never a wrong read)
    /// even from a third-party implementor.
    struct Rogue {
        client: Client<Frodo>,
        smuggled: Transcript,
    }

    impl IndexReader for Rogue {
        type Record = Vec<u32>;
        type Pending = rrpir_uipir::Pending;
        fn version(&self) -> u32 {
            self.client.version()
        }
        fn pin(&self) -> Option<u32> {
            self.client.pin()
        }
        fn staleness(&self) -> &rrpir_uipir::Staleness {
            self.client.staleness()
        }
        fn plaintext_bits(&self) -> u32 {
            IndexReader::plaintext_bits(&self.client)
        }
        fn record_cells(&self) -> u32 {
            IndexReader::record_cells(&self.client)
        }
        fn num_records(&self) -> u32 {
            IndexReader::num_records(&self.client)
        }
        fn apply_transcript(&mut self, t: &Transcript) -> Result<(), UipirError> {
            self.client.apply_transcript(t)
        }
        fn read_at_pin(
            &self,
            p: &Self::Pending,
            a: &ServerAnswer,
        ) -> Result<(u32, Vec<u32>), UipirError> {
            IndexReader::read_at_pin(&self.client, p, a)
        }
        fn read_at_pin_rewound(
            &self,
            p: &Self::Pending,
            a: &ServerAnswer,
        ) -> Result<(u32, Vec<u32>), UipirError> {
            IndexReader::read_at_pin_rewound(&self.client, p, a)
        }
        fn decode(&self, raw: Vec<u32>) -> Vec<u32> {
            raw
        }
    }

    impl IndexClient for Rogue {
        type LayoutEvent = rrpir_uipir::GrowthEvent;
        fn query<R: CryptoRng + ?Sized>(
            &mut self,
            index: u32,
            rng: &mut R,
        ) -> Result<Self::Pending, UipirError> {
            self.client.query(index, rng)
        }
        fn prepare<R: CryptoRng + ?Sized>(&mut self, count: usize, rng: &mut R) {
            self.client.prepare(count, rng);
        }
        fn move_pin_by_patch(&mut self) -> Result<usize, UipirError> {
            // The contract violation: advance the version as a side effect.
            self.client.apply_transcript(&self.smuggled)?;
            self.client.move_pin_by_patch()
        }
        fn settle_cells(&mut self, cells: &[CellId]) -> Result<usize, UipirError> {
            self.client.settle_cells(cells)
        }
        fn move_pin_by_download(&mut self, hint: Hint, version: u32) -> Result<(), UipirError> {
            self.client.move_pin_by_download(hint, version)
        }
        fn apply_layout_event(&mut self, e: &Self::LayoutEvent) -> Result<(), UipirError> {
            self.client.grow_rows(e)
        }
    }

    /// C1 5(c): if the wrapped client's version ever moves without the
    /// archive index (which the public API of `TimeTravelClient` no longer
    /// allows, but a misbehaving `IndexClient` could still cause), every
    /// read and the next transcript return `Desynchronized` -- reads used to
    /// return silently wrong values, e.g. `finish_as_of(1)` -> `[50, 51]`
    /// instead of `[90, 91]` in the audit's reproduction.
    #[test]
    fn a_version_advance_behind_the_index_is_reported_by_every_method() {
        let (mut server, public) = deploy();
        let t1 = server
            .apply_batch(&[Update {
                index: 0,
                value: vec![1, 1],
            }])
            .unwrap();
        let t2 = server
            .apply_batch(&[Update {
                index: 1,
                value: vec![2, 2],
            }])
            .unwrap();
        let mut tt = TimeTravelClient::new(Rogue {
            client: Client::<Frodo>::new(&public, 0),
            smuggled: t1.clone(),
        });
        let mut rng = rand_chacha::ChaCha20Rng::from_seed([8u8; 32]);
        let pending = tt.query(0, &mut rng).unwrap();
        let answer = server.answer(pending.query()).unwrap();

        let desync = TtError::Desynchronized {
            index_latest: 0,
            inner_version: 1,
        };
        // The rogue pin move itself is caught as soon as it returns.
        assert_eq!(tt.move_pin_by_patch(), Err(desync));
        assert_eq!(tt.reach(), 0..=0, "reach reports only what the index holds");
        assert_eq!(tt.finish_as_of(&pending, &answer, 0).unwrap_err(), desync);
        assert_eq!(tt.finish_current(&pending, &answer).unwrap_err(), desync);
        assert_eq!(tt.history(&pending, &answer).unwrap_err(), desync);
        assert_eq!(tt.replay_to(0, &[1, 2], 0).unwrap_err(), desync);
        assert_eq!(tt.apply_transcript(&t2), Err(desync));
        // Nothing the rejections did changed the inner version either.
        assert_eq!(tt.inner().version(), 1);
    }

    #[test]
    fn prune_before_rejects_a_floor_past_the_current_version() {
        let (_server, public) = deploy();
        let client = Client::<Frodo>::new(&public, 0);
        let mut tt = TimeTravelClient::new(client);
        assert_eq!(
            tt.prune_before(1).unwrap_err(),
            TtError::VersionOutOfReach {
                requested: 1,
                floor: 0,
                latest: 0
            }
        );
    }

    /// `join`'s own final check: an archive slice that does not reach the
    /// inner client's current version is rejected, independent of
    /// whether each individual transcript in it was fine.
    #[test]
    fn join_rejects_an_archive_that_falls_short() {
        let (mut server, public) = deploy();
        let mut joiner = Client::<Frodo>::new(&public, 0);
        let trans = server
            .apply_batch(&[Update {
                index: 0,
                value: vec![9, 9],
            }])
            .unwrap();
        // The joiner's own hint/version is already caught up to version
        // 1 (as a real download would leave it), but the archive handed
        // to `join` is withheld -- `join` must notice the shortfall
        // itself rather than trusting the caller's claimed `base`.
        joiner.apply_transcript(&trans).unwrap();
        // `TimeTravelClient<Client<Frodo>>` is not `Debug` (`Client`
        // carries no such bound), so match the `Result` directly instead
        // of `unwrap_err`.
        let result = TimeTravelClient::join(joiner, 0, &[]);
        assert!(matches!(
            result,
            Err(TtError::JoinIncomplete {
                base: 0,
                reached: 0,
                target: 1
            })
        ));
    }
}
