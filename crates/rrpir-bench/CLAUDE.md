# CLAUDE.md — rrpir-bench

Purpose: every benchmark binary the paper's numbers depend on (Sec. 8, Sec.
9), the shared paper-constants module, and (not yet implemented) the
CSV-to-report generator. Depends on all five protocol crates plus
`segmented-cuckoo`.

Modules: `configs` (the paper's config matrix: `frodo-16`, `frodo-18`,
`simple-18`, `simple-20`, `frodo-16-32B`, `simple-20-32B`, `dev-frodo`,
`dev-simple`), `cli` (`CommonArgs` + the not-yet-implemented-bench stub
body), `csv` (`CsvSink`), `env` (`RunMeta`), `error` (`BenchError`),
`measure` (`measure`/`Stats`), `workload` (seeded records/change sets),
`constants` (`N0`). One binary group per paper-number ID
(`docs/paper-numbers.md`); `report` (CSV to Markdown/LaTeX under
`results/report/`) is future work.

Invariants to keep:

- `autobenches = false`; every bench target is declared explicitly in
  `Cargo.toml`, including a not-yet-implemented one (a stub calling
  `rrpir_bench::cli::run_stub`) — so a later change only ever replaces one
  target's file.
- Every bench binary is `clap`-parsed (flattens `cli::CommonArgs`) and writes
  CSV via `csv::CsvSink` under `results/<bench>.csv` (or the path
  `scripts/lib.sh`'s `RRPIR_RESULTS_DIR` sets); never print a measured number
  only to stdout.
- Timed regions contain only the named operation; setup, data generation, and
  (for a client measurement) the server's answer stay outside the timer.
  Warm-up then `reps` repetitions (`measure::measure`); report
  median/mean/min/max/stddev; `std::hint::black_box` inputs and outputs.
  Measured code stays single-threaded and non-SIMD — a `*_parallel` setup
  path from `rrpir-lwe` is only ever an untimed preamble, never the timed
  operation (the one documented exception is `t1_lwe_ops`'s `setup_s`, which
  is timed but runs exactly once — see that file's module docs).
  Every client-side bench self-checks one decode per config, outside the
  timer, and aborts (`assert_eq!`) on mismatch.
- No `unsafe`. In particular, never call `std::env::set_var`/`remove_var`
  (they are `unsafe fn` on this toolchain and forbidden by
  `unsafe_code = "forbid"` besides) — a module that reads an env var
  (`csv::results_dir`, `env::RunMeta::from_env`) is a thin wrapper over an
  explicit-argument inner function, so its logic has a unit test that never
  touches the process environment.
- `configs::PaperConfig::resolve` is the only place a config's shape
  (`pb`/`w`/`ell`/`rho`/`omega`) is derived, always through
  `rrpir_lwe::index_pir_params` — never hand-typed, in this crate or in
  `scripts/lib.sh` (which mirrors only the config *names*, for `--config`
  validation and sweeps, never a shape).
