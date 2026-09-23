# Benchmark machine

The development machine used for the dev-scale runs in this repository's
history (`dev-frodo`/`dev-simple`, and any other run whose CSV rows carry the
`machine` value below). Paper-scale runs may use a different, more capable
machine; every CSV row names its own `machine` (`RRPIR_MACHINE`,
`scripts/lib.sh`), so a number is never separated from the hardware that
produced it.

Captured verbatim from `scripts/machine-info.sh` on 2026-09-23:

```
OS:       Darwin 27.0.0
CPU:      Apple M1
Cores:    8
Memory:   16 GiB
Rust:     rustc 1.98.1 (48a229cea 2026-09-01)
Hostname: Bao-Ninh
```
