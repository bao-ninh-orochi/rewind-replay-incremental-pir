# rrpir-bench

Benchmark binaries for every paper table, the shared paper-constants module,
and (not yet implemented) a CSV to report generator. Depends on all five
protocol crates plus `segmented-cuckoo`.

Paper section: Sec. 8 (Table 1, Rewind-vs-patch, epoch/staleness curves, pin
policy), Sec. 9 (time travel, incremental, `eth_getBalance`). The
authoritative list of every number and its ID is `docs/paper-numbers.md`.

## Status

Infrastructure, the analytic paper constants (`N0`), and the base-scheme half
of Table 1 (`t1_lwe_ops`) are implemented. Every other bench target exists as
a stub (prints `<bench>: not implemented yet` and exits 0) so
`crates/rrpir-bench/Cargo.toml` already declares the full set of `[[bench]]`
targets; later work replaces one stub's file at a time.

## Quick start

```console
$ scripts/n0-constants.sh                        # analytic constants (N0)
$ scripts/t1-costs.sh --config dev-frodo          # base-scheme costs, seconds
$ scripts/smoke.sh                                # every bench, tiny configs
```

`scripts/bench.sh <bench> --config <name> [flags...]` runs one bench at one
config; every binary's own `--help` lists its defaults. Results land under
`results/<bench>.csv` (`RRPIR_RESULTS_DIR` overrides).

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
| `workload` | seeded synthetic records and change sets |
| `bin/paper_constants` | prints/records `N0` |
| `benches/t1_lwe_ops` | the base-scheme half of Table 1 |
