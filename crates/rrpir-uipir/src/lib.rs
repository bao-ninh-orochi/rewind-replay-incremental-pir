#![warn(missing_docs)]
//! Updatable index PIR (UIPIR): transcripts, mutation, staleness, Rewind, Replay.
//!
//! Implements the paper's §3.2 mutation model and §4 protocol built on top of
//! `rrpir-lwe`: transcripts (`(j, κ, γ)` entries) and their wire codec,
//! `DBMutation` (server-side batch application), the staleness map `F` over
//! `Z` and `StalenessUpdate`, `Rewind` (Lemma 4.1, client- or server-side),
//! `Replay` (Lemma 4.3), the `Server`/`Client` types, pin moves (§8.2), a
//! current-hint service, pin policies (the break-even / ski-rental rule), row
//! growth hooks for `rrpir-iipir`'s Remark 5.3, and the `IndexReader` trait
//! that `rrpir-timetravel` (§6) is generic over.
//!
//! Planned modules (populated starting in S2): `Transcript` / `TranscriptEntry`
//! and their codec; `Staleness`; `rewind` / `replay`; `Server` / `Client`;
//! `policy` (`PinPolicy`, `BreakEven`); the `IndexReader` trait.
