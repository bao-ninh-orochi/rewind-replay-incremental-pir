#![warn(missing_docs)]
#![doc = include_str!("../README.md")]

pub mod batch;
pub mod client;
pub mod codec;
pub mod error;
pub mod guard;
pub mod policy;
pub mod reader;
pub mod replay;
pub mod rewind;
pub mod server;
pub mod settle;
pub mod staleness;
pub mod transcript;

pub use batch::Update;
pub use client::{Client, HintEpoch, Pending};
pub use codec::{decode, encode};
pub use error::UipirError;
pub use guard::{GuardCounts, StorageGuard};
pub use policy::{
    BeforeEachQuery, BreakEven, Decision, EveryBatch, Never, OpCounts, Periodic, PinPolicy,
    PolicyEvent, PublicStaleness,
};
pub use reader::{IndexClient, IndexReader};
pub use replay::replay;
pub use rewind::{rewind, rewind_restricted};
pub use server::{GrowthEvent, Server, ServerAnswer, SetupPublic};
pub use settle::{FinishCounts, Finished, SettleRule, THETA_NEVER, TouchModel};
pub use staleness::{CellId, Staleness, Transition};
pub use transcript::{Transcript, TranscriptBounds, entry_bits};
