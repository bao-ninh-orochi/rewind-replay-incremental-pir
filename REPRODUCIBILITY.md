# Reproducibility

Every number the paper needs (`docs/paper-numbers.md`) is produced by a script under
`scripts/`, writing CSV under `results/` (git-ignored), turned into paper-ready tables by
`scripts/report.sh` (`results/report/summary.md`, `results/report/tables.tex`). This document
maps each paper-number ID to its command, CSV, columns, and the wall-clock and peak memory this
repository's one full paper-scale run measured — so a later run is never mistaken for a hang,
so a swap-inducing memory regression can be caught before it corrupts a measurement (see
"Memory" below), and so the numbers here are traceable back to the exact commit and machine
that produced them.

**Read this before running anything at paper scale**: several steps take from minutes to a
few hours (`t1-costs.sh`'s `simple-20` config alone runs `Setup` on the order of `10^12`
multiply-adds). Every script prints its own progress; `reproduce-all.sh` additionally prints
each step's expected wall-clock before it starts.

## Honesty notes (read these too)

- **These are development-machine numbers**, not the reference server's. The exact figures in
  this document, and any figure derived from them (e.g. a paper table drafted from
  `results/report/summary.md`), should be **re-measured on the reference server** before they
  go in the paper as final numbers. `docs/bench-machine.md` names the machine; every CSV row
  also carries its own `machine` column, so a number is never separated from the hardware that
  produced it.
- **Single-sample columns.** Most timed columns are a `median`/`mean`/`min`/`max`/`stddev`
  five-number summary over several repetitions (`crate::measure`). A few are not, because the
  operation they measure cannot be meaningfully repeated in place (it advances state, or is
  simply too expensive to repeat): `t1_lwe_ops`'s `setup_s` (`Setup`, run once — the paper
  claims only its asymptotic cost); `t4_incremental`'s `resize` row (`setup_s_total`, the sum
  over a doubling-growth run) and `append-rows` row (`grow_server_ns`/`grow_client_ns`, one
  row-growth event); `t6_eth_blocks.csv`'s per-block `server_apply_ns`/`client_apply_ns` (every
  block has a different op mix and starting state, so "repeating block *b*" would not repeat
  the same work). These are called out again in the per-ID sections below.
- **T6's store is scaled down.** The CANS 2026 deployment's own store holds `2.05·10^8`
  accounts in `2^28` slots (a 23.6 GB store); this does not fit a 16 GiB development machine,
  so `t6-eth.sh` defaults to `2^22` slots (`--slots` overrides) at the same measured fill
  fraction. **Store-size independent** (unaffected by the scale-down): transcript entries and
  bytes per block, and client `StalenessUpdate` per block — these depend only on the trace's
  own op counts and the KV-SCF geometry, not on how many buckets the store has. **Store-size
  dependent**: hint bytes, query/answer bytes and time, and any as-of/history query cost — all
  scale with the number of segments/rows the store's slot count implies. `t6_eth.rs`'s own
  module docs and the bench's own stdout state this at every run.
- **The eth workload's balance model is calibrated, not measured.** The mainnet trace
  (`crates/rrpir-bench/data/cans2026-mainnet-window.csv`) carries only per-block
  insert/update/delete *counts* from the CANS 2026 deployment, never real balances or
  per-account deltas (addresses and values are synthetic throughout, `data/PROVENANCE.md`).
  `rrpir_keyword::workload::BalanceModel` draws a log-uniform initial balance on insert and a
  small, log-uniform-magnitude, signed delta on update, calibrated so the mean transcript
  entries per block over the full 959-block window lie within ±5% of the CANS 2026
  deployment's own mean `touched_cells` per block (`3,559.5`) — the default exponents achieve
  ~0.995-0.998, comfortably inside that band. The exponents swept to reach it and the achieved
  ratios are recorded in `BalanceModel`'s own rustdoc ("Calibration" section,
  `crates/rrpir-keyword/src/workload/generator.rs`); `t6_eth_blocks.csv`'s and `t6_eth.csv`'s
  `balance_model` column records exactly which parameters produced a given row, so a later
  re-calibration is checkable against this file's own history.

