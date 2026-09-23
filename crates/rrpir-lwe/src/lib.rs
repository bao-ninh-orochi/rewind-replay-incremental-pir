#![warn(missing_docs)]
//! Base LWE index-PIR schemes: FrodoPIR and SimplePIR, one engine.
//!
//! Implements the paper's §4.1 `Setup / Query / Answer / Recover` (Fig. 3) as
//! a single engine generic over the scheme (layout `ℓ`, secret/error
//! distributions `χ_s, χ_e`, LWE dimension `n`, noise bound), plus the
//! entry-level hint patch (`H[:,x] += γ·A[:,r]`, Eq. 2 — the incremental
//! baseline this paper's Rewind is measured against in `rrpir-uipir`),
//! parallel setup, FrodoPIR-style query/decode precomputation, and
//! noise-budget-driven parameter selection.
//!
//! Planned modules (populated starting in S1): the `LweScheme` trait and its
//! `Frodo` / `Simple` implementations; `Layout` / `Database` / `PublicMatrix`
//! (stored transposed, expanded column by column from a ChaCha20 seed) /
//! `Hint`; samplers; the shared blocked matvec kernel; `patch_hint`;
//! `pir_params` (noise-budget selection, ported from IKPIR).
