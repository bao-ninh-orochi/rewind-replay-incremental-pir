# CLAUDE.md — rrpir-timetravel

Purpose: the time-travel layer (§6) — server `VersionArchive` (retention),
client `ArchiveIndex` (running sums `P_{j,κ}(t)`), and `TimeTravelClient`
(as-of query, history, retention, moved pins), generic over the small
`IndexReader` trait so Theorem 6.1 applies uniformly to §4's construction and
to `rrpir-iipir` (§5) over it.

Planned modules (master plan §3.1): `VersionArchive`; `ArchiveIndex`;
`TimeTravelClient::{finish_as_of, history, prune_before}`.

Invariants to keep:
- `TimeTravelClient<C: IndexReader>` must stay generic over the reader trait
  — never special-cased to one concrete index type — that genericity is what
  makes Theorem 6.1 apply to both §4 and §5.
- As-of Replay uses the client's live `F` plus two archive lookups
  (`F_{t̄→t}[i] = F_{t̄→k}[i] − (P_k[i] − P_t[i])`), not a stored `P(t̄)`;
  retention is independent of the pin.
- Privacy is structural: the target version `t` is an argument only of the
  local finishing step (`finish_as_of`); `query(i)` must never see it.
- `rrpir-iipir` stays a dev-dependency only (used to test genericity), never
  a runtime dependency of this crate.
- No `unsafe`; measured code stays single-threaded, non-SIMD.
