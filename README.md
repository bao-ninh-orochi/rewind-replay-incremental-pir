# Rewind and Replay: incremental and time-travel PIR

A preprocessing index PIR — FrodoPIR or SimplePIR — binds its client-side
hint to one fixed state of the server's database, so any later insert,
update, or delete would normally force the hint itself to be patched, at a
cost of `n` multiply-adds per changed cell. Rewind and Replay is a
construction that avoids that: instead of patching the hint, the client
corrects the server's raw, undecoded answer, subtracting the query's own
share of everything that changed since the hint was taken — one
multiply-add per changed cell — which yields exactly the answer the server
would have produced back when the hint was taken. Recover then decodes that
corrected answer with the same, unchanged hint.

Replay is a separate, cheaper step on the decoded record itself, not on the
LWE answer: it adds the record's own accumulated change to move the decoded
value from the hint's version to whichever version the client actually
wants, and it can stop at any version still kept in the archive, not only
the present one. Because Replay can land on any retained version, the same
Rewind/Recover/Replay steps also give a time-travel index PIR: the server
always answers at its current database state, and never learns which
record, or which version of it, the client is reading. The same pair
extends to a time-travel keyword PIR over a segmented cuckoo filter,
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
