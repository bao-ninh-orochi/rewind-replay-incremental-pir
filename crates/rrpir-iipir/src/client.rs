//! [`IncClient`] — the client side of an IIPIR deployment (paper §5).
//!
//! # Purpose
//!
//! Wraps a `rrpir-uipir` [`Client`] with the two things the §5 reduction
//! adds: folding in a [`StreamItem`] (a resize, a growth, or an ordinary
//! batch — [`crate::IncServer::apply`]'s output) and decoding the all-zero
//! record back to `⊥` (`None`) after `Recover`+`Replay`.
//!
//! # Design / architecture
//!
//! - **A resize is a scheduled pin move (paper §6.3).** [`IncClient::apply`]
//!   on [`StreamItem::Resize`] does not patch or download a hint into the
//!   existing `Client` — it replaces the inner client's whole deployment in
//!   place via [`Client::replace`] (the state [`Client::new`] would build, `F ← ∅`,
//!   pinned at the resize's version), so all clients agree on the new
//!   layout without any of them needing the old one's `F`. The inner
//!   client's hint epoch keeps counting across the replacement, so a query
//!   issued before the resize is rejected ([`UipirError::HintEpochChanged`])
//!   when finished after it instead of decoding a wrong record.
//! - **`IncClient` adds no query-time cost.** `query`/`finish` delegate
//!   straight to the inner `Client`; only `finish`'s return value differs
//!   (`Option<Vec<u32>>` instead of `Vec<u32>`), by one all-zero check.
//! - **[`IndexReader`] makes `IncClient` interchangeable with `Client`**
//!   for `rrpir-timetravel` (Theorem 6.1: "the construction of §4, or the
//!   IIPIR of §5 over it"), with `Record = Option<Vec<u32>>`.
//!
//! # Complexity
//!
//! `apply`: `O(1)` plus the delegated call's cost (a resize is a full
//! `Client::replace`, `Θ(ρn)` to expand the public matrix; a growth or a batch
//! is exactly `Client::grow_rows`/`apply_transcript`'s cost). `query`/
//! `finish`: exactly `Client::query`/`finish`'s cost, per Theorem 5.1.
//!
//! # Related files
//!
//! - [`crate::server::IncServer`] — produces the [`StreamItem`]s this
//!   module consumes.
//! - `rrpir_uipir::IndexReader` — the trait this module implements, for
//!   `rrpir-timetravel`.

use crate::error::IipirError;
use crate::server::{LayoutEvent, StreamItem};
use rand::CryptoRng;
use rrpir_lwe::{Hint, LweScheme};
use rrpir_uipir::{
    CellId, Client, IndexClient, IndexReader, Pending, ServerAnswer, SetupPublic, Staleness,
    Transcript, UipirError,
};

/// The client side of an IIPIR deployment: a `rrpir-uipir` [`Client`] plus
/// `⊥`-decoding and [`StreamItem`] handling.
pub struct IncClient<S> {
    inner: Client<S>,
}

impl<S: LweScheme> IncClient<S> {
    /// Bootstrap from a [`SetupPublic`] bundle, pinned at `pin`.
    pub fn new(public: &SetupPublic<S>, pin: u32) -> Self {
        Self {
            inner: Client::new(public, pin),
        }
    }

    /// Fold one [`StreamItem`] from [`crate::IncServer::apply`] into this
    /// client, in the order the server produced it.
    ///
    /// - [`StreamItem::Resize`][]: replace the inner client's deployment
    ///   with `public`, pinned at `version` ([`Client::replace`]; a
    ///   scheduled pin move, paper §6.3: `F ← ∅`). Queries issued before
    ///   it fail to finish with [`UipirError::HintEpochChanged`].
    /// - [`StreamItem::Grow`][]: [`Client::grow_rows`] — hint, pin, and `F`
    ///   unchanged (Remark 5.3).
    /// - [`StreamItem::Batch`][]: [`Client::apply_transcript`]
    ///   (`StalenessUpdate`).
    ///
    /// # Errors
    ///
    /// [`IipirError::VersionMismatch`] if a `Resize`'s version does not
    /// equal this client's current tracked version; otherwise a wrapped
    /// [`UipirError`] from the delegated call.
    pub fn apply(&mut self, item: &StreamItem<S>) -> Result<(), IipirError> {
        match item {
            StreamItem::Resize { version, public } => self.resize(*version, public),
            StreamItem::Grow(event) => {
                self.inner.grow_rows(event)?;
                Ok(())
            }
            StreamItem::Batch(trans) => {
                self.inner.apply_transcript(trans)?;
                Ok(())
            }
        }
    }

