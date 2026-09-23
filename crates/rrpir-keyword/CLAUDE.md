# CLAUDE.md — rrpir-keyword

Purpose: time-travel keyword PIR (§7) over the KV-SCF (`segmented-cuckoo`, a
pinned git dependency on `orochi-network/IKPIR` at the paper's baseline
commit), plus the §9 `eth_getBalance` workload built on it.

Planned modules (master plan §3.1): `KeywordServer`; `KeywordClient`;
`workload` (eth_getBalance).

Invariants to keep:
- `segmented-cuckoo` stays pinned to the exact git `rev` recorded in the
  workspace manifest (master plan D7); bump it deliberately, in its own PR,
  after an API check.
- Theorem 7.1 covers present/absent keys, relocations, and the rebuild
  boundary — tests must cover all three, not just present-key lookups.
- The eth workload is trace-driven (CANS 2026 mainnet per-block counts) with
  synthetic keys/values; the trace file must carry its provenance.
- No `unsafe`; measured code stays single-threaded, non-SIMD.
