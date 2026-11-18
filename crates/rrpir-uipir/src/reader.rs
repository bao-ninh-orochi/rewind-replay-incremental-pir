//! [`IndexReader`] — the small trait the time-travel layer builds on
//! (paper §6, Theorem 6.1).
//!
//! # Purpose
//!
//! Theorem 6.1 applies to "the construction of §4, or the IIPIR of §5
//! over it" — i.e. time travel is generic over *which* updatable index
//! PIR client it sits on. `IndexReader` names exactly the surface a
//! time-travel client needs: read the pinned value of a record, learn
//! the client's version/pin/staleness, and fold in transcripts. It is
//! deliberately small — everything else (querying, pin moves,
//! precomputation) a time-travel client drives directly through the
//! concrete `Client<S>`/`IncClient<S>` it holds, never through this
//! trait.
//!
//! # Design / architecture
//!
//! `type Record` lets the IIPIR (`rrpir-iipir`) implement the same trait with
//! `Record = Option<Vec<u32>>` (a slot may be `⊥`) while this crate's
//! `Client<S>` uses `Record = Vec<u32>` and a no-op `decode`. `type
//! Pending` is left abstract so `rrpir-timetravel` never needs to name
//! `crate::client::Pending`/an IIPIR-specific equivalent — it only ever
//! holds whatever its own `query` call produced.
//!
//! [`IndexReader::read_at_pin`] returns `(u32, Vec<u32>)` — the target
//! index *and* the pinned record — rather than requiring `Self::Pending`
//! to expose its own index accessor, so a generic caller needs no bound
//! on `Self::Pending` beyond what this trait already provides.
//!
//! [`IndexClient`] is the *mutating* companion: the operations a time-travel
//! client must be able to drive on the client it wraps (draw a query, move
//! the pin, apply a resize/growth) **without** being able to advance its
//! version. `rrpir-timetravel` keeps an archive index in lockstep with the
//! wrapped client's version, so it never hands out `&mut C`; instead it
//! exposes exactly these operations, each of which is documented (and
//! required of implementors) to leave [`IndexReader::version`] unchanged.
//! The one version-advancing operation, [`IndexReader::apply_transcript`],
//! is deliberately not part of [`IndexClient`].
//!
//! # Related files
//!
//! - [`crate::client::Client`] — this crate's only implementor.
//! - `rrpir-iipir` — the other implementor (`IncClient`, not part
//!   of this crate).

use crate::error::UipirError;
use crate::server::{GrowthEvent, ServerAnswer};
use crate::staleness::{CellId, Staleness};
use crate::transcript::Transcript;
use rand::CryptoRng;
use rrpir_lwe::Hint;

/// The read surface a time-travel client needs from an updatable (or
/// incremental) index PIR client, independent of which one it is.
pub trait IndexReader {
    /// What one record decodes to (`Vec<u32>` here; an IIPIR's would be
    /// `Option<Vec<u32>>`, `None` for `⊥`).
    type Record;
    /// The opaque pending-query type this reader's own `query` method
    /// produces.
    type Pending;

    /// The current tracked version.
    fn version(&self) -> u32;
    /// The current pin `t̄`, or `None` if the hint describes no single
    /// version (cells were settled individually; see
    /// [`crate::Client::pin`]). Time travel never needs it: as-of reads use
    /// only [`IndexReader::staleness`] and the archive suffix.
    fn pin(&self) -> Option<u32>;
    /// The live staleness `F`: what separates the pinned database `D̄` the
    /// hint describes from the current one (`D_now − D̄`).
    fn staleness(&self) -> &Staleness;
    /// `log2(p)`.
    fn plaintext_bits(&self) -> u32;
    /// `w`, cells per record.
    fn record_cells(&self) -> u32;
    /// `N̂`, the current record capacity. Grows with row growth (Remark
    /// 5.3) — a time-travel client validating an archive transcript for a
    /// newly joining client needs the *current* value, not a value
    /// cached at construction time.
    fn num_records(&self) -> u32;

    /// `StalenessUpdate`: fold `t` into `F`, advancing the version.
    fn apply_transcript(&mut self, t: &Transcript) -> Result<(), UipirError>;

