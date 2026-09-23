#![warn(missing_docs)]
//! Time-travel keyword PIR over a key-value segmented cuckoo filter (KV-SCF).
//!
//! Implements the paper's §7 (Theorem 7.1: as-of keyword queries vs a
//! per-version reference, present/absent keys, relocations, rebuild
//! boundary) by combining `rrpir-timetravel` with the `segmented-cuckoo`
//! key-value store (a pinned git dependency on `orochi-network/IKPIR`), and
//! §9's `eth_getBalance` workload built on top of it.
//!
//! Planned modules (populated in S5): `KeywordServer`; `KeywordClient`;
//! `workload` (the `eth_getBalance` trace-driven workload).
