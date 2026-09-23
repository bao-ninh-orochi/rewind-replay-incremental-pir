# rrpir-bench

Benchmark binaries for every paper table, the shared paper-constants module,
and the CSV → report generator. Depends on all five protocol crates plus
`segmented-cuckoo`.

Paper section: §8 (Table 1, Rewind-vs-patch, epoch/staleness curves, pin
policy), §9 (time travel, incremental, `eth_getBalance`).

Status: skeleton — no bench targets yet (`autobenches = false`; see the
implementation plan).