    /// Fold in one [`LayoutEvent`] -- the non-batch [`StreamItem`]s, which
    /// never change the client's version. This is the method behind
    /// [`IndexClient::apply_layout_event`] and
    /// `rrpir_timetravel::TimeTravelClient::apply_layout_event`.
    ///
    /// # Errors
    ///
    /// As [`IncClient::apply`] for the corresponding stream item.
    pub fn apply_layout(&mut self, event: &LayoutEvent<S>) -> Result<(), IipirError> {
        match event {
            LayoutEvent::Resize { version, public } => self.resize(*version, public),
            LayoutEvent::Grow(event) => {
                self.inner.grow_rows(event)?;
                Ok(())
            }
        }
    }

    fn resize(&mut self, version: u32, public: &SetupPublic<S>) -> Result<(), IipirError> {
        if version != self.inner.version() {
            return Err(IipirError::VersionMismatch {
                expected: self.inner.version(),
                got: version,
            });
        }
        // In place, not `Client::new`: the inner client's hint epoch must
        // keep counting so a query issued before the resize is rejected
        // when finished after it.
        self.inner.replace(public, version);
        Ok(())
    }

    /// `Query(slot)` — delegates to the inner UIPIR.
    ///
    /// # Errors
    ///
    /// As [`Client::query`].
    pub fn query<R: CryptoRng + ?Sized>(
        &mut self,
        slot: u32,
        rng: &mut R,
    ) -> Result<Pending, IipirError> {
        Ok(self.inner.query(slot, rng)?)
    }

    /// `Rewind + Recover + Replay`, then decode: the all-zero record
    /// becomes `⊥` (`None`); every other value is `Some`.
    ///
    /// # Errors
    ///
    /// As [`Client::finish`].
    pub fn finish(&self, p: &Pending, a: &ServerAnswer) -> Result<Option<Vec<u32>>, IipirError> {
        let v = self.inner.finish(p, a)?;
        Ok(crate::decode_bottom(v))
    }

    /// The lazy, secret-side decode ([`Client::read_current_lazy`]), then
    /// the `⊥` decode: the current record without `Rewind` or `Replay`.
    /// Equals [`IncClient::finish`].
    ///
    /// # Errors
    ///
    /// As [`Client::read_current_lazy`].
    pub fn finish_lazy(
        &self,
        p: &Pending,
        a: &ServerAnswer,
    ) -> Result<Option<Vec<u32>>, IipirError> {
        let v = self.inner.read_current_lazy(p, a)?;
        Ok(crate::decode_bottom(v))
    }

    /// Settle the named stale slots' cells into the hint
    /// ([`Client::settle_cells`]); returns the multiply-adds spent. Slots
    /// are records of the inner UIPIR, so cells are named `(slot, κ)`.
    ///
    /// # Errors
    ///
    /// As [`Client::settle_cells`].
    pub fn settle_cells(&mut self, cells: &[CellId]) -> Result<usize, IipirError> {
        Ok(self.inner.settle_cells(cells)?)
    }

    /// Like [`IncClient::finish`], but for an answer the server already
    /// rewound ([`crate::IncServer::answer_rewound`]): `Recover + Replay`
    /// only, then the `⊥` decode.
    ///
    /// # Errors
    ///
    /// As [`Client::finish_rewound`].
    pub fn finish_rewound(
        &self,
        p: &Pending,
        a: &ServerAnswer,
    ) -> Result<Option<Vec<u32>>, IipirError> {
        let v = self.inner.finish_rewound(p, a)?;
        Ok(crate::decode_bottom(v))
    }

    /// The underlying UIPIR client, read-only.
    pub fn inner(&self) -> &Client<S> {
        &self.inner
    }

    /// Mutable access to the underlying UIPIR client.
    ///
    /// Kept for callers that drive an `IncClient` directly (benches,
    /// tests). **Never hand an `IncClient` you reach through this to a
    /// wrapper that tracks its version** (`rrpir-timetravel`'s
    /// `TimeTravelClient` takes ownership of the client and exposes the
    /// safe operations itself, so it never needs this).
    pub fn inner_mut(&mut self) -> &mut Client<S> {
        &mut self.inner
    }
}

impl<S: LweScheme> IndexClient for IncClient<S> {
    type LayoutEvent = LayoutEvent<S>;

