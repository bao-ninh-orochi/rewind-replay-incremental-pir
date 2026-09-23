//! [`IncOp`] — the IIPIR mutation space (paper §5, Fig. 1(b)'s shaded row:
//! `M = {insert, update, delete} × [N̂] × V`).
//!
//! # Purpose
//!
//! An IIPIR batch is a list of `IncOp`s, checked **in order** and applied
//! atomically by [`crate::IncServer::apply`]. Unlike a UIPIR's `Update`
//! (every batch of which is valid), an `IncOp` batch is valid only if,
//! applied in order, it inserts into empty slots and updates or deletes
//! filled ones, and no insert or update writes the all-zero record (paper
//! §3.2: "A batch of an \iipir is valid if... no insert or update writes
//! the all-zero record, which stands for `⊥`").
//!
//! # Related files
//!
//! - [`crate::server::IncServer::apply`] — the only consumer of a batch of
//!   these; validates and translates them into `rrpir_uipir::Update`s.

/// One operation of the IIPIR mutation space (paper §3.2/§5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IncOp {
    /// `insert(v)`: allocate the smallest currently-free slot and write
    /// `v` there (paper §5, Proposition 5.2: "inserts fill free slots in
    /// increasing order"). The allocated slot is not known to the caller
    /// in advance — it is reported in
    /// [`crate::server::MutationOutcome::assigned`], at the same position
    /// as this op in the batch.
    Insert {
        /// The value to write, `v ∈ V = [0,p)^w`. Must not be the
        /// all-zero record, which stands for `⊥`.
        value: Vec<u32>,
    },
    /// `insert(j, v)` at a caller-chosen slot `j`: `j` must be `< N̂` (the
    /// deployment's capacity *before* this batch — never a slot a
    /// same-batch `Insert` overflow would create) and currently empty.
    InsertAt {
        /// The slot to fill.
        slot: u32,
        /// The value to write; same constraint as [`IncOp::Insert`].
        value: Vec<u32>,
    },
    /// `update(j, v)`: `j` must currently be filled.
    Update {
        /// The slot to overwrite.
        slot: u32,
        /// The new value; same constraint as [`IncOp::Insert`].
        value: Vec<u32>,
    },
    /// `delete(j)`: `j` must currently be filled; writes the all-zero
    /// record, which the client decodes back to `⊥` (a `delete` is thus
    /// an `update` back to `⊥`, needing no algorithm of its own — paper
    /// §3.2).
    Delete {
        /// The slot to empty.
        slot: u32,
    },
}
