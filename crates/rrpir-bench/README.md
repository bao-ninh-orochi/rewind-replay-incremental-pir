# rrpir-bench

Benchmark binaries for every paper table, the shared paper-constants module,
and (not yet implemented) a CSV to report generator. Depends on all five
protocol crates plus `segmented-cuckoo`.

Paper section: Sec. 8 (Table 1, Rewind-vs-patch, epoch/staleness curves, pin
policy), Sec. 9 (time travel, incremental, `eth_getBalance`). The
authoritative list of every number and its ID is `docs/paper-numbers.md`.

## Status

Infrastructure, the analytic paper constants (`N0`), both halves of Table 1
(`t1_lwe_ops`, `t1_staleness_ops`), the epoch comparison (`f1_epoch`), the
staleness curve (`f2_staleness_curve`), the pin-policy comparison
(`t5_pin_policy`), the time-travel cost (`t3_timetravel`), and the
incremental-index cost (`t4_incremental`) are implemented. `t6_eth` still
exists as a stub (prints `<bench>: not implemented yet` and exits 0) so
`crates/rrpir-bench/Cargo.toml` already declares the full set of `[[bench]]`
targets; later work replaces that stub's file.

## Quick start

```console
$ scripts/n0-constants.sh                        # analytic constants (N0)
$ scripts/t1-costs.sh --config dev-frodo          # base + staleness costs, seconds
$ scripts/f1-epoch.sh --config dev-frodo          # epoch comparison, seconds
$ scripts/f2-staleness.sh --config dev-frodo      # staleness curve, seconds
$ scripts/t3-timetravel.sh --config dev-frodo     # time-travel cost, a fraction of a second
$ scripts/t4-incremental.sh --config dev-frodo    # incremental cost, seconds
$ scripts/t5-pin-policy.sh --config dev-frodo     # pin-policy comparison, well under a second
$ scripts/smoke.sh                                # every bench, tiny configs
```

`scripts/bench.sh <bench> --config <name> [flags...]` runs one bench at one
config; every binary's own `--help` lists its defaults. Results land under
`results/<bench>.csv` (`RRPIR_RESULTS_DIR` overrides). The paper configs for
`f1_epoch`/`f2_staleness_curve`/`t5_pin_policy`/`t4_incremental` take
noticeably longer than their `dev-*` counterparts (each bench's own module
doc states why and gives an expected order of magnitude) — the `dev-*`
configs are for a fast correctness check, not for numbers that go in the
paper.

## Module map

| Module | Contents |
|---|---|
| `cli` | `CommonArgs` (the flags every bench binary shares) and the shared stub body |
| `configs` | `PaperConfig`, the paper's config matrix |
| `constants` | Proposition 4.6 / Sec. 9 analytic constants (`N0`) |
| `csv` | `CsvSink`, one schema-checked CSV file per bench |
| `env` | `RunMeta`, the `git_commit`/`machine` provenance columns |
| `error` | `BenchError` |
| `measure` | `measure`/`Stats`, the warm-up-then-repeat timing harness |
| `staleness_build` | exact-count batch construction and incremental support growth (`GrowingStaleness`, `log_grid`) — used by `t1_staleness_ops`, `f1_epoch`, `f2_staleness_curve`, `t3_timetravel` |
| `t5_sim` | the pure combinatorial pin-policy simulator and the offline-optimum DP — used by `t5_pin_policy` |
| `workload` | seeded synthetic records and change sets |
| `bin/paper_constants` | prints/records `N0` |
| `benches/t1_lwe_ops` | the base-scheme half of Table 1 |
| `benches/t1_staleness_ops` | the staleness-update half of Table 1: `DBMutation`, `StalenessUpdate`, `Rewind`, `Replay`, patch costs |
| `benches/f1_epoch` | client work over an epoch vs queries per epoch |
| `benches/f2_staleness_curve` | per-query client cost vs staleness `c` |
| `benches/t3_timetravel` | time travel: `t`-independent server cost, client as-of overhead, history, archive storage |
| `benches/t4_incremental` | incremental insert/update/delete throughput, resize amortization, growth without a new hint |
| `benches/t5_pin_policy` | the pin-moving policies vs the offline optimum |

`t3_timetravel`'s `archive_point_payload_bytes` column is the payload of
the stored `(version, running-sum)` points only (`ArchiveIndex::memory_bytes()`),
excluding the client-side index's hash-map overhead — its resident memory
is larger.
