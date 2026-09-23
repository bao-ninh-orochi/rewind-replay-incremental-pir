# `cans2026-mainnet-window.csv` — provenance

Per-block mutation counts of Ethereum mainnet blocks 25,893,198–25,894,156 (959 consecutive
blocks, 2026-09-03 00:46–03:54 UTC), as applied by the private `eth_getBalance` deployment of
the authors' CANS 2026 keyword PIR (RisePIR-S over a KV-SCF with `(d, z) = (2, 4)` and 2^28
slots). They are the per-block figures the paper's §9 quotes: on average 433 changed accounts
per block (400.21 updates, 26.10 inserts, 6.94 deletes), 3 559 changed cells and a 10.8 kB
transcript.

## Source

A column subset of `docs/data/deployment-20260903/server-blocks-window.csv` in the CANS 2026
`private-eth-getbalance` artifact (campaign commit `b37e4ee`; source file SHA-256
`041a736c8125c9b4c90fbb7b55a3b4cf9c95f947877cdfd5f27a1d8256dc64b5`). Rows are unchanged and in
the original order; only the columns below are kept. The source's own README documents how
the window was cut from the server's full log.

## Columns

| column | meaning |
|---|---|
| `block` | mainnet block number; one row = one finalized block = one version (one batch) |
| `inserts` | accounts that became non-zero in this block (new keys) |
| `updates` | accounts whose balance changed and stayed non-zero (includes the 16 withdrawal credits) |
| `deletes` | accounts drained to zero, removed from the store |
| `noop_deletes` | drains of accounts that were not in the store (no store change) |
| `credits` | beacon-chain withdrawal credits in the block (already counted in `updates`) |
| `touched_cells` | `Z_p` cells the deployment's hint patch changed in this block |
| `delta_bytes` | bytes of the deployment's per-block delta encoding |

## How this repository uses it

`t6_eth` replays the block sequence: each row's `inserts`, `updates` and `deletes` become that
many keyword operations of that kind in one batch. **Keys and balance changes are synthetic**
(random 20-byte addresses, random balance deltas); only the per-block operation counts come
from mainnet. `touched_cells` and `delta_bytes` are kept only to compare the transcript this
repository produces with the deployment's, block by block.