## Memory: what a step needs, and how this run was validated

**Peak RSS per step** (measured, this machine): N0 7 MiB, **T1 8.61 GiB**, F1 3.05 GiB, F2
4.97 GiB, T3 4.03 GiB, **T4 6.37 GiB**, T5 46 MiB, T6 3.38 GiB, report 7 MiB. T1 is the
largest: at `simple-20` (`rho=omega=2^15`) it keeps two live `Database`+`PublicMatrix`+`Hint`
sets at once (the pristine `base` and the server's own mutable `cloned`, ~4.3 GiB each) — an
inherent requirement of the bench's design (the server needs a copy it can mutate, independent
of `base`, which `patch_hint`'s shared-matrix measurements still reference), not a bug. A
16 GiB development machine has headroom for this; a smaller machine should watch T1 and T4
specifically.

**How a run like this is validated — major page faults, not global `vm.swapusage`, plus (on
macOS) the memory compressor's own decompression count.** This project's history includes two
real bugs where a bench pooled `warmup+reps` large clones (a full `Client`, or later a `Hint`)
ahead of a timed loop, so all of them were alive at once; at paper scale this did not fit in
memory, and the resulting swap I/O corrupted the timed measurement itself (`patch_ns_per_cell`
read 219 µs/cell against 3.7 µs/cell for the identical `patch_hint` kernel on a shared matrix,
in one early run — see the git history of `crates/rrpir-bench/benches/t1_staleness_ops.rs` and
`src/measure.rs`'s `measure_batched` for the fix). After both were fixed, a further run still
showed **global** `vm.swapusage` growing during T1 (`5342 MB` before this run to `6788 MB`
after T1) — but global swap also grows when macOS pages out *other*, unrelated idle
applications to make room for a legitimately large process; that never touches the bench's own
timed regions. The criterion that actually answers "did paging corrupt this step's own
measurements" is that **process's own major page faults** (`ru_majflt` — pages *it* had to read
back from disk, as opposed to "page reclaims"/`ru_minflt`, soft faults that never touch disk),
which `/usr/bin/time -l` reports on the "page faults" line and `reproduce-all.sh` logs (and
warns on, past 1000) for every step. This remains the whole criterion on Linux.

A third incident (S8 finding F-A1) showed major faults are not the whole story on macOS: a
bench that kept a fully-copied `records` buffer alive for no further use (dead weight the size
of the whole database — 4.3 GB at `simple-20`) pushed `t1_lwe_ops`'s Answer from a 125 ms probe
that built only the database to 940–973 ms, with major faults staying at just **31** — because
macOS's memory compressor decompresses a page back into RAM *without* that being a major fault
(it never touches disk). One reproduction logged 6.77M decompressions and 7.10M compressions
(16 KiB pages, roughly 110 GB through the compressor) around that one run, against an idle
background rate of about 600 decompressions/minute on the same machine. So on macOS,
`reproduce-all.sh` also tracks the global `vm_stat` "Decompressions" delta around each step
(`scripts/lib.sh`'s `vm_decompressions`) and warns if it exceeds `max(10 000, peak_RSS_pages /
10)` — a tenth of the step's own peak RSS having passed through the compressor, floored so an
idle machine's own background rate never trips it. A step whose *only* symptom is a large
decompression delta with major faults still low is exactly the case major-fault counting alone
would have missed. On Linux there is nothing to add: zswap/zram activity there is already
counted as major faults.

**This run's major page faults, per step**: N0 6, **T1 722**, F1 51, F2 270, T3 48, T4 271,
T5 249, T6 52, report 7 — every one comfortably under 1000, despite T1's global-swap growth.
**Every step's timed columns in this run are therefore judged valid**; none needed a re-run.
(For comparison: the two corrupted early runs, before their respective fixes, are not
reflected in any committed CSV or in this document's numbers — only the final, validated run
is.)

## Environment

- Toolchain: pinned by `rust-toolchain.toml` (`1.98.1`).
- Machine: `docs/bench-machine.md` (development machine; re-measure on the reference server for
  final paper numbers).
- Every CSV row also carries `git_commit` (`RRPIR_GIT_COMMIT`, short hash + `-dirty` if the
  worktree had uncommitted changes) and `machine` (`RRPIR_MACHINE`), both set by
  `scripts/lib.sh` — never hand-typed.
- The full paper-scale run this document quotes was made from commit `df0064c84954`.

## Quick check (not a source of paper numbers)

```console
$ scripts/smoke.sh              # every bench + paper_constants at dev-frodo/dev-simple, ~1 minute
$ scripts/reproduce-all.sh --dev  # the full pipeline below, dev scale, a few minutes
```

Both exercise every bench target, the CSV writer, and (the second) the report generator
end to end, at database sizes small enough to finish in minutes — a correctness/plumbing
check, never a source of numbers for the paper.

## One-command reproduction (paper scale)

```console
$ scripts/reproduce-all.sh
```

Runs every ID's own script below, in order, at that script's own paper-scale default config
matrix, then `scripts/report.sh`. Expect **one to a few hours** total (see the per-step
wall-clock below); it prints each step's expected wall-clock before starting it and logs the
measured one to `$RRPIR_RESULTS_DIR/reproduce-all.log`. It is the only job that should be
running on the machine while it runs — every timed region is single-threaded, but the
surrounding process competes for cache and memory bandwidth with anything else active.

A step's failure stops the run immediately. Fix the cause, then re-run that **one** step's own
script directly (e.g. `scripts/t4-incremental.sh`) rather than `reproduce-all.sh` from the top:
every CSV is append-only, so re-running the full pipeline after a partial success would
duplicate the rows the steps before the failure already wrote. To start a clean paper-scale run
over, clear `$RRPIR_RESULTS_DIR` (default `results/`) first.

**`results/` is git-ignored** (`.gitignore`), and a paper-scale run costs on the order of two
hours — once one finishes, copy `results/` (or point `$RRPIR_RESULTS_DIR` at a location outside
the checkout in the first place) somewhere safe *before* running `cargo clean`, switching
branches, tearing down a worktree, or otherwise cleaning the working tree, since none of that
distinguishes a real run's output from throwaway dev-scale test data and nothing tracks it.

## Per-ID reproduction

| ID | Paper location | Command | CSV(s) | Columns (report table) | Measured wall-clock | Peak RSS | Major page faults |
|---|---|---|---|---|---|---|---|
| N0 | §4.4, §8.1, §9 | `scripts/n0-constants.sh` | `n0_constants.csv` | `docs/paper-numbers.md` "Output columns" | 0.48s | 7 MiB | 6 |
| T1 | Table 1 (§8.1) | `scripts/t1-costs.sh` | `t1_lwe_ops.csv`, `t1_staleness_ops.csv` | ″ | 34m35s | 8820 MiB | 722 |
| T2 | §2.3, §4.5, §8.1 | `scripts/report.sh` (derived from T1) | — | ″ | included in `report` below | — | — |
| F1 | §4.5, §8.2 | `scripts/f1-epoch.sh` | `f1_epoch.csv` | ″ | 76m07s | 3117 MiB | 51 |
| F2 | §8.1 | `scripts/f2-staleness.sh` | `f2_staleness_curve.csv` | ″ | 1m57s | 5091 MiB | 270 |
| T3 | §6, Def. 3.6, Thm 6.1 | `scripts/t3-timetravel.sh` | `t3_timetravel.csv` | ″ | 1m40s | 4122 MiB | 48 |
| T4 | §5 | `scripts/t4-incremental.sh` | `t4_incremental.csv` | ″ | 4m28s | 6526 MiB | 271 |
| T5 | §8.2 | `scripts/t5-pin-policy.sh` | `t5_pin_policy.csv` | ″ | 0m06s | 46 MiB | 249 |
| T6 | §9 | `scripts/t6-eth.sh` | `t6_eth_blocks.csv`, `t6_eth.csv` | ″ | 0m22s | 3457 MiB | 52 |
| report | — | `scripts/report.sh` | reads all of the above | `results/report/{summary.md,tables.tex}` | 0.77s | 7 MiB | 7 |
| **Total** | | | | | **≈1h59m** | | |

Every ID's exact command, paper location, and the full CSV schema behind its report columns
are also in `docs/paper-numbers.md`; that file is the authoritative list, this one adds the
measured wall-clock and the environment/scope notes above. Peak RSS and major page faults are
from `/usr/bin/time -l`, logged per step by `reproduce-all.sh` (see "Memory" below for how to
read them and what happened during this run).

### N0 — analytic constants

`scripts/n0-constants.sh` takes no flags; it prints Proposition 4.6's constants at `n=1024`
(the paper's historical Sec. 4.4 example) and `n=1275` (deployed) plus the Sec. 9 archive
projections to stdout, and writes the two `n`-rows to `n0_constants.csv`. Pinned by
`paper_constants_match_text_n_1024`/`_n_1275`/`archive_projection_matches_paper_text`
(`crates/rrpir-bench/src/constants.rs`).

### T1 — Table 1

`scripts/t1-costs.sh` (no `--config`) runs both `t1_lwe_ops` (base scheme) and
`t1_staleness_ops` (staleness-update costs) over all 6 non-dev paper configs (`frodo-16`,
`frodo-18`, `simple-18`, `simple-20`, `frodo-16-32B`, `simple-20-32B`). `simple-20`'s `Setup`
(a single sample, see "Honesty notes") dominates this step's wall-clock.

### T2 — Rewind vs. patch

Has no bench or CSV of its own; `scripts/report.sh` derives it from `t1_staleness_ops.csv`.
Included in the `report` step's wall-clock, not timed separately.

### F1 — client work over an epoch vs. Q

`scripts/f1-epoch.sh` (no `--config`) runs `frodo-16` and `simple-18`. `Q=1024` is the
expensive tail: it pays a real `Answer` (`Θ(N̂w)`) once per query, per repetition, per strategy.

### F2 — per-query cost vs. staleness c

`scripts/f2-staleness.sh` (no `--config`) runs `frodo-16`, `simple-18`, `frodo-16-32B`,
`simple-20-32B`.

### T3 — time travel

`scripts/t3-timetravel.sh` (no `--config`) runs `frodo-16` and `simple-18`, windows
`W ∈ {64, 256, 1024}`. Cost here scales with the window/`τ`, not with `N`, so this step is fast
even at paper scale.

### T4 — incremental index PIR

`scripts/t4-incremental.sh` (no `--config`) runs `frodo-16` and `simple-18`. The resizing
sub-experiment's own capacity is independent of `--config`'s `N` and culminates at a fixed
`N=2^18` regardless of which config runs; its final rebuild (a single sample, see "Honesty
notes") is the most expensive thing this step does.

### T5 — pin policy vs. offline optimum

`scripts/t5-pin-policy.sh` (no `--config`) runs `frodo-16` (`n=1566`) and `simple-18`
(`n=1275`) — a pure combinatorial simulation, no LWE math, so this step is fast regardless of
scale.

### T6 — eth_getBalance across history

`scripts/t6-eth.sh` (no `--config`, i.e. `simple-18` at the default scaled store: `2^22` slots,
all 959 trace blocks). Dominated by two serial per-segment `Setup` calls at store-build time
(the keyword layer has no parallel `Setup` path); this cost is untimed and excluded from every
CSV column, but is the reason this step's wall-clock is minutes rather than seconds.