    fn query<R: CryptoRng + ?Sized>(
        &mut self,
        index: u32,
        rng: &mut R,
    ) -> Result<Self::Pending, UipirError> {
        self.inner.query(index, rng)
    }

    fn prepare<R: CryptoRng + ?Sized>(&mut self, count: usize, rng: &mut R) {
        self.inner.prepare(count, rng);
    }

    fn move_pin_by_patch(&mut self) -> Result<usize, UipirError> {
        self.inner.move_pin_by_patch()
    }

    fn settle_cells(&mut self, cells: &[CellId]) -> Result<usize, UipirError> {
        self.inner.settle_cells(cells)
    }

    fn move_pin_by_download(&mut self, hint: Hint, version: u32) -> Result<(), UipirError> {
        self.inner.move_pin_by_download(hint, version)
    }

    fn apply_layout_event(&mut self, event: &Self::LayoutEvent) -> Result<(), UipirError> {
        match event {
            LayoutEvent::Resize { version, public } => {
                if *version != self.inner.version() {
                    return Err(UipirError::VersionMismatch {
                        expected: self.inner.version(),
                        got: *version,
                    });
                }
                self.inner.replace(public, *version);
                Ok(())
            }
            LayoutEvent::Grow(event) => self.inner.grow_rows(event),
        }
    }
}

impl<S: LweScheme> IndexReader for IncClient<S> {
    type Record = Option<Vec<u32>>;
    type Pending = Pending;

    fn version(&self) -> u32 {
        self.inner.version()
    }

    fn pin(&self) -> Option<u32> {
        self.inner.pin()
    }

    fn staleness(&self) -> &Staleness {
        self.inner.staleness()
    }

    fn plaintext_bits(&self) -> u32 {
        self.inner.params().config().plaintext_bits()
    }

    fn record_cells(&self) -> u32 {
        self.inner.params().layout().record_cells()
    }

    fn num_records(&self) -> u32 {
        self.inner.params().layout().num_records()
    }

    fn apply_transcript(&mut self, t: &Transcript) -> Result<(), UipirError> {
        self.inner.apply_transcript(t)
    }

    fn read_at_pin(
        &self,
        p: &Self::Pending,
        a: &ServerAnswer,
    ) -> Result<(u32, Vec<u32>), UipirError> {
        IndexReader::read_at_pin(&self.inner, p, a)
    }

    fn read_at_pin_rewound(
        &self,
        p: &Self::Pending,
        a: &ServerAnswer,
    ) -> Result<(u32, Vec<u32>), UipirError> {
        IndexReader::read_at_pin_rewound(&self.inner, p, a)
    }

    fn decode(&self, raw: Vec<u32>) -> Self::Record {
        crate::decode_bottom(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrpir_lwe::{Database, Frodo, Layout, LweConfig, setup};

    fn deploy() -> (rrpir_uipir::Server<Frodo>, SetupPublic<Frodo>) {
        let layout = Layout::new(4, 2, 1).unwrap();
        let config = LweConfig::new(32, 8).unwrap();
        let db = Database::from_records(layout, &[0, 0, 3, 4, 0, 0, 7, 8], 8).unwrap();
        let built = setup::<Frodo>(config, db, [1u8; 32]).unwrap();
        rrpir_uipir::Server::new(built, 0)
    }

    #[test]
    fn apply_resize_rejects_wrong_version() {
        let (_server, public) = deploy();
        let mut client = IncClient::<Frodo>::new(&public, 0);
        let item = StreamItem::Resize {
            version: 5,
            public: public.clone(),
        };
        assert_eq!(
            client.apply(&item),
            Err(IipirError::VersionMismatch {
                expected: 0,
                got: 5
            })
        );
    }

    #[test]
    fn finish_decodes_all_zero_as_bottom_and_live_as_some() {
        let (server, public) = deploy();
        let mut client = IncClient::<Frodo>::new(&public, 0);
        let mut rng = rand_chacha_test_rng();

        let pending = client.query(0, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        assert_eq!(client.finish(&pending, &ans).unwrap(), None);

        let pending = client.query(1, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        assert_eq!(client.finish(&pending, &ans).unwrap(), Some(vec![3, 4]));
    }

    fn rand_chacha_test_rng() -> rand_chacha::ChaCha20Rng {
        use rand::SeedableRng;
        rand_chacha::ChaCha20Rng::from_seed([9u8; 32])
    }
}
