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
//! # Related files
//!
//! - [`crate::client::Client`] — this crate's only implementor.
//! - `rrpir-iipir` — the other implementor (`IncClient`, not part
//!   of this crate).

use crate::error::UipirError;
use crate::server::ServerAnswer;
use crate::staleness::Staleness;
use crate::transcript::Transcript;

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
    /// The current pin `t̄`.
    fn pin(&self) -> u32;
    /// The live staleness `F` since the pin.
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

    /// Interpret raw cells as `Self::Record` (identity for a UIPIR; an
    /// IIPIR maps the all-zero record to `None`).
    fn decode(&self, raw: Vec<u32>) -> Self::Record;
}

impl<S: rrpir_lwe::LweScheme> IndexReader for crate::client::Client<S> {
    type Record = Vec<u32>;
    type Pending = crate::client::Pending;

    fn version(&self) -> u32 {
        crate::client::Client::version(self)
    }

    fn pin(&self) -> u32 {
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
        assert_eq!(IndexReader::pin(&client), 0);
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
