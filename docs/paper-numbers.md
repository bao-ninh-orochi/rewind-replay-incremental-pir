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
| **T1** | Measured Table 1: per-operation cost of one instance, both backends, paper configs: Setup, hint/query/answer bytes, Query (+prepared), Answer, Recover (+prepared), DBMutation/op, transcript entries/op and bytes/entry (codec) vs `L`, StalenessUpdate/entry, Rewind/changed cell (client-full, client-restricted to `cols(i)`, server), Replay, patch/changed cell (client, server), prepared-pair repair/cell. | Table 1 (§8.1) | `t1-costs.sh` → `results/t1_lwe_ops.csv`, `results/t1_staleness_ops.csv` |
| **T2** | Rewind vs patch: measured per-cell price ratio `patch/rewind` (paper: `n` vs 1 — the paper counts multiply-adds, while this measures wall-clock: against full Rewind the ratio is expected below `n`, since #16 made a patch's `n` multiply-adds per changed cell one contiguous axpy against full Rewind's one scattered multiply-add per cell; against restricted Rewind it can exceed `n` when `ℓ>1`, since restricted Rewind multiplies only the `≈1/ℓ` of `F` in `cols(i)`), measured break-even `Q*` vs the paper's `Q < n−1` (moving the same way as the ratio); the `(Q+1)/n` fraction. Derived from T1 CSVs by the report. | §2.3, §4.5, §8.1 | `report.sh` (from T1) |
| **F1** | Client work over an epoch vs `Q` (queries per epoch): patch-every-batch, deferred patch (patch before each query), Rewind with a fixed pin, Rewind + break-even rule; measured time and exact multiply-add counts. `Q ∈ {1,4,16,64,256,1024, n−1, 2n, 4n}`; two workloads: `uniform` (`c ≈ C`, §2.3) and `hotset` (1024 records × 16 cells change repeatedly, `c ≪ C`, §4.5); every strategy also reported with a closing pin move (whole epoch). Only the *op ratio* is in the unit of the paper's `(Q+1)/n` bound. | §2.3, §4.5, §8.2 | `f1-epoch.sh` → `results/f1_epoch.csv` |
| **F2** | Per-query client cost vs staleness `c` (Query+Rewind+Recover+Replay), Recover as baseline: linear in `c`, ≈doubles at `c≈nw`; server-side Rewind curve; client-restricted vs full Rewind (SimplePIR `ℓ>1`). | §8.1 ("at most doubles … while `c ≤ nw`") | `f2-staleness.sh` → `results/f2_staleness_curve.csv` |
| **T3** | Time travel: server time and bytes identical for every target `t` (answer at `cur`); client as-of step (archive lookup + Replay, timed on its own via `TimeTravelClient::replay_to`) vs distance to pin, before and after the pin; history of one record over a window of `W ∈ {64,256,1024,4096}` versions from one query; archive bytes per version (encoded and fixed-width; the in-memory index is larger). | §6, Def. 6, Thm 4 | `t3-timetravel.sh` → `results/t3_timetravel.csv` |
| **T4** | Incremental: insert/update/delete throughput (server DBMutation incl. validation; client StalenessUpdate); resizing: measured amortized server work per insert over a doubling growth run (Prop 5.2, `O(nw)`/insert, in multiply-adds and seconds); growth without a new hint (Rem 5.3): wall-clock of `grow_rows` at server and client, bytes appended, zero LWE multiply-adds, hint bit-identical. | §5 | `t4-incremental.sh` → `results/t4_incremental.csv` |
| **T5** | Pin policy (exact counts, no crypto): queries until the break-even rule fires (`first_move_query`; never before `n` for non-returning cells; ≈`2n` for one new cell per query); the single-changed-cell trace where the rule is 2-competitive (its own named trace); a rare-query client over the same fixed horizon of `4n` batches, querying once per 16 batches; observed ratio vs offline optimum on synthetic traces. | §8.2 | `t5-pin-policy.sh` → `results/t5_pin_policy.csv` |
| **T6** | `eth_getBalance`: KV-SCF `(d,z)=(2,4)`, SimplePIR, `f=64`, `value_bits=112` (balance 96 ‖ checksum 16), `pb=8`, 22 cells/slot — the CANS deployment's slot geometry and `2^-64` collision bound (the deployment used `f=32` plus a 32-bit key tag verified inside a 144-bit value; the two layouts have the same slot size and the same collision bound); per-block op counts replayed from the 959-block mainnet trace of the CANS deployment (inserts/updates/deletes), synthetic keys and balance deltas; measured transcript entries/bytes per block (vs CANS 10.8 kB and 3 559 touched cells), archive per day/week/30 days, client StalenessUpdate per block, as-of keyword query cost and bytes, history of one address, at a scaled store (2^22 slots; paper scale 2^28 does not fit a 16 GB machine; stated). | §9 | `t6-eth.sh` → `results/t6_eth.csv` |

`reproduce-all.sh` runs N0, T1, F1, F2, T3, T4, T5, T6 at paper scale; `smoke.sh` runs every
bench at a tiny config in minutes (CI-friendly, not in CI by default); `report.sh` turns the
CSVs into Markdown + LaTeX tables (`results/report/`), including the T2 derivations.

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
  `rewind_server_median_ns`, `replay_median_ns`, `patch_ns_per_cell`,
  `service_patch_ns_per_cell`, `repair_ns_per_cell_per_pair`.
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
- **F1** (`f1_epoch.csv`): `config`, `backend`, `workload`, `strategy`, `q`,
  `client_total_median_ns`, `strategy_median_ns`, `close_median_ns`, `pin_moves`,
  `ratio_vs_patch_every_batch` (time) and `op_ratio_vs_patch_every_batch` (exact op counts) next
  to `paper_bound_q_plus_1_over_n`, and the whole-epoch `ratio_with_close_vs_patch_every_batch` /
  `op_ratio_with_close_vs_patch_every_batch` (all computed by the bench, not derived by the
  report).
- **F2** (`f2_staleness_curve.csv`): `config`, `backend`, `spread`, `c`, `c_over_nw`,
  `query_median_ns`, `rewind_restricted_median_ns`, `rewind_full_median_ns`,
  `recover_median_ns`, `replay_median_ns`, `client_total_ns`.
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
- **T5** (`t5_pin_policy.csv`): `config`, `lwe_dim`, `trace`, `policy`, `q_max`, `queries`,
  `first_move_query`, `first_move_at`, `moves`, `total_cost`, `opt_cost`, `ratio`.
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
