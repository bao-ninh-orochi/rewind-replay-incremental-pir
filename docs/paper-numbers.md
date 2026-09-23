# Paper numbers

Authoritative list; `REPRODUCIBILITY.md` maps each ID to its command and
output once the scripts exist.

| ID | What | Paper location | Script → output |
|---|---|---|---|
| **N0** | Analytic constants, exact: 1 GiB SimplePIR (`p=2^8,n=2^10,q=2^32`): hint 128 MiB, `L=39`, non-triviality threshold ≈18% of cells; `c_×` ≈2.6% (§8.1); §9 archive projections (78 MB/day, 0.54 GB/week, 2.3 GB/30 days, "about ten months"); the same constants at `n=1275`; pinned by a unit test. | §4.4, §8.1, §9 | `n0-constants.sh` → `results/n0_constants.csv` + stdout |
| **T1** | Measured Table 1: per-operation cost of one instance, both backends, paper configs: Setup, hint/query/answer bytes, Query (+prepared), Answer, Recover (+prepared), DBMutation/op, transcript entries/op and bytes/entry (codec) vs `L`, StalenessUpdate/entry, Rewind/changed cell (client-full, client-restricted to `cols(i)`, server), Replay, patch/changed cell (client, server), prepared-pair repair/cell. | Table 1 (§8.1) | `t1-costs.sh` → `results/t1_lwe_ops.csv`, `results/t1_staleness_ops.csv` |
| **T2** | Rewind vs patch: measured per-cell price ratio `patch/rewind` (paper: `n` vs 1), measured break-even `Q*` vs the paper's `Q < n−1`; the `(Q+1)/n` fraction. Derived from T1 CSVs by the report. | §2.3, §4.5, §8.1 | `report.sh` (from T1) |
| **F1** | Client work over an epoch vs `Q` (queries per epoch): patch-every-batch, deferred patch (patch before each query), Rewind with a fixed pin, Rewind + break-even rule; measured time and exact multiply-add counts. | §4.5, §8.2 | `f1-epoch.sh` → `results/f1_epoch.csv` |
| **F2** | Per-query client cost vs staleness `c` (Query+Rewind+Recover+Replay), Recover as baseline: linear in `c`, ≈doubles at `c≈nw`; server-side Rewind curve; client-restricted vs full Rewind (SimplePIR `ℓ>1`). | §8.1 ("at most doubles … while `c ≤ nw`") | `f2-staleness.sh` → `results/f2_staleness_curve.csv` |
| **T3** | Time travel: server time and bytes identical for every target `t` (answer at `cur`); client as-of overhead (archive lookups + Replay) vs distance to pin, before and after the pin; history of one record over a window of `W` versions from one query; archive bytes per version and index memory. | §6, Def. 3.4 efficiency, Thm 6.1 | `t3-timetravel.sh` → `results/t3_timetravel.csv` |
| **T4** | Incremental: insert/update/delete throughput (server DBMutation incl. validation; client StalenessUpdate); resizing: measured amortized server work per insert over a doubling growth run (Prop 5.2, `O(nw)`/insert); growth without a new hint (Rem 5.3) cost. | §5 | `t4-incremental.sh` → `results/t4_incremental.csv` |
| **T5** | Pin policy (exact counts, no crypto): queries until the break-even rule fires (never before `n` for non-returning cells; ≈`2n` for one new cell per query); rare-query client; observed ratio vs offline optimum on synthetic traces. | §8.2 | `t5-pin-policy.sh` → `results/t5_pin_policy.csv` |
| **T6** | `eth_getBalance`: KV-SCF `(d,z)=(2,4)`, SimplePIR, `f=32`, `value_bits=144` (key tag 32 ‖ balance 96 ‖ checksum 16), `pb=8`, 22 cells/slot (CANS deployment); per-block op counts replayed from the 959-block mainnet trace of the CANS deployment (inserts/updates/deletes), synthetic keys and balance deltas; measured transcript entries/bytes per block (vs CANS 10.8 kB and 3 559 touched cells), archive per day/week/30 days, client StalenessUpdate per block, as-of keyword query cost and bytes, history of one address, at a scaled store (2^22 slots; paper scale 2^28 does not fit a 16 GB machine; stated). | §9 | `t6-eth.sh` → `results/t6_eth.csv` |

`reproduce-all.sh` runs N0, T1, F1, F2, T3, T4, T5, T6 at paper scale;
`smoke.sh` runs every bench at a tiny config in minutes (CI-friendly, not in
CI by default); `report.sh` turns the CSVs into Markdown + LaTeX tables
(`results/report/`), including the T2 derivations.

**Paper configs** (single source of truth: `scripts/lib.sh` +
`rrpir_bench::configs`): `frodo-16` (N=2^16 × 1 KiB), `frodo-18` (N=2^18 ×
1 KiB), `simple-18` (2^18 × 1 KiB, 256 MiB), `simple-20` (2^20 × 1 KiB =
1 GiB; with `pb=8` this is exactly the paper's `ρ=ω=2^15` example), plus
small-record variants (32 B) for F2. `pb` auto-derived (§5) and recorded in
every CSV row. Measurement machine recorded in `docs/bench-machine.md`.
