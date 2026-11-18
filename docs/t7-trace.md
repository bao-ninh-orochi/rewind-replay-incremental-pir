# T7: the real-trace workload

Paper ID **T7** (`docs/paper-numbers.md`): the pin policies, the real client's
wall-clock and the version archive, on a week of Ethereum mainnet balance changes.
Bench `crates/rrpir-bench/benches/t7_trace.rs`, script `scripts/t7-trace.sh`.

## Input and provenance

The input is an `ETHDIFF1` file. It is data, not code, and is **not committed**.
`RRPIR_ETH_TRACE` (or `--trace`) points at it; without it the bench falls back to a
small generated trace (`ethdiff::generate_dev`) and says so, so `scripts/smoke.sh` and
every `--config dev-*` run need no data.

Per block, the sorted list of dense account ids whose ETH balance after the block differs
from the balance before it (transactions and EIP-4895 withdrawals). Source, collection
and cross-checks are documented with the data (`README.md` and `STATS.md` next to the
files; reference reader `scripts/read_trace.py`). In short: transaction-driven balance
diffs from the ethPandaOps Xatu open dataset `canonical_execution_balance_diffs`
(mainnet, CC BY 4.0, attribution: ethPandaOps / Xatu), withdrawal recipients and block
timestamps from a public RPC, cross-checked against geth `prestateTracer` on 150 random
blocks (150/150 exact set equality). Downloaded 2026-11-18.

| File | Content | sha256 |
|---|---|---|
| `trace-week.bin` | 50,400 blocks, 26,380,600 to 26,430,999 (2026-11-09 23:23 to 2026-11-16 23:52 UTC), 17,281,897 `(block, account)` events, 4,177,609 accounts | `6f1694ceb748df5f9883aedd260b3db1663598d0784f435c423964ff8f169291` |
| `trace-day.bin` | the last 7,200 blocks of the week, 2,507,228 events, 878,261 distinct accounts; **uses the week's id space** (header `n_addresses` = 4,177,609) | `50d7d552a0a4d477fea37a924f97057bc9530fa61a49f18ef36d9137eebbec95` |

Format (little-endian): magic `ETHDIFF1`, `u64 first_block`, `u32 n_blocks`, `u32
n_addresses` (id space), then per block a `u32 count` and `count` strictly ascending
`u32` ids; ids are assigned in order of first appearance. The loader
(`rrpir_bench::ethdiff::parse`) treats the file as caller input: bad magic, truncation,
an id outside the id space, an unsorted or repeated list, an absurd block count and
trailing bytes are typed `BenchError::TraceFormat` errors, never panics.

Caveats from the data's own `STATS.md` that matter here: one week (weekday and event
effects are not averaged out); net changes only (round trips inside a block are dropped,
942 of 17.2 M); ids are in order of first appearance, so they are not random (queries are
drawn uniformly from the accounts seen so far, so this does not matter, but do not use
ids as a locality model).

## Model

One account is one record. A balance change rewrites the account's
`k = ceil(112 / plaintext_bits)` cells (the keyword workload's 112-bit balance record:
balance 96 bits || checksum 16 bits), every change to a fresh pseudorandom value
(the event list gives each change the block number as its value). Changes therefore do
not cancel, which is exactly the cancel-free model of N1 R2 (the trace has no balances;
net-zero round trips are 0.01% of touched pairs). Queries: `Q` per simulated day
(7,200 blocks), evenly spaced, the queried account uniform over the accounts seen so far,
seeded. `N` is the trace's id-space size (`--num-records` overrides); the layout (`ell`,
`plaintext_bits`, `k`) is derived for `N` and `record_bits = 112` through
`index_pir_params` with the config's scheme (`--config` only selects scheme and `n`).
At `N = 4,177,609`: FrodoPIR `n=1566, ell=1, pb=8, k=14`; SimplePIR `n=1275, ell=567,
pb=9, k=13`.

## Ops mode (`--mode ops`, CSV `results/t7_trace.csv`)

No LWE; full scale; pure counting. Rules: `eager` (keeps no `F`), `deferred`, `never`,
`whole-be` (the shipped `BreakEven`, which sees only the public `|supp F|`),
`per-cell-be` at `theta = n`, `theta = 1` (settle on first touch, the strongest patch
baseline for `ell > 1`) and `--theta` (default: `ceil(price_settle/price_rewind)` from the
time prices, if given). Grid `--q-grid` (default `1,10,100,1000,10000` per day). Columns:
the shared policy columns of `rrpir_bench::sim_rows` (see `paper-numbers.md`, T5) plus
`trace`, `model`, `trace_blocks`, `trace_events`, `accounts_total`, `accounts_seen`,
`days`, `q_per_day`, `queries_total`, `k_cells`, `opt_dp_ran` and the per-day figures
`madds_per_day`, `ns_per_day`, `maintain_per_day`, `rewind_per_day`, `settled_per_day`.

**Per-account aggregation.** The `k` balance cells of an account change together and are
touched together (a query for any record of the residue class rents all `k` cells of every
stale account in the class), so counters per account times `k` are exact, as is the
per-cell optimum (`k` times the per-account optimum). The engines hold one dense slot per
account id and never materialise a cell that does not change; a week is 5 s and about
1 GiB, a day 1 s and 180 MiB.

**Costs.** Totals in multiply-adds `(pi_F, pi_R, pi_S) = (0, 1, n)` always; in time with
`--price-maintain-ns/--price-rewind-ns/--price-settle-ns` (counts are reported so any other
triple can be applied afterwards). Ratios are rent plus settle over the optimum;
maintenance is excluded (common to every schedule that keeps `F`).

**Optima.** Per cell: sum of two-state DPs (`cell_sim::opt_cell`), always. Whole state: the
`O(T^2)` DP (`t5_sim::opt_dp`), run only if `candidate boundaries x writes <=
--opt-dp-limit` (default 6e10, about 110 s per price triple), else `-`. It runs on the day
trace and is skipped on the week unless the limit is raised (about 26 minutes per price
triple). Semantics: whole-state rows net, per-cell rows cancel-free (identical here).

## Clock mode and archive

See the bench's module docs and the sections below once they exist.
