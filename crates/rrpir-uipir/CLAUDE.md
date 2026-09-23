# CLAUDE.md — rrpir-uipir

Purpose: the updatable index PIR layer (§3.2, §4) — transcripts + codec,
`DBMutation`, the staleness map `F`, `StalenessUpdate`, `Rewind` (Lemma 4.1),
`Replay` (Lemma 4.3), `Server`/`Client`, pin moves and policies (§8.2), row
growth hooks (Remark 5.3), and the `IndexReader` trait `rrpir-timetravel` is
generic over (Theorem 6.1).

Planned modules (master plan §3.1): `Transcript`/`TranscriptEntry` + codec
(compact gap/zigzag-varint); `Staleness` (sparse, grouped by record); `rewind`
/ `replay` free functions; `Server`/`Client`; `policy::{PinPolicy, BreakEven}`;
`IndexReader`.

Invariants to keep:
- Transcripts name records and cells `(j, κ, γ)`, never matrix positions
  (layout-independent across `rrpir-iipir` resizes). Canonical order: sorted
  by `(j, κ)`, net change per batch, entries with `γ = 0` dropped.
- `Staleness` `F` is never reduced mod `p`; every update checks `|F| < p`.
- Trust boundary (ONR-005): server validates a whole batch before applying
  any of it (atomic); client validates transcripts (ranges, ordering,
  duplicates, `γ≠0`, `|γ|<p`, version sequence) and answers (length,
  version). Malformed input is a typed error, never a panic or partial state.
- `Theorem 5.1` depends on `rrpir-iipir` reaching this crate only through its
  public API — never widen the surface `rrpir-iipir` needs informally.
- No `unsafe`; measured code stays single-threaded, non-SIMD.