    /// `Rewind + Recover`, stopped at the pin: the queried index and its
    /// value `D_{t̄}[i]`, *before* any `Replay`. The time-travel layer
    /// runs its own bounded `Replay` from this point (as-of a target
    /// version, not necessarily `cur`) instead of calling a `finish`
    /// method that always replays to `cur`.
    fn read_at_pin(
        &self,
        p: &Self::Pending,
        a: &ServerAnswer,
    ) -> Result<(u32, Vec<u32>), UipirError>;

    /// As [`IndexReader::read_at_pin`], for an answer the *server* already
    /// rewound to this client's pin ([`crate::Server::answer_rewound`]):
    /// `Recover` only, no client-side `Rewind`. Returns the same
    /// `(index, D_{t̄}[i])`, so a time-travel client can run its bounded
    /// `Replay` from either placement. Implementations must reject an
    /// answer whose [`ServerAnswer::rewound_to`] is not `Some(self.pin())`
    /// ([`UipirError::RewindPlacementMismatch`]) and any call at all while
    /// `self.pin()` is `None` ([`UipirError::NoSingleVersionPin`]), and
    /// [`IndexReader::read_at_pin`] must reject one that is `Some`.
    fn read_at_pin_rewound(
        &self,
        p: &Self::Pending,
        a: &ServerAnswer,
    ) -> Result<(u32, Vec<u32>), UipirError>;

    /// Interpret raw cells as `Self::Record` (identity for a UIPIR; an
    /// IIPIR maps the all-zero record to `None`).
    fn decode(&self, raw: Vec<u32>) -> Self::Record;
}

/// The operations a wrapper (such as `rrpir-timetravel`'s
/// `TimeTravelClient`) may drive on an index client without being able to
/// advance its version: drawing queries, moving the pin, and applying a
/// layout event (a resize or row growth).
///
/// **Contract for implementors:** none of these methods may change
/// [`IndexReader::version`]. A pin move changes [`IndexReader::pin`] and
/// [`IndexReader::staleness`] (back to empty); a settle shrinks
/// [`IndexReader::staleness`] (and may leave no single-version pin); a
/// layout event changes the
/// layout (and, for a resize, the hint and pin); a query changes nothing
/// but a precomputed-query queue. The wrapper relies on this to keep its
/// own state in step with the client.
pub trait IndexClient: IndexReader {
    /// A layout event this client folds in without advancing its version:
    /// a row growth ([`GrowthEvent`]) for a UIPIR, a resize or growth for
    /// an IIPIR.
    type LayoutEvent;

    /// `Query(index)`: draw a query for record `index`.
    fn query<R: CryptoRng + ?Sized>(
        &mut self,
        index: u32,
        rng: &mut R,
    ) -> Result<Self::Pending, UipirError>;

    /// Queue `count` precomputed query slots (see
    /// [`crate::Client::prepare`]).
    fn prepare<R: CryptoRng + ?Sized>(&mut self, count: usize, rng: &mut R);

    /// Move the pin to the current version by patching the hint locally;
    /// returns the multiply-adds spent (see
    /// [`crate::Client::move_pin_by_patch`]).
    fn move_pin_by_patch(&mut self) -> Result<usize, UipirError>;

    /// Settle the named stale cells into the hint (see
    /// [`crate::Client::settle_cells`]); returns the multiply-adds spent.
    /// Leaves [`IndexReader::version`] unchanged and keeps the client
    /// decoding exactly: as-of reads depend only on `F` and the archive.
    fn settle_cells(&mut self, cells: &[CellId]) -> Result<usize, UipirError>;

    /// Move the pin to `version` by adopting a downloaded hint (see
    /// [`crate::Client::move_pin_by_download`]).
    fn move_pin_by_download(&mut self, hint: Hint, version: u32) -> Result<(), UipirError>;

    /// Fold in a layout event (see [`IndexClient::LayoutEvent`]).
    fn apply_layout_event(&mut self, event: &Self::LayoutEvent) -> Result<(), UipirError>;
}

impl<S: rrpir_lwe::LweScheme> IndexClient for crate::client::Client<S> {
    type LayoutEvent = GrowthEvent;

    fn query<R: CryptoRng + ?Sized>(
        &mut self,
        index: u32,
        rng: &mut R,
    ) -> Result<Self::Pending, UipirError> {
        crate::client::Client::query(self, index, rng)
    }

