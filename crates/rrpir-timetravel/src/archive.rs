//! [`VersionArchive`] — the server-side list of past transcripts (paper
//! §6.1: "the version archive after `k` batches ... `trans_1,...,trans_k`").
//!
//! # Purpose
//!
//! `DBMutation` (`rrpir-uipir`'s `Server::apply_batch`) already produces a
//! canonical [`Transcript`] per batch; this module is simply where the
//! server keeps them so it can serve a range of them to a newly joining
//! client ([`crate::TimeTravelClient::join`]), plus an optional retention
//! floor (paper §6.3) so the server does not have to keep the whole
//! history forever. The archive does not interpret its transcripts at
//! all — no running sums, no per-cell lookups — it is a plain, ordered,
//! prunable log; [`crate::index::ArchiveIndex`] is the client-side
//! structure that turns a prefix of this log into fast as-of lookups.
//!
//! # Design / architecture
//!
//! Transcripts are stored in a `Vec` in strictly increasing version order
//! (`floor+1, floor+2, ..., latest()`, no gaps), so [`VersionArchive::since`]
//! is a slice computed by arithmetic on the version numbers rather than a
//! search. [`VersionArchive::push`] only checks version continuity — not
//! [`Transcript`] canonicity — because, in the normal flow, the
//! transcripts it receives are exactly what the paired
//! `rrpir_uipir::Server::apply_batch` just produced, which is canonical
//! by construction (the server, not this archive, is the trust boundary
//! for a batch's contents); [`crate::index::ArchiveIndex::ingest`] is
//! where an *untrusted* transcript sequence (e.g. one downloaded by a
//! joining client) is fully re-validated.
//!
//! # Complexity
//!
//! `push`: `O(1)` amortised. `since`: `O(1)` plus the size of the
//! returned slice. `prune_before`: `O(dropped)`. `encoded_bytes`:
//! `O(|retained|)`.
//!
//! # Related files
//!
//! - [`crate::index::ArchiveIndex`] — the client-side structure built
//!   from a range of this archive's transcripts.
//! - [`crate::TimeTravelClient::join`] — consumes a `&[Transcript]` slice
//!   typically obtained from [`VersionArchive::since`].

use crate::error::TtError;
use rrpir_uipir::{Transcript, encode};

/// The server-side archive of past transcripts (paper §6.1), retained
/// from a floor version up to the latest applied batch.
#[derive(Clone, Debug)]
pub struct VersionArchive {
    floor: u32,
    transcripts: Vec<Transcript>,
}

impl VersionArchive {
    /// A fresh, empty archive starting at `base` — the version the server
    /// was at when archiving began (typically `0`, a brand-new
    /// deployment).
    pub fn new(base: u32) -> Self {
        Self {
            floor: base,
            transcripts: Vec::new(),
        }
    }

    /// Append the transcript of the next batch (`rrpir_uipir::Server::apply_batch`'s
    /// output). Must be exactly the one for `latest()+1` — the server
    /// produces transcripts strictly in order, so anything else is a
    /// caller bug, not a valid archive state.
    ///
    /// # Errors
    ///
    /// [`TtError::VersionMismatch`] if `t.version() != self.latest()+1`.
    /// On error the archive is unchanged.
    pub fn push(&mut self, t: Transcript) -> Result<(), TtError> {
        let expected = self.latest() + 1;
        if t.version() != expected {
            return Err(TtError::VersionMismatch {
                expected,
                got: t.version(),
            });
        }
        self.transcripts.push(t);
        Ok(())
    }

    /// Drop every retained transcript with version `<= floor`, so the
    /// archive no longer serves versions strictly before `floor` to a
    /// newly joining client (§6.3: "retention at the server bounds only
    /// what a newly joining client can download"). A `floor` at or below
    /// the current floor is a no-op — retention only ever moves forward,
    /// and cannot un-forget already-dropped data; a `floor` past
    /// `latest()` is clamped to `latest()`.
    pub fn prune_before(&mut self, floor: u32) {
        let floor = floor.min(self.latest());
        if floor <= self.floor {
            return;
        }
        let drop = (floor - self.floor) as usize;
        self.transcripts.drain(..drop);
        self.floor = floor;
    }

    /// The transcripts for every version after `v`, i.e. `(v, latest()]`
    /// — what a client already caught up to `v` still needs to download
    /// to reach `latest()` (used to build the `archive` slice
    /// [`crate::TimeTravelClient::join`] takes).
    ///
    /// # Errors
    ///
    /// [`TtError::VersionOutOfReach`] if `v` is below the retention floor
    /// (those transcripts are already gone) or above `latest()` (they do
    /// not exist yet).
    pub fn since(&self, v: u32) -> Result<&[Transcript], TtError> {
        if v < self.floor || v > self.latest() {
            return Err(TtError::VersionOutOfReach {
                requested: v,
                floor: self.floor,
                latest: self.latest(),
            });
        }
        let start = (v - self.floor) as usize;
        Ok(&self.transcripts[start..])
    }

    /// The retention floor: the archive holds no transcript at or before
    /// this version.
    pub fn floor(&self) -> u32 {
        self.floor
    }

