#![warn(missing_docs)]
#![doc = include_str!("../README.md")]

pub mod client;
pub mod error;
pub mod op;
pub mod server;

pub use client::IncClient;
pub use error::IipirError;
pub use op::IncOp;
pub use server::{IncServer, LayoutEvent, MutationOutcome, ResizeMode, StreamItem};

/// Is `value` the all-zero record? Shared by [`server::IncServer::setup`]/
/// `apply` (rejecting a live all-zero record — paper §3.2: "no insert or
/// update writes the all-zero record") and [`decode_bottom`] (the
/// client-side inverse: the all-zero record decodes to `⊥`).
pub(crate) fn is_all_zero(value: &[u32]) -> bool {
    value.iter().all(|&c| c == 0)
}

/// Decode a raw `w`-cell value the paper's way (§3.2): the all-zero record
/// is `⊥` (`None`); every other value is live (`Some`).
pub(crate) fn decode_bottom(value: Vec<u32>) -> Option<Vec<u32>> {
    if is_all_zero(&value) {
        None
    } else {
        Some(value)
    }
}
