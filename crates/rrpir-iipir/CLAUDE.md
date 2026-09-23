# CLAUDE.md — rrpir-iipir

Purpose: the incremental index PIR layer (§5) — slots, the all-zero `⊥`
value, valid batches applied in order, smallest-free-slot allocation, resize
by doubling (Prop 5.2), and growth without a new hint (Rem 5.3).

Planned modules (master plan §3.1): `IncOp`/`IncBatch`; `IncServer` (`resize`,
`grow`); `IncClient`.

Invariants to keep:
- Reach `rrpir-uipir` **only** through its public API — this is what makes
  Theorem 5.1 ("the reduction uses only the interface of a UIPIR") hold
  structurally rather than by convention. Never reach into `rrpir-uipir`
  internals even where it would be convenient.
- Batch validity is checked in order and atomically: reject the whole batch
  rather than applying a prefix.
- Resizing keeps existing slots' contents and hint validity (Prop 5.2);
  growth must not require a fresh hint download (Rem 5.3).
- No `unsafe`; measured code stays single-threaded, non-SIMD.
