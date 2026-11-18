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
triple). Semantics: whole-state rows net, per-cell rows stale-until-settled (`cancel-free`:
a cell stays stale until settled, whatever its net change, the model in which `BE(θ)` is
`2 − 1/θ` competitive and in which the real client's counts run); the two semantics
coincide on this trace (no change returns a cell to a value it had at its pin), which is a
statement about the *models*, not about the optima.

**The per-cell and the whole-state optimum differ.** The per-cell optimum may settle any
cells at any time; the whole-state optimum is restricted to whole-state settles (it moves the
pin, settling all of `F` at once), so it can never be below the per-cell one and on the real
trace it is well above it. Day trace, FrodoPIR shape, `Q = 10000`/day (multiply-adds):
per-cell optimum 20,888,481,824, whole-state optimum 26,826,237,648. A whole-state
move pays `n` for every cell in `F`, including cells a per-cell schedule would rather rent
until their next change. Every whole-state schedule is a per-cell schedule, so the per-cell
optimum is a lower bound for every policy, while the whole-state optimum bounds only the
whole-state ones; the two ratio columns (`ratio_cell_opt`, `ratio_whole_opt`) have different
denominators accordingly.

**Storage guard (`--guard-cells <u64|hint>`, `--guard-low-water <fraction>`).** The per-cell
rule never settles on the SimplePIR shape on this trace, so `F` grows without bound. N1 R2's
guard caps `|supp F|` and the ops mode prices it. With the flag four more policies run:
`per-cell-be+guard-settle` (when `|supp F|` exceeds the cap after a batch, settle the oldest
cells down to the low-water mark, `n` multiply-adds per cell), `per-cell-be+guard-hint`
(take a fresh hint: `F` is emptied at zero multiply-adds and a hint is downloaded; counted in
`fresh_hints`, with `fresh_hint_bytes = fresh_hints x hint_bytes`), and the same two with
`theta = inf` (`per-cell-never+...`; on SimplePIR `BE(n)` behaves like `never`, so these show
the guard alone). `--guard-cells hint` sets the cap to the number of cells at which `F`
reaches the size of the hint,

    c_x = ceil((n * omega * log2 q + lambda) / L),   L = ceil(log2(N * w)) + ceil(log2(2p - 1)),

with `omega` the layout's columns, `log2 q = 32`, `lambda = 128`, `w` the cells per record
(`k` here) and `p = 2^plaintext_bits`; `L` is `rrpir_uipir::entry_bits` (Proposition 4.6) and
the derived layout, `hint_bytes = 4 n omega`, `L` and `c_x` are printed at the start of the
run and written as columns (`hint_bytes`, `entry_bits`, `guard_cells`, `guard_low_water`;
`guard_low_water` is `0` for a hint refill). `--guard-low-water` is the fraction of the cap a
settle run goes down to (default 0.5). Counts are in cells: the simulator settles whole
accounts (the `k` cells of an account arrive together), so a run may end up to `k - 1` cells
below the mark. `peak_support` is the support after the guard ran (a batch is applied before
the guard, so one batch can transiently exceed the cap, as in the library). Plain per-cell
columns and the optimum columns are unchanged. **The guard is outside the competitive model:**
its forced settles and hint downloads are not rent decisions, the offline optima are those of
the unguarded model, and the guarded rows' ratios to them (which can be below 1 for the hint
refill, since a fresh hint costs no multiply-adds) say what the guard costs, not a bound. The
real client's guard is `rrpir_uipir::StorageGuard`; the simulator is cross-checked against it
(`cell_sim::simulator_agrees_with_the_real_client_under_the_guard`). The hint refill is priced
only here (it is a server download, `Client::move_pin_by_download`).

**Scale.** `--num-records N` overrides the id-space size for the layout (accounts keep their
ids, so `N` must be at least the trace's id space; a smaller value is an error). The event
stream is the same whatever `N` is; `N` changes only the layout (`ell`, `omega`, `k`, `hint_bytes`,
`L`, `c_x`). `N = 205,000,000` works in ops mode (the derived layout is printed).

## Clock mode (`--mode clock`, CSV `results/t7_clock.csv`)

The real client and server at a paper config (`--config`), **account id mod `N`** with `N`
the config's record count (so ids beyond it fold onto records), records of the config's width,
a balance change bumping the record's first `k` cells (each to `(old + 1) mod p`, so every
change is real). Strategies: `eager-direct` (prior work written directly: entries straight to
`patch_hint`, no `F`), `never`, `whole-be` (the shipped `BreakEven`) and `per-cell-be` at
`theta = n` and `--theta`/derived from the time prices. `Q` per day over the first
`--clock-days` (default 1) days; grid points above `--clock-q-cap` (default 1000/day) are
skipped, so a run stays under about 30 minutes per config: every query is precomputed once,
untimed (`Query` plus the server's `Answer`, in two passes: one with `Client` pendings, one
with bare query states for the direct patcher), then each strategy runs once. A
64 MiB cache-eviction pass precedes every timed decode, as in F1.

Reported per `(Q, strategy)`: the exact counts (`maintain_entries`, `rewind_cells`,
`settled_cells`, `settle_madds`, `pin_moves`, `decodes_checked`) and client seconds split into
`maintain_s` (`apply_transcript`), `rewind_s` (Rewind + Recover + Replay) and `settle_s`
(patches). Under the per-cell rule a query's `finish_counted` time includes its settles, which
the library does not time separately; the split repeats the decode on the settled client (after
another eviction pass) and attributes that time to rewind and the remainder to settle.
Seconds per simulated day divide by the simulated days. **Every decode is checked against a
shadow database** the bench updates itself (never read from the server), and the bench aborts on a
mismatch before any row is written for that strategy.

## Archive (`--mode archive`, CSV `results/t7_archive.csv`)

The trace through a real server and a real `TimeTravelClient`, on the same shape as clock mode.
At windows of 1 hour, 1 day and 1 week (300 / 7,200 / 50,400 blocks; `--archive-blocks`
limits the replay, default a week) it reports: the version archive's cumulative codec bytes, per
block and per changed cell, and the fixed-width alternative; the client index's size
(`index_points`, one stored point per changed cell; `index_payload_bytes`, 8 bytes per point,
a lower bound that omits hash-map overhead; `index_rss_delta_bytes`, the measured growth of the
process's resident set since the start of the replay, where the platform exposes it, `-`
otherwise); and the as-of latency (`finish_as_of`, calibrated `measure`) for the oldest version
of the window, its middle and the current version, for two probe records (`hot`: the record
changed in the most blocks, the worst case for the per-cell lookup; `typical`: the record of the
account in the middle of the first-seen order). Each as-of decode is checked against the probe
record's own history, kept outside the server.

The memory of a week is the point of this mode: about 222 million changed cells for
`simple-18`, a few GiB of index. Run it on the cloud VM; a day (`--archive-blocks 7200`) fits a
laptop (measured with a dev shape: 25.5 M entries in 5 s and about 500 MiB).
