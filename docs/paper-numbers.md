# Paper numbers

Authoritative list of the numbers the paper needs, each with a stable ID. The paper has
no Evaluation section yet; it states asymptotic costs and a few analytic constants, and
labels §9's figures as projections. These IDs let the author (a) confirm every analytic
constant in the text, (b) replace every projection by a measurement, and (c) fill an
Evaluation section. `REPRODUCIBILITY.md` maps each ID to its command, output file and
columns once the scripts exist.

| ID | What | Paper location | Script → output |
|---|---|---|---|
| **N0** | Analytic constants, exact, computed from the formulas (never copied). (a) The paper's illustrative 1 GiB SimplePIR shape at `n=2^10` (`p=2^8`, `q=2^32`, `ρ=ω=2^15`), reproduced verbatim: hint 128 MiB, `L=39`, non-triviality threshold `7/39≈17.95%` ("about 18%"), `c_×=1/39≈2.56%` ("about 2.6%"). (b) The same shape at the deployed `n=1275`: `L=39` and the §9 archive projections are `n`-independent and unchanged; hint ≈159.4 MiB, threshold ≈17.3%, `c_×`≈3.19% all scale with `n` and are recomputed. (c) §9 projections from the CANS figures (10.8 kB/block × 7 200 blocks/day ⇒ 77.8 MB/day, 0.54 GB/week, 2.33 GB/30 days; 23.6 GB store ⇒ "about ten months"). Pinned by a unit test that asserts the rounded values the paper prints for (a) and (c). | §4.4, §8.1, §9 | `n0-constants.sh` → `results/n0_constants.csv` + stdout |
| **T1** | Measured Table 1: per-operation cost of one instance, both backends, paper configs: Setup, hint/query/answer bytes, Query (+prepared), Answer, Recover (+prepared), DBMutation/op, transcript entries/op and bytes/entry (codec) vs `L`, StalenessUpdate/entry, Rewind/changed cell (client-full, client-restricted to `cols(i)`; the server's Rewind is the same call as client-full, so it has no column of its own), the lazy secret-side correction `recover_lazy` per changed cell (full and restricted) next to Recover, Replay, patch/changed cell (client, server), prepared-pair repair/cell, and the price ratio the per-cell rule needs, `theta_time = ceil(patch_ns_per_cell / rewind_ns_per_cell)` per config and spread. | Table 1 (§8.1) | `t1-costs.sh` → `results/t1_lwe_ops.csv`, `results/t1_staleness_ops.csv` |
| **T2** | Rewind vs patch: measured per-cell price ratio `patch/rewind` (paper: `n` vs 1 — the paper counts multiply-adds, while this measures wall-clock: against full Rewind the ratio is expected below `n`, since #16 made a patch's `n` multiply-adds per changed cell one contiguous axpy against full Rewind's one scattered multiply-add per cell; against restricted Rewind it can exceed `n` when `ℓ>1`, since restricted Rewind multiplies only the `≈1/ℓ` of `F` in `cols(i)`), measured break-even `Q*` vs the paper's `Q < n−1` (moving the same way as the ratio); the `(Q+1)/n` fraction. Derived from T1 CSVs by the report. | §2.3, §4.5, §8.1 | `report.sh` (from T1) |
| **F1** | Client work over an epoch vs `Q` (queries per epoch): `patch-every-batch` (prior work written directly: transcript entries straight to the patch, **no `F`**, the baseline of every ratio), `patch-every-batch-via-f` (the old through-`F` variant), `patch-before-query` (deferred), `rewind-fixed-pin`, `rewind-break-even` (whole state), and the per-cell rule `per-cell-be` at `θ = n` and `θ = theta_time` (`--theta`; `f1-epoch.sh` reads it from T1); measured time and exact counts, all read off the library (`finish_counted`'s `FinishCounts`, `move_pin_by_patch`'s return value). `Q ∈ {1,4,16,64,256,1024, n−1, 2n, 4n}`; three workloads: `uniform` (`c ≈ C`, §2.3), `hotset` (1024 records × 16 cells change repeatedly, `c ≪ C`, §4.5) and `zipf` (Zipf, exponent 1.0, over all cells); every strategy also reported with a closing pin move (whole epoch). Only the *op ratio* is in the unit of the paper's `(Q+1)/n` bound. | §2.3, §4.5, §8.2 | `f1-epoch.sh` → `results/f1_epoch.csv` |
| **F2** | Per-query client cost vs staleness `c` (Query+Rewind+Recover+Replay), Recover as baseline: linear in `c`, ≈doubles at `c≈nw`; client-restricted vs full Rewind (SimplePIR `ℓ>1`); the lazy decode (`recover_lazy`: no Rewind, no Replay) as its own curve and total (the server-side Rewind is the same call as client-full and has no column). | §8.1 ("at most doubles … while `c ≤ nw`") | `f2-staleness.sh` → `results/f2_staleness_curve.csv` |
| **T3** | Time travel: server time and bytes identical for every target `t` (answer at `cur`); client as-of step (archive lookup + Replay, timed on its own via `TimeTravelClient::replay_to`) vs distance to pin, before and after the pin; history of one record over a window of `W ∈ {64,256,1024,4096}` versions from one query; archive bytes per version (encoded and fixed-width; the in-memory index is larger). | §6, Def. 6, Thm 4 | `t3-timetravel.sh` → `results/t3_timetravel.csv` |
| **T4** | Incremental: insert/update/delete throughput (server DBMutation incl. validation; client StalenessUpdate); resizing: measured amortized server work per insert over a doubling growth run (Prop 5.2, `O(nw)`/insert, in multiply-adds and seconds); growth without a new hint (Rem 5.3): wall-clock of `grow_rows` at server and client, bytes appended, zero LWE multiply-adds, hint bit-identical. | §5 | `t4-incremental.sh` → `results/t4_incremental.csv` |
| **T5** | Pin policy (exact counts, no crypto). Six synthetic traces (`single-cell`, `one-new-cell-per-query`, `random-non-returning`, `hot-set-returning`, `rare-queries`, `zipf-changes`) against `eager` (keeps no `F`), `deferred`, `never`, the whole-state break-even rule (the shipped `BreakEven`) and the per-cell rule `BE(θ)` (`θ ∈ {n, 1, --theta}`; N1 R2), with the ratio to the whole-state offline optimum (the `O(T²)` DP) and to the per-cell offline optimum (a sum of per-cell DPs). The layout parameter `ℓ` is modelled: with `ℓ>1` (SimplePIR) a query rents only the stale cells of its residue class (`--touch restricted`, default; `--touch full` is the old model), while the shipped `BreakEven` still decides on the public `|supp F|`, so it over-counts rent by about `ℓ`. Per row: maintain entries, rewind cells, settled cells, settle multiply-adds, peak `|supp F|`, totals in multiply-adds `(0,1,n)` and, with `--price-rewind-ns`/`--price-settle-ns`, in time. **Semantics:** whole-state rows use *net* semantics (a change back to the pinned value leaves `F`); per-cell rows and the per-cell optimum use the cancel-free model of N1 R2 (every change leaves its cell stale until settled), which coincides with net semantics when no cell returns to a value it had at its pin (all traces but `hot-set-returning`, and the real trace); a `semantics` column says which. `first_move_query`: queries until the whole-state rule fires. | §8.2 | `t5-pin-policy.sh` → `results/t5_pin_policy.csv` |
| **T6** | `eth_getBalance`: KV-SCF `(d,z)=(2,4)`, SimplePIR, `f=64`, `value_bits=112` (balance 96 ‖ checksum 16), `pb=8`, 22 cells/slot — the CANS deployment's slot geometry and `2^-64` collision bound (the deployment used `f=32` plus a 32-bit key tag verified inside a 144-bit value; the two layouts have the same slot size and the same collision bound); per-block op counts replayed from the 959-block mainnet trace of the CANS deployment (inserts/updates/deletes), synthetic keys and balance deltas; measured transcript entries/bytes per block (vs CANS 10.8 kB and 3 559 touched cells), archive per day/week/30 days, client StalenessUpdate per block, as-of keyword query cost and bytes, history of one address, at a scaled store (2^22 slots; paper scale 2^28 does not fit a 16 GB machine; stated). | §9 | `t6-eth.sh` → `results/t6_eth.csv` |
| **T7** | Real trace (one week of Ethereum mainnet balance changes, `ETHDIFF1`; provenance and sha256 in `docs/t7-trace.md`; the file is not committed). One account = one record; a change rewrites its `k = ceil(112/plaintext_bits)` balance cells. `Q` queries per day (7,200 blocks), evenly spaced, uniform over accounts seen so far. **Ops mode** (no LWE, full scale): all T5 policies for `Q ∈ {1,10,100,1000,10000}`/day, `θ ∈ {n, 1, --theta}`, per-day figures, ratio to the per-cell and (on the day trace) the whole-state optimum, using per-account aggregation. **Clock mode** (real client and server at a paper config, account id mod `N`): eager-direct, never, whole-state BE and per-cell BE(θ) over the same `Q` grid (capped by `--clock-q-cap`); client seconds per simulated day split into maintain / rewind / settle; every decode checked against a shadow database. **Archive**: bytes per block and per changed cell of the version archive on the trace, client index size, and as-of latency at windows of 1 hour, 1 day and 1 week (300 / 7,200 / 50,400 blocks). | §9 | `t7-trace.sh` → `results/t7_trace.csv` (ops), `results/t7_clock.csv`, `results/t7_archive.csv` |


`reproduce-all.sh` runs N0, T1, F1, F2, T3, T4, T5, T6, T7 (ops mode) at paper scale; `smoke.sh` runs every
bench at a tiny config in minutes (CI-friendly, not in CI by default); `report.sh` turns the
CSVs into Markdown + LaTeX tables (`results/report/`), including the T2 derivations.

**Builds.** Every timed bench's CSV carries a shared `build` column (after `machine`), from `RRPIR_BUILD_TAG` (default `baseline`): `baseline` (x86-64, SSE2), `v3` (`-C target-cpu=x86-64-v3`, AVX2) and `v4` (`-C target-cpu=x86-64-v4`, AVX-512). The three are the same code under different `RUSTFLAGS` (no `unsafe`, no intrinsics), each built in its own target directory by `scripts/build-variants.sh`, which runs T1 (both benches) and F2 under each tag into one results directory; v3/v4 run only on x86-64 hosts whose CPU has them. The report's section T1d shows patch, Rewind, the lazy correction, Answer and Recover per build side by side.

**Paper configs** (single source of truth: `scripts/lib.sh` + `rrpir_bench::configs`):
`frodo-16` (N=2^16 × 1 KiB), `frodo-18` (N=2^18 × 1 KiB), `simple-18` (2^18 × 1 KiB,
256 MiB), `simple-20` (2^20 × 1 KiB = 1 GiB; with `pb=8` this is exactly the paper's
`ρ=ω=2^15` example), plus small-record variants (32 B) for F2. `pb` auto-derived from the noise budget (`docs/parameters.md`) and
recorded in every CSV row. Measurement machine recorded in `docs/bench-machine.md`.

## Output columns

The columns `rrpir_bench::report` (`scripts/report.sh`) renders per ID — the full schema of
each CSV is its bench's own `HEADER` constant (`crates/rrpir-bench/benches/*.rs`,
`src/bin/paper_constants.rs`); this is the curated subset the report's Markdown/LaTeX tables
show. A missing CSV renders as "not run"; every column not listed here is still in the CSV,
just not in the report's own tables.

- **N0** (`n0_constants.csv`): `lwe_dim`, `num_records`, `record_bits`, `hint_mib`, `l_bits`,
  `threshold_percent`, `c_times_percent` — one row per `n ∈ {1024, 1275}`. The Sec. 9 archive
  projections (MB/day, GB/week, GB/30 days, months to outgrow the store) are printed by
  `paper_constants` to stdout only, never written to this CSV; `REPRODUCIBILITY.md` quotes
  them from a real run's output.
- **T1** (`t1_lwe_ops.csv`, `t1_staleness_ops.csv`): base scheme — `config`, `backend`,
  `setup_s`, `hint_bytes`, `query_bytes`, `answer_bytes`, `query_median_ns`,
  `answer_median_ns`, `answer_gbps_logical`, `recover_median_ns`,
  `recover_prepared_median_ns`. Per-op/entry (Phase A, one row per `update_kind`):
  `entries_per_op`, `apply_batch_median_ns`, `codec_bytes_per_entry`,
  `fixed_width_bits_per_entry`, `staleness_apply_median_ns`. Vs. staleness `c` (Phase B, one
  row per `spread`/`c`): `rewind_restricted_ns_per_cell`, `rewind_full_ns_per_cell`,
  `replay_median_ns`, `lazy_full_ns_per_cell`, `lazy_restricted_ns_per_cell`, `patch_ns_per_cell`,
  `service_patch_ns_per_cell`, `repair_ns_per_cell_per_pair`, `theta_time_full`,
  `theta_time_restricted`, `theta_time_lazy_full` (the per-cell rule's threshold for each
  rewind variant). The lazy columns (`recover_base_median_ns`, `lazy_full_*`, `lazy_restricted_*`,
  `lazy_restricted_cells`) are in the CSV; `lazy_*_ns_per_cell` is the increment over plain Recover
  per changed cell. Table 1 had a `rewind_server_*` copy of `rewind_full_*`; it is removed.
- **T2** (derived by the report from `t1_staleness_ops.csv`, no CSV of its own): per
  `config`/`backend`/`spread`/`c` — `ratio_restricted`/`ratio_full` (`patch_ns_per_cell` over
  each Rewind variant, the measured "n vs. 1" price ratio; it reflects memory access on top of
  the paper's op count, so `ratio_full` is expected below `n`, since a patch's `n`
  multiply-adds per changed cell are one contiguous axpy against full Rewind's scattered one,
  while `ratio_restricted` can exceed `n` when `ℓ>1`, since restricted Rewind multiplies only the
  `≈1/ℓ` of `F` in `cols(i)` and skips the other records whole)
  and `q_star`/`n_minus_1` (the measured break-even point next to the paper's bound). `q_star`'s
  `maintain` term is read as Phase A's `staleness_apply_median_ns` for the paired `update_kind`
  (`records ↔ full-record`, `uniform ↔ k-cells`) — the report's own reading of the plan's
  `Q* = (patch − maintain) /
  rewind` formula, called out in the rendered table's own caption; see
  `rrpir_bench::report`'s module docs for the full reasoning. `q_star` uses restricted Rewind,
  `q_star_full` full Rewind; `maintain` is `StalenessUpdate` folded into a populated `F`
  (`staleness_apply_into_support` records its support).
- **F1** (`f1_epoch.csv`): `config`, `backend`, `workload`, `strategy`, `theta`, `q`,
  `client_total_median_ns`, `strategy_median_ns`, `close_median_ns`, `pin_moves`, `settled_cells`,
  `ratio_vs_patch_every_batch` (time) and `op_ratio_vs_patch_every_batch` (exact op counts) next
  to `paper_bound_q_plus_1_over_n`, and the whole-epoch `ratio_with_close_vs_patch_every_batch` /
  `op_ratio_with_close_vs_patch_every_batch` (all computed by the bench, not derived by the
  report).
- **F2** (`f2_staleness_curve.csv`): `config`, `backend`, `spread`, `c`, `c_over_nw`,
  `query_median_ns`, `rewind_restricted_median_ns`, `rewind_full_median_ns`,
  `recover_median_ns`, `replay_median_ns`, `client_total_ns`, `lazy_full_median_ns`,
  `lazy_restricted_median_ns`, `client_total_lazy_ns` (Query + lazy decode).
- **T3** (`t3_timetravel.csv`): `config`, `backend`, `window`, `phase`, `target_label`,
  `target_t`, `finish_as_of_median_ns`, `finish_current_median_ns`, `as_of_step_median_ns`,
  `as_of_extra_ns`,
  `server_answer_median_ns`, `history_median_ns`, `history_versions`,
  `archive_encoded_bytes_per_version`, `fixed_width_bytes_per_version`.
- **T4** (`t4_incremental.csv`, three sub-tables by `row_kind`): op throughput —
  `op_kind`, `entries_per_op`, `fill_live`, `fill_capacity`, `server_apply_median_ns`,
  `client_apply_median_ns`. Resizing — `resize_start_capacity`, `resize_final_capacity`,
  `resizes`, `inserts`, `setup_work_madds_total`, `setup_s_total`,
  `amortized_madds_per_insert`, `nw`, `amortized_ratio`. Append-rows — `grow_start_capacity`,
  `grow_old_rows`, `grow_new_rows`, `grow_server_ns`, `grow_client_ns`,
  `grow_bytes_appended`, `grow_setup_work_madds`, `hint_unchanged`.
- **T5** (`t5_pin_policy.csv`; columns shared with T7's ops mode, `rrpir_bench::sim_rows`):
  `config`, `lwe_dim`, `records_per_row` (`ℓ`), `trace`, `q_max`, `policy`
  (`eager`/`deferred`/`never`/`whole-be`/`per-cell-be`), `theta`, `touch`, `weight`,
  `semantics` (`net`/`cancel-free`), `queries`, `first_move_at`, `first_move_query`, `moves`,
  `maintain_entries`, `rewind_ops`, `settled_cells`, `settle_ops`, `peak_support`,
  `total_madds`, `total_ns`, `opt_cell_madds`, `opt_whole_madds`, `ratio_cell_opt`,
  `ratio_whole_opt` and the time-triple twins `opt_cell_ns`, `opt_whole_ns`,
  `ratio_cell_opt_ns`, `ratio_whole_opt_ns` (`-` where not computed), then the storage-guard
  columns `guard_cells`, `guard_low_water`, `guard_settled_cells`, `fresh_hints`,
  `fresh_hint_bytes`, `hint_bytes`, `entry_bits` (see T7; `-` in T5). Ratios are
  rent-plus-settle over the optimum; maintenance is common to every schedule that keeps `F`
  and excluded. This schema replaces the earlier one (`total_cost`, `opt_cost`, `ratio`):
  write to a fresh results directory.
- **T6** (`t6_eth.csv`, one row per replayed `--config`/`--slots` combination —
  per-block detail is `t6_eth_blocks.csv`, not tabulated by the report): `store_slots`,
  `scaled_from_slots`, `fill_fraction`, `blocks_replayed`, `mean_entries_per_block`,
  `mean_codec_bytes_per_block`, `mean_touched_cells_cans_per_block`,
  `entries_ratio_vs_cans`, `bytes_ratio_vs_cans`, `archive_codec_bytes_{1day,1week,30days}`,
  `hint_bytes`, `query_median_ns`, `server_answer_median_ns`, `t_k` /
  `finish_as_of_k_median_ns`, `t_k_minus_100` / `finish_as_of_k_minus_100_median_ns` (the
  "mid" probe, `k − min(100, k/3)` so it stays distinct from the floor probe at a small
  window), `t_floor` / `finish_as_of_floor_median_ns`, `history_median_ns`,
  `history_versions`.
- **T7** (`t7_trace.csv`, ops mode; the shared policy columns of T5 plus): `trace`, `model`,
  `trace_blocks`, `trace_events`, `accounts_total`, `accounts_seen`, `days`, `q_per_day`,
  `queries_total`, `k_cells`, `opt_dp_ran`, `madds_per_day`, `ns_per_day`,
  `maintain_per_day`, `rewind_per_day`, `settled_per_day`, and, for the storage-guard policies
  (`--guard-cells`), `guard_settled_per_day`, `fresh_hints_per_day`,
  `fresh_hint_bytes_per_day`. The shared policy columns gain `guard_cells`,
  `guard_low_water`, `guard_settled_cells`, `fresh_hints`, `fresh_hint_bytes` (`-` for a policy
  without a guard), `hint_bytes` and `entry_bits` (`L`, `-` in T5). The guard is outside the
  competitive model: the optimum columns stay those of the unguarded model.
- **T7 clock** (`t7_clock.csv`): `trace`, `model`, `blocks`, `days`, `q_per_day`,
  `queries_total`, `k_cells`, `touch`, `strategy`, `theta`, `maintain_entries`, `rewind_cells`,
  `settled_cells`, `settle_madds`, `pin_moves`, `decodes_checked`, `maintain_s`, `rewind_s`,
  `settle_s`, `total_s` and the `*_s_per_day` figures.
- **T7 archive** (`t7_archive.csv`): `window_label`, `window_blocks`, `entries`,
  `entries_per_block`, `codec_bytes`, `codec_bytes_per_block`, `codec_bytes_per_entry`,
  `fixed_width_bytes_per_entry`, `index_points`, `index_payload_bytes`,
  `index_rss_delta_bytes`, `probe`, `probe_record`, `probe_changes`, and the
  `as_of_{oldest,mid,current}_{median,mean,min,max,stddev}_ns` statistics.
