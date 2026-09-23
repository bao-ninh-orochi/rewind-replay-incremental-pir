# Rewind and Replay: incremental and time-travel PIR

Rewind and Replay is a private information retrieval (PIR) construction that
keeps a client's preprocessed hint fixed while the server-side database
changes underneath it. Rather than re-issuing a new hint after every batch of
inserts, updates, and deletes, the client folds a compact transcript of the
changes back onto an already-decoded answer — Rewind — recovering exactly
what the current answer would have decoded to at the hint's own, older
version, no matter how stale that hint has grown.

The same mechanism runs the other way: Replay moves a rewound answer forward
to any recorded version of the database, turning an incremental index PIR
into a time-travel index PIR — a client can ask "what was this record at
version t" as cheaply as it can ask about the present. The same Rewind/Replay
pair extends to a time-travel keyword PIR over a segmented cuckoo filter,
illustrated by an `eth_getBalance` workload.

Status: under construction — see the implementation plan.

## Crates

| Crate | Paper | Purpose |
|---|---|---|
| [`rrpir-lwe`](crates/rrpir-lwe) | §4.1 | FrodoPIR + SimplePIR base schemes: setup, query, answer, recover, entry-level hint patch |
| [`rrpir-uipir`](crates/rrpir-uipir) | §3.2, §4 | Updatable index PIR: transcripts, DBMutation, Staleness, Rewind, Replay, server/client, pin moves |
| [`rrpir-iipir`](crates/rrpir-iipir) | §5 | Incremental index PIR: `⊥` slots, valid batches, resizing, growth without a new hint |
| [`rrpir-timetravel`](crates/rrpir-timetravel) | §6 | Version archive, as-of queries, history, retention, moved pins |
| [`rrpir-keyword`](crates/rrpir-keyword) | §7, §9 | Time-travel keyword PIR over a segmented cuckoo filter; `eth_getBalance` workload |
| [`rrpir-bench`](crates/rrpir-bench) | §8, §9 | Benchmark binaries (CSV), paper constants, report generator |

Dependency direction:

```
rrpir-lwe ← rrpir-uipir ← rrpir-iipir
                      ↖ rrpir-timetravel (depends on uipir; iipir as dev-dep)
rrpir-timetravel ← rrpir-keyword → segmented-cuckoo (git)
all ← rrpir-bench
```

## License

Licensed under the Apache License, Version 2.0 (see [`LICENSE`](LICENSE)).
See [`NOTICE`](NOTICE) for third-party attributions.
