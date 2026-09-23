#![warn(missing_docs)]
//! Incremental index PIR (IIPIR): growable databases over a UIPIR.
//!
//! Implements the paper's §5: the all-zero `⊥` slot, valid batches applied in
//! order, smallest-free-slot allocation, resizing by doubling (Proposition
//! 5.2), and growth without a new hint (Remark 5.3). Theorem 5.1 ("the
//! reduction uses only the interface of a UIPIR") is enforced structurally:
//! this crate reaches `rrpir-uipir` only through its public API.
//!
//! Planned modules (populated in S3): `IncOp` / `IncBatch`; `IncServer`
//! (`resize`, `grow`); `IncClient`.
