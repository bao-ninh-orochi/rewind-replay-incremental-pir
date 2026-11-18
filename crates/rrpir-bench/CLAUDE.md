# CLAUDE.md — rrpir-bench

Purpose: every benchmark binary the paper's numbers depend on (Sec. 8, Sec.
9), the shared paper-constants module, and the CSV-to-report generator.
Depends on all five protocol crates plus `segmented-cuckoo`.

Modules: `configs` (the paper's config matrix: `frodo-16`, `frodo-18`,
`simple-18`, `simple-20`, `frodo-16-32B`, `simple-20-32B`, `dev-frodo`,
`dev-simple`), `cli` (`CommonArgs` + the not-yet-implemented-bench stub
body), `csv` (`CsvSink`), `env` (`RunMeta`: `git_commit`, `machine`, and `build` from `RRPIR_BUILD_TAG`, the compiler-configuration tag of `scripts/build-variants.sh` — a label only, the code is identical across builds), `error` (`BenchError`),
`eth_trace` (`parse_trace_comparisons`, the CANS-deployment comparison
columns of the T6 mainnet trace), `ethdiff` (T7's `ETHDIFF1` balance-change trace: a
validating loader (a trace file is caller input: typed `BenchError::TraceFormat`),
the dev generator, the query schedule and the event list the simulators read), `measure`
(`measure`/`measure_batched`/`measure_sequential`/`Stats`, and `CacheEvictor`,
the untimed cache-eviction pass `f1_epoch` runs before each timed `finish`),
`report` (`build_report`, `Table`/`Row`/`CsvSource` — the CSV-to-report
generator), `staleness_build` (exact-count batch
construction and incremental support growth — `Spread`, `k_cells_batch`,
`full_record_batch`, `GrowingStaleness`, `log_grid`, and the `hotset` workload's `HotSet`/`hot_k_cells_batch`; used by
`t1_staleness_ops`/`f1_epoch`/`f2_staleness_curve`), `t5_sim` (the pure
combinatorial pin-policy simulator and whole-state offline-optimum DP — `Trace`/`Ev`,
the named trace generators, `Model` (`n`, `ℓ`, unit `weight`, touch model), `Price`,
`simulate_policy`, `opt_dp`), `cell_sim` (the per-cell rule `BE(θ)`, the per-cell
offline optimum, `Rule`/`simulate_rule`, the storage `Guard` and its two refills; the guard is outside the
competitive model, so the optima stay unguarded, and `simulator_agrees_with_the_real_client_under_the_guard`
checks it against `rrpir_uipir::StorageGuard`), `sim_rows` (the policy-table columns T5 and
T7's ops mode share; `PriceArgs`); used by `t5_pin_policy`/`t7_trace`), `workload` (seeded records/change sets), `constants`
(`N0`). One binary group per paper-number ID (`docs/paper-numbers.md`).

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
  Warm-up, then a *calibrated* batch of repeatable calls timed together and
  divided back out (`measure::measure`/`measure_batched`) — calibration
  grows the batch size until one batch spans at least `measure::MIN_SAMPLE_NS`
  (10 µs), so a report never quantizes to an exact multiple of the platform
  timer's own tick (41.67 ns on Apple Silicon; a full run once produced
  `replay`/small-`c` `rewind` medians that were exact tick multiples,
  including `0.0`) — or, for an operation that cannot be called an unbounded
  number of times (it consumes a pre-built sequence or advances state
  irreversibly), exactly `warmup+reps` individual calls via
  `measure::measure_sequential` instead. Either way: report
  median/mean/min/max/stddev; `std::hint::black_box` inputs and outputs (and,
  for a mutate-in-place scratch buffer whose timed op's return value does
  not itself depend on the buffer's contents, the buffer too — see
  `measure`'s own module docs). Measured code stays single-threaded and
  non-SIMD — a `*_parallel` setup path from `rrpir-lwe` is only ever an
  untimed preamble, never the timed operation (the one documented exception
  is `t1_lwe_ops`'s `setup_s`, which is timed but runs exactly once — see
  that file's module docs). Every client-side bench self-checks one decode
  per config, outside the timer, and aborts (`assert_eq!`) on mismatch.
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
- A bench that needs a batch changing an exact number of cells (T1, F1, F2)
  builds it through `staleness_build`, which bumps each chosen cell's
  *current* value by one (mod `p`) rather than drawing a fresh random value —
  a real change is guaranteed by construction, never left to the low-but
  -nonzero chance that a random value collides with the old one. Do not
  replace this with `workload`'s plain random generators for an
  exact-count column; they are for T1_lwe_ops-style workloads that only need
  *a* database, not an exact transcript size.
- `t5_sim::simulate_policy` always drives a real, concretely-typed
  `rrpir_uipir::policy` implementation (`Never`/`BreakEven`/`EveryBatch`/
  `BeforeEachQuery`), never a re-implementation of the rule — a ratio T5
  reports is a claim about the shipped code. The per-cell rule has no
  policy trait (it lives in `Client::finish_counted`), so `cell_sim`
  restates it; `cell_sim`'s `simulator_agrees_with_the_real_client` test
  runs the real client and the simulator on one event stream and demands
  identical rent and settled-cell counts — keep it passing when either side
  changes. Whole-state code uses net semantics (a change back to the pinned
  value leaves `F`), per-cell code the stale-until-settled ("cancel-free")
  model of N1 R2, in which the real `BE(θ)` counts survive an `F` entry
  cancelling (the real client makes the same decisions and pays no more);
  the `semantics` column says which. Costs are in cells times `Model::weight`
  (T7 aggregates the `k` cells of an account into one unit). `t5_sim::opt_dp`'s inner loop
  uses a generation-tagged `Vec`, not a `HashMap`/`HashSet`, purely for
  performance at paper-scale trace lengths (`T` in the tens of thousands);
  keep any future change to that function's asymptotics in mind before
  reverting to a simpler-looking hash-based version.
- `n` (the LWE dimension) never shrinks for a `dev-*` config — only the
  database shape (`num_records`/`record_bits`) does. A bench whose cost is
  driven by `n` independent of the database size (a hint patch's
  `Theta(n*c)`, `t5_sim`'s `Theta(T^2)` over up to `4n` queries, `f1_epoch`'s
  `EveryBatch` patching `Theta(n*tau*k_cells)` every batch) must shrink its
  *own* parameters for a `dev-*` config name (see `f1_epoch::EpochShape`/
  `Q_VALUES_DEV`, `t5_pin_policy`'s `--q-max` default) rather than assume
  `--config dev-*` alone makes it fast — `scripts/smoke.sh` calls every
  bench exactly the same way, with no extra flags, so the bench itself is
  the only place such a reduction can live. `t4_incremental`'s `resize`/
  `append-rows` sub-experiments follow the same rule from the other
  direction: their own capacity (`C0`) is independent of `--config`'s `N`,
  but they still reuse `--config`'s `record_bits` (so a `dev-*` config's
  small `record_bits` keeps `w`, and hence the noise-budget-driven
  `plaintext_bits`, small even as their own capacity grows well past the
  config's own `N`).
- `TimeTravelClient::move_pin_by_patch`  always moves
  the pin to the caller's *current* version — there is no way to move it
  to an arbitrary earlier version directly. `t3_timetravel` lands a pin at
  a specific earlier version by interleaving: apply transcripts up to that
  version, patch, then apply the rest. `TimeTravelClient` also exposes no
  accessor for its own internal `ArchiveIndex` (only `reach()`); a bench
  needing `points()`/`memory_bytes()` (`t3_timetravel`'s archive columns)
  feeds a second, bench-owned `ArchiveIndex` the same transcripts purely
  for instrumentation, never for `finish_as_of`/`history` themselves.
- `rrpir_iipir::IncServer` exposes no database accessor (no `db()`/
  `inner()`, unlike `rrpir_uipir::Server`), and its `setup` always calls
  the *serial* `rrpir_lwe::setup` internally (no `setup_parallel`-backed
  constructor exists). A bench needing "the current value of a slot" (to
  build a batch that changes every one of a record's cells, as
  `staleness_build`'s bump trick does for a UIPIR `Database`) must track
  it itself in a shadow structure (`t4_incremental`); a bench measuring
  `IncServer::setup` at paper scale pays that serial cost with no
  workaround, documented in the module's "Expected wall-clock".
- `report`'s per-ID column lists (`report.rs`'s `*_COLUMNS` constants) are
  the *only* link between a bench's CSV schema and what the report shows —
  a plain `(lookup name, display label)` string pair, never a compile-time
  reference to the writing bench's `HEADER` constant (the two crates'
  boundary here is a CSV file, not a Rust type). Renaming or removing a
  column in a bench's `HEADER` does not fail the build; it silently turns
  into a column of `-` in every report row. When you rename a CSV column,
  grep `report.rs` for its old name and update the matching constant in
  the same commit; when you add a load-bearing column, consider whether a
  report table should show it too (`docs/paper-numbers.md`'s "Output
  columns" section is the checklist).
- `report::build_report` never fails and never panics: a missing CSV is
  "not run", a malformed one (wrong header, short row) is an inline error
  for *that* section only. Keep it that way when touching `report.rs` —
  one bad CSV must never blank the other eight sections of a report a
  multi-hour paper-scale run just produced.
- T2 (Rewind vs. patch) has no CSV of its own; `report::derive_t2` builds
  it from `t1_staleness_ops.csv`'s Phase A (`update_kind`) and Phase B
  (`spread`) rows. Its `Q*` column reads the plan's `maintain` term as
  Phase A's `staleness_apply_median_ns`, joined by `spread=records ↔
  update_kind=full-record` / `spread=uniform ↔ update_kind=k-cells` — an
  interpretation of an underspecified formula, not a value read verbatim
  from a column (see `report.rs`'s module docs before changing it).
