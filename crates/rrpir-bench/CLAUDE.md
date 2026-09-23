# CLAUDE.md — rrpir-bench

Purpose: every benchmark binary the paper's numbers depend on (§8, §9), the
shared paper-constants module, and the CSV-to-report generator. Depends on
all five protocol crates plus `segmented-cuckoo`.

Planned modules (master plan §3.1, §6): `configs` (the paper's config
matrix: `frodo-16`, `frodo-18`, `simple-18`, `simple-20`, small-record
variants); shared bench helpers; one binary group per table (N0, T1, F1, F2,
T3, T4, T5, T6); `report` (CSV → Markdown/LaTeX under `results/report/`).

Invariants to keep:
- `autobenches = false` until S6 declares bench targets explicitly — do not
  flip it back on speculatively.
- Every bench binary is `clap`-parsed and writes CSV under `results/<id>` (or
  the path `scripts/lib.sh` derives); never print results only to stdout.
- Measured code stays single-threaded and non-SIMD; a `*_parallel` setup
  path is only ever a preamble, never the timed operation.
- No `unsafe`.
