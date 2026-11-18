//! The keyword-layer wire types: what a [`crate::KeywordServer`] hands a
//! [`crate::KeywordClient`] at setup, per block, and per query.
//!
//! # Purpose
//!
//! A keyword deployment runs `d` independent updatable index PIR instances
//! (one per KV-SCF segment, §7), so every one of `rrpir-uipir`'s own wire
//! types (`SetupPublic`, `Transcript`, `Query`, `ServerAnswer`) appears here
//! bundled `d`-wide rather than singly. [`KeywordPending`] is the one
//! exception: like [`rrpir_uipir::Pending`], it carries secret client
//! state and is never meant to cross the wire itself — only
//! [`KeywordPending::to_query`]'s output ([`KeywordQuery`]) does.
//!
//! # Related files
//!
//! - [`crate::server::KeywordServer`] — produces [`KeywordPublic`] (at
//!   setup and at a rebuild) and [`KeywordItem`] (per block), and consumes
//!   [`KeywordQuery`].
//! - [`crate::client::KeywordClient`] — consumes [`KeywordPublic`] and
//!   [`KeywordItem`], produces [`KeywordPending`]/[`KeywordQuery`], and
//!   consumes [`KeywordAnswer`].

use rrpir_lwe::Query;
use rrpir_uipir::{Pending, ServerAnswer, SetupPublic, Transcript};
use segmented_cuckoo::CuckooParams;

/// What a [`crate::KeywordServer`] ships a client at setup, or at a
/// rebuild: the KV-SCF geometry and one [`SetupPublic`] per segment
/// (length `d`, index `sigma` is segment `sigma`'s bundle).
#[derive(Clone, Debug)]
pub struct KeywordPublic<S> {
    /// The KV-SCF geometry (arity, bucket layout, fingerprint/value/cell
    /// widths) — the same value every segment's `CuckooKVStore` and this
    /// crate's own [`crate::client::KeywordClient`] use to compute
    /// candidate buckets and unpack slots.
    pub cuckoo: CuckooParams,
    /// One `rrpir_uipir::SetupPublic` per segment, in segment order.
    pub segments: Vec<SetupPublic<S>>,
}

/// One block's (or one rebuild's) effect on the deployment, produced by
/// [`crate::server::KeywordServer::apply_block`] and consumed by
/// [`crate::client::KeywordClient::apply`].
///
/// Every segment advances every block (paper §7: "all segments share one
/// version counter and one pin") — a segment untouched by the block still
/// contributes an (empty) transcript, so `Block`'s `transcripts` always has
/// length `d`. A `TableFull` on an insert replaces the block transcript
/// with a full rebuild instead (§7, "Rebuilds").
#[derive(Clone, Debug)]
pub enum KeywordItem<S> {
    /// The filter was rebuilt at twice the buckets from the post-block
    /// live key-value map. Time travel reaches only versions `>= version`
    /// afterward (§7: a rebuild re-hashes every key into new buckets, so a
    /// transcript naming a bucket cannot cross it).
    Rebuild {
        /// The new version, `k+1` where `k` was the version before this
        /// block.
        version: u32,
        /// Strictly increasing once per rebuild; lets a client tell two
        /// rebuilds apart even if versions were somehow reused.
        epoch: u32,
        /// The fresh setup every client must rejoin from.
        public: KeywordPublic<S>,
    },
    /// An ordinary block: one transcript per segment, in segment order,
    /// possibly empty for a segment no operation touched.
    Block {
        /// The new version, `k+1` where `k` was the version before this
        /// block.
        version: u32,
        /// Length `d`; `transcripts[sigma]` is segment `sigma`'s
        /// transcript.
        transcripts: Vec<Transcript>,
    },
}

/// A keyword query in flight: `d` per-segment [`Query`]s to send, one per
/// candidate bucket.
#[derive(Clone, Debug)]
pub struct KeywordQuery {
    /// Length `d`; `queries[sigma]` targets segment `sigma`'s candidate
    /// bucket for the queried key.
    pub queries: Vec<Query>,
}

/// The server's response to a [`KeywordQuery`]: `d` per-segment
/// [`ServerAnswer`]s.
#[derive(Clone, Debug)]
pub struct KeywordAnswer {
    /// Length `d`; `answers[sigma]` answers `queries[sigma]`.
    pub answers: Vec<ServerAnswer>,
}

/// An issued keyword query awaiting its answer: the key's fingerprint (to
/// scan for once the buckets are recovered) and the `d` per-segment
/// [`Pending`]s. No public fields and no [`Clone`]/[`Debug`] — like
/// [`Pending`] itself, this carries secret client state that must not
/// leak or be casually copied.
pub struct KeywordPending {
    pub(crate) fingerprint: u64,
    pub(crate) segments: Vec<Pending>,
    /// The client's rebuild epoch when this query was drawn; every
    /// finishing method rejects it once a `Rebuild` has moved the client on.
    pub(crate) epoch: u32,
}

impl KeywordPending {
    /// The [`KeywordQuery`] to send to the server: `d` clones of the
    /// per-segment queries this pending keyword query carries.
    pub fn to_query(&self) -> KeywordQuery {
        KeywordQuery {
            queries: self.segments.iter().map(|p| p.query().clone()).collect(),
        }
    }
}

/// A key's recovered value, or `None` for `⊥` (absent). Named so
/// `KeywordClient`'s finishing methods do not each spell out
/// `Option<Vec<u8>>`.
pub type KeywordValue = Option<Vec<u8>>;

/// One entry of [`crate::client::KeywordClient::history`]: a version and
/// the key's value at it.
pub type HistoryEntry = (u32, KeywordValue);