    /// The most recent version this archive has recorded (`floor()` if
    /// nothing has been pushed yet).
    pub fn latest(&self) -> u32 {
        self.floor + self.transcripts.len() as u32
    }

    /// The retained transcripts' total wire size ([`rrpir_uipir::encode`]),
    /// in bytes — what a newly joining client's download costs (paper
    /// §6, Definition 3.6's efficiency clause: "the client's storage ...
    /// is at most the archive").
    pub fn encoded_bytes(&self) -> u64 {
        self.transcripts
            .iter()
            .map(|t| encode(t).len() as u64)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrpir_lwe::{Database, Frodo, Layout, LweConfig, setup};
    use rrpir_uipir::Server;

    /// A tiny real server, so `apply_batch` produces genuine transcripts —
    /// `Transcript` has no public constructor by design (see
    /// `rrpir_uipir::transcript`'s module docs), so every test transcript
    /// in this crate comes from a real `DBMutation` call, exactly as it
    /// would in production.
    fn server() -> Server<Frodo> {
        let layout = Layout::new(2, 1, 1).unwrap();
        let config = LweConfig::new(16, 4).unwrap();
        let db = Database::from_records(layout, &[0, 0], 4).unwrap();
        let built = setup::<Frodo>(config, db, [7u8; 32]).unwrap();
        Server::new(built, 0).0
    }

    #[test]
    fn new_archive_has_no_transcripts_and_floor_equals_latest() {
        let a = VersionArchive::new(3);
        assert_eq!(a.floor(), 3);
        assert_eq!(a.latest(), 3);
        assert_eq!(a.encoded_bytes(), 0);
    }

    #[test]
    fn push_accumulates_in_order_and_rejects_gaps() {
        let mut srv = server();
        let mut a = VersionArchive::new(0);
        a.push(srv.apply_batch(&[]).unwrap()).unwrap(); // version 1
        a.push(srv.apply_batch(&[]).unwrap()).unwrap(); // version 2
        assert_eq!(a.latest(), 2);

        let _skipped = srv.apply_batch(&[]).unwrap(); // version 3, never archived
        let t4 = srv.apply_batch(&[]).unwrap(); // version 4
        let err = a.push(t4).unwrap_err();
        assert_eq!(
            err,
            TtError::VersionMismatch {
                expected: 3,
                got: 4
            }
        );
        assert_eq!(a.latest(), 2, "a rejected push must not change the archive");
    }

    #[test]
    fn since_returns_the_suffix_after_v_and_rejects_out_of_reach() {
        let mut srv = server();
        let mut a = VersionArchive::new(0);
        for _ in 1..=5u32 {
            a.push(srv.apply_batch(&[]).unwrap()).unwrap();
        }
        assert_eq!(a.since(0).unwrap().len(), 5);
        assert_eq!(a.since(3).unwrap().len(), 2);
        assert_eq!(a.since(5).unwrap().len(), 0, "nothing new since latest");
        assert_eq!(
            a.since(6).unwrap_err(),
            TtError::VersionOutOfReach {
                requested: 6,
                floor: 0,
                latest: 5
            }
        );
    }

    #[test]
    fn prune_before_drops_old_transcripts_and_bounds_since() {
        let mut srv = server();
        let mut a = VersionArchive::new(0);
        for _ in 1..=5u32 {
            a.push(srv.apply_batch(&[]).unwrap()).unwrap();
        }
        a.prune_before(3);
        assert_eq!(a.floor(), 3);
        assert_eq!(a.latest(), 5);
        assert_eq!(
            a.since(1).unwrap_err(),
            TtError::VersionOutOfReach {
                requested: 1,
                floor: 3,
                latest: 5
            },
            "a joining client cannot ask for what retention already dropped"
        );
        assert_eq!(a.since(3).unwrap().len(), 2);
    }

    #[test]
    fn prune_before_is_a_no_op_moving_backward_and_clamps_past_latest() {
        let mut srv = server();
        let mut a = VersionArchive::new(0);
        for _ in 1..=3u32 {
            a.push(srv.apply_batch(&[]).unwrap()).unwrap();
        }
        a.prune_before(2);
        assert_eq!(a.floor(), 2);

        a.prune_before(0); // backward: no-op, cannot un-forget version 1
        assert_eq!(a.floor(), 2);

        a.prune_before(100); // clamped to latest()
        assert_eq!(a.floor(), 3);
        assert_eq!(a.latest(), 3);
    }

    /// A batch that actually changes cells produces a nonempty encoding,
    /// so `encoded_bytes` tracks real archive growth, not just a count.
    #[test]
    fn encoded_bytes_reflects_real_transcript_content() {
        let mut srv = server();
        let mut a = VersionArchive::new(0);
        assert_eq!(a.encoded_bytes(), 0);
        let t = srv
            .apply_batch(&[rrpir_uipir::Update {
                index: 0,
                value: vec![9],
            }])
            .unwrap();
        let expected = encode(&t).len() as u64;
        a.push(t).unwrap();
        assert_eq!(a.encoded_bytes(), expected);
        assert!(a.encoded_bytes() > 0);
    }
}
