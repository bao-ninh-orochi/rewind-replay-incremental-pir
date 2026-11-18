# rrpir-bench

Benchmark binaries for every paper table, the shared paper-constants module,
and the CSV-to-report generator. Depends on all five protocol crates plus
`segmented-cuckoo`.

Paper section: Sec. 8 (Table 1, Rewind-vs-patch, epoch/staleness curves, pin
policy), Sec. 9 (time travel, incremental, `eth_getBalance`). The
authoritative list of every number, its ID, and the columns the report
renders is `docs/paper-numbers.md`.

## Status

Complete: infrastructure, the analytic paper constants (`N0`), both halves
of Table 1 (`t1_lwe_ops`, `t1_staleness_ops`), the epoch comparison
(`f1_epoch`), the staleness curve (`f2_staleness_curve`), the pin-policy
comparison (`t5_pin_policy`), the time-travel cost (`t3_timetravel`), the
incremental-index cost (`t4_incremental`), the `eth_getBalance` application
(`t6_eth`), and the report generator (`report`) that turns every CSV into
`results/report/{summary.md,tables.tex}`.

## Quick start

```console
$ scripts/n0-constants.sh                        # analytic constants (N0)
$ scripts/t1-costs.sh --config dev-frodo          # base + staleness costs, seconds
$ scripts/f1-epoch.sh --config dev-frodo          # epoch comparison, seconds
$ scripts/f2-staleness.sh --config dev-frodo      # staleness curve, seconds
$ scripts/t3-timetravel.sh --config dev-frodo     # time-travel cost, a fraction of a second
$ scripts/t4-incremental.sh --config dev-frodo    # incremental cost, seconds
$ scripts/t5-pin-policy.sh --config dev-frodo     # pin-policy comparison, well under a second
$ scripts/t6-eth.sh --config dev-simple           # eth_getBalance across history, well under a second
$ scripts/t7-trace.sh --config dev-simple         # the real-trace workload on the generated dev trace, seconds
$ scripts/report.sh                               # CSVs -> results/report/{summary.md,tables.tex}
$ scripts/smoke.sh                                # every bench, tiny configs
$ scripts/reproduce-all.sh --dev                  # the whole pipeline above, dev scale, minutes
$ scripts/reproduce-all.sh                        # the whole pipeline at paper scale -- hours; see REPRODUCIBILITY.md
```

`scripts/bench.sh <bench> --config <name> [flags...]` runs one bench at one
config; every binary's own `--help` lists its defaults. Results land under
`results/<bench>.csv` (`RRPIR_RESULTS_DIR` overrides). The paper configs for
`f1_epoch`/`f2_staleness_curve`/`t5_pin_policy`/`t4_incremental`/`t6_eth`
take noticeably longer than their `dev-*` counterparts (each bench's own
module doc states why and gives an expected order of magnitude) — the
`dev-*` configs are for a fast correctness check, not for numbers that go in
the paper; see the root [`REPRODUCIBILITY.md`](../../REPRODUCIBILITY.md) for
the measured wall-clock of the one full paper-scale run this repository's
history records.

## Module map

| Module | Contents |
|---|---|
| `cli` | `CommonArgs` (the flags every bench binary shares) and the shared stub body |
| `configs` | `PaperConfig`, the paper's config matrix |
| `constants` | Proposition 4.6 / Sec. 9 analytic constants (`N0`) |
| `csv` | `CsvSink`, one schema-checked CSV file per bench |
| `env` | `RunMeta`, the `git_commit`/`machine` provenance columns |
| `error` | `BenchError` |
| `eth_trace` | the CANS-deployment comparison columns (`touched_cells`, `delta_bytes`) of the T6 mainnet trace |
| `measure` | `measure`/`Stats`, the warm-up-then-repeat timing harness |
| `report` | `build_report`, the CSV-to-Markdown/LaTeX report generator |
| `staleness_build` | exact-count batch construction and incremental support growth (`GrowingStaleness`, `log_grid`) — used by `t1_staleness_ops`, `f1_epoch`, `f2_staleness_curve`, `t3_timetravel` |
| `t5_sim` | the pure combinatorial pin-policy simulator and the whole-state offline-optimum DP — used by `t5_pin_policy` and `t7_trace` |
| `cell_sim` | the per-cell break-even rule `BE(θ)` and the per-cell offline optimum, checked against the real client |
| `sim_rows` | the policy-table CSV columns T5 and T7's ops mode share |
| `ethdiff` | the `ETHDIFF1` balance-change trace of T7: validating loader, dev generator, query schedule |
| `t7_replay` | T7 clock/archive: a block of changed accounts as real database updates |
| `workload` | seeded synthetic records and change sets |
| `bin/paper_constants` | prints/records `N0` |
| `bin/report` | thin CLI over `report::build_report` |
| `benches/t1_lwe_ops` | the base-scheme half of Table 1 |
| `benches/t1_staleness_ops` | the staleness-update half of Table 1: `DBMutation`, `StalenessUpdate`, `Rewind`, `Replay`, patch costs |
| `benches/f1_epoch` | client work over an epoch vs queries per epoch |
| `benches/f2_staleness_curve` | per-query client cost vs staleness `c` |
| `benches/t3_timetravel` | time travel: `t`-independent server cost, client as-of overhead, history, archive storage |
| `benches/t4_incremental` | incremental insert/update/delete throughput, resize amortization, growth without a new hint |
| `benches/t5_pin_policy` | the pin-moving policies vs the offline optimum |
| `benches/t7_trace` | the real-trace workload: policies (ops mode), real-client clock, version archive (`docs/t7-trace.md`) |
| `benches/t6_eth` | `eth_getBalance` across history: the CANS 2026 mainnet window replayed through the time-travel keyword PIR |

`t3_timetravel`'s `archive_point_payload_bytes` column is the payload of
the stored `(version, running-sum)` points only (`ArchiveIndex::memory_bytes()`),
excluding the client-side index's hash-map overhead — its resident memory
is larger.

T2 (Rewind vs. patch) and F1's paper-bound comparison have no bench binary
of their own: `report` derives T2 from `t1_staleness_ops.csv`, and reads
F1's `ratio_vs_patch_every_batch`/`paper_bound_q_plus_1_over_n` columns
(already computed by `f1_epoch`) straight through. See `docs/paper-numbers.md`
for exactly which columns every ID's report table shows.
