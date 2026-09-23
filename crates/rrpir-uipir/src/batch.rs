//! [`Update`] — the UIPIR mutation space (paper §3.2 Fig. 1(b):
//! `M = {update} × [N] × V`).
//!
//! # Purpose
//!
//! A UIPIR batch `B` is a list of `Update`s, applied in order by
//! [`crate::server::Server::apply_batch`] (`DBMutation`). Every batch of a
//! UIPIR is valid (paper §3.2: "Every batch of a UIPIR is valid" — unlike
//! an IIPIR, which additionally restricts inserts/deletes to
//! empty/filled slots); the only per-update checks are the shape ones
//! `apply_batch` itself performs (index in range, value the right width,
//! every cell in range).
//!
//! # Related files
//!
//! - [`crate::server`] — `Server::apply_batch` consumes a batch of these.

/// One `(update, j, v)` operation (paper §3.2): overwrite record `j`'s
/// cells with `value`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    /// The record `j` to overwrite.
    pub index: u32,
    /// The new cell values, `v ∈ V = [0,p)^w`. Must have length `w` (the
    /// deployment's record width) — checked by
    /// [`crate::server::Server::apply_batch`].
    pub value: Vec<u32>,
}