    fn prepare<R: CryptoRng + ?Sized>(&mut self, count: usize, rng: &mut R) {
        crate::client::Client::prepare(self, count, rng);
    }

    fn move_pin_by_patch(&mut self) -> Result<usize, UipirError> {
        crate::client::Client::move_pin_by_patch(self)
    }

    fn settle_cells(&mut self, cells: &[CellId]) -> Result<usize, UipirError> {
        crate::client::Client::settle_cells(self, cells)
    }

    fn move_pin_by_download(&mut self, hint: Hint, version: u32) -> Result<(), UipirError> {
        crate::client::Client::move_pin_by_download(self, hint, version)
    }

    fn apply_layout_event(&mut self, event: &Self::LayoutEvent) -> Result<(), UipirError> {
        crate::client::Client::grow_rows(self, event)
    }
}

impl<S: rrpir_lwe::LweScheme> IndexReader for crate::client::Client<S> {
    type Record = Vec<u32>;
    type Pending = crate::client::Pending;

    fn version(&self) -> u32 {
        crate::client::Client::version(self)
    }

    fn pin(&self) -> Option<u32> {
        crate::client::Client::pin(self)
    }

    fn staleness(&self) -> &Staleness {
        crate::client::Client::staleness(self)
    }

    fn plaintext_bits(&self) -> u32 {
        crate::client::Client::params(self)
            .config()
            .plaintext_bits()
    }

    fn record_cells(&self) -> u32 {
        crate::client::Client::params(self).layout().record_cells()
    }

    fn num_records(&self) -> u32 {
        crate::client::Client::params(self).layout().num_records()
    }

    fn apply_transcript(&mut self, t: &Transcript) -> Result<(), UipirError> {
        crate::client::Client::apply_transcript(self, t)
    }

    fn read_at_pin(
        &self,
        p: &Self::Pending,
        a: &ServerAnswer,
    ) -> Result<(u32, Vec<u32>), UipirError> {
        let v = crate::client::Client::read_at_pin(self, p, a)?;
        Ok((p.index(), v))
    }

    fn read_at_pin_rewound(
        &self,
        p: &Self::Pending,
        a: &ServerAnswer,
    ) -> Result<(u32, Vec<u32>), UipirError> {
        let v = crate::client::Client::read_at_pin_rewound(self, p, a)?;
        Ok((p.index(), v))
    }

    fn decode(&self, raw: Vec<u32>) -> Self::Record {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::Update;
    use crate::client::Client;
    use crate::server::Server;
    use rand::SeedableRng;
    use rand_chacha::ChaCha20Rng;
    use rrpir_lwe::{Database, Frodo, Layout, LweConfig, setup};

    #[test]
    fn client_implements_index_reader_consistently_with_its_inherent_methods() {
        let layout = Layout::new(4, 2, 1).unwrap();
        let config = LweConfig::new(32, 8).unwrap();
        let db = Database::from_records(layout, &[1, 2, 3, 4, 5, 6, 7, 8], 8).unwrap();
        let setup = setup::<Frodo>(config, db, [4u8; 32]).unwrap();
        let (mut server, public) = Server::new(setup, 0);
        let mut client = Client::<Frodo>::new(&public, 0);

        let batch = [Update {
            index: 2,
            value: vec![50, 60],
        }];
        let trans = server.apply_batch(&batch).unwrap();
        IndexReader::apply_transcript(&mut client, &trans).unwrap();

        assert_eq!(IndexReader::version(&client), 1);
        assert_eq!(IndexReader::pin(&client), Some(0));
        assert_eq!(IndexReader::plaintext_bits(&client), 8);
        assert_eq!(IndexReader::record_cells(&client), 2);
        assert_eq!(IndexReader::num_records(&client), 4);

        let mut rng = ChaCha20Rng::from_seed([5u8; 32]);
        let pending = client.query(2, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let (index, at_pin) = IndexReader::read_at_pin(&client, &pending, &ans).unwrap();
        assert_eq!(index, 2);
        assert_eq!(at_pin, vec![5, 6], "value at the pin, before Replay");
        assert_eq!(IndexReader::decode(&client, at_pin.clone()), at_pin);
    }
}
