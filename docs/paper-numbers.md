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
| **T2** | Rewind vs patch: measured per-cell price ratio `patch/rewind` (paper: `n` vs 1), measured break-even `Q*` vs the paper's `Q < n−1`; the `(Q+1)/n` fraction. Derived from T1 CSVs by the report. | §2.3, §4.5, §8.1 | `report.sh` (from T1) |
| **F1** | Client work over an epoch vs `Q` (queries per epoch): patch-every-batch, deferred patch (patch before each query), Rewind with a fixed pin, Rewind + break-even rule; measured time and exact multiply-add counts. | §4.5, §8.2 | `f1-epoch.sh` → `results/f1_epoch.csv` |
| **F2** | Per-query client cost vs staleness `c` (Query+Rewind+Recover+Replay), Recover as baseline: linear in `c`, ≈doubles at `c≈nw`; server-side Rewind curve; client-restricted vs full Rewind (SimplePIR `ℓ>1`). | §8.1 ("at most doubles … while `c ≤ nw`") | `f2-staleness.sh` → `results/f2_staleness_curve.csv` |
| **T3** | Time travel: server time and bytes identical for every target `t` (answer at `cur`); client as-of overhead (archive lookups + Replay) vs distance to pin, before and after the pin; history of one record over a window of `W` versions from one query; archive bytes per version and index memory. | §6, Def. 3.4 efficiency, Thm 6.1 | `t3-timetravel.sh` → `results/t3_timetravel.csv` |
| **T4** | Incremental: insert/update/delete throughput (server DBMutation incl. validation; client StalenessUpdate); resizing: measured amortized server work per insert over a doubling growth run (Prop 5.2, `O(nw)`/insert, in multiply-adds and seconds); growth without a new hint (Rem 5.3): wall-clock of `grow_rows` at server and client, bytes appended, zero LWE multiply-adds, hint bit-identical. | §5 | `t4-incremental.sh` → `results/t4_incremental.csv` |
| **T5** | Pin policy (exact counts, no crypto): queries until the break-even rule fires (never before `n` for non-returning cells; ≈`2n` for one new cell per query); the single-changed-cell trace where the rule is 2-competitive (its own named trace); rare-query client; observed ratio vs offline optimum on synthetic traces. | §8.2 | `t5-pin-policy.sh` → `results/t5_pin_policy.csv` |
| **T6** | `eth_getBalance`: KV-SCF `(d,z)=(2,4)`, SimplePIR, `f=64`, `value_bits=112` (balance 96 ‖ checksum 16), `pb=8`, 22 cells/slot — the CANS deployment's slot geometry and `2^-64` collision bound (the deployment used `f=32` plus a 32-bit key tag verified inside a 144-bit value; the two layouts have the same slot size and the same collision bound); per-block op counts replayed from the 959-block mainnet trace of the CANS deployment (inserts/updates/deletes), synthetic keys and balance deltas; measured transcript entries/bytes per block (vs CANS 10.8 kB and 3 559 touched cells), archive per day/week/30 days, client StalenessUpdate per block, as-of keyword query cost and bytes, history of one address, at a scaled store (2^22 slots; paper scale 2^28 does not fit a 16 GB machine; stated). | §9 | `t6-eth.sh` → `results/t6_eth.csv` |

`reproduce-all.sh` runs N0, T1, F1, F2, T3, T4, T5, T6 at paper scale; `smoke.sh` runs every
bench at a tiny config in minutes (CI-friendly, not in CI by default); `report.sh` turns the
CSVs into Markdown + LaTeX tables (`results/report/`), including the T2 derivations.

**Paper configs** (single source of truth: `scripts/lib.sh` + `rrpir_bench::configs`):
`frodo-16` (N=2^16 × 1 KiB), `frodo-18` (N=2^18 × 1 KiB), `simple-18` (2^18 × 1 KiB,
256 MiB), `simple-20` (2^20 × 1 KiB = 1 GiB; with `pb=8` this is exactly the paper's
`ρ=ω=2^15` example), plus small-record variants (32 B) for F2. `pb` auto-derived from the noise budget (`docs/parameters.md`) and
recorded in every CSV row. Measurement machine recorded in `docs/bench-machine.md`.
