#![warn(missing_docs)]
//! Benchmark binaries, paper constants, and the CSV report generator.
//!
//! Implements the paper's §8 (measured Table 1, Rewind-vs-patch, epoch and
//! staleness curves, pin policy) and §9 (time travel, incremental, and the
//! `eth_getBalance` workload) as a set of `clap`-parsed benchmark binaries
//! that write CSV under `results/`, plus the shared paper-constants module
//! (`docs/paper-numbers.md`) and the report generator that turns the CSVs
//! into the paper's tables.
//!
//! Planned modules (populated in S6, `autobenches = false` until then):
//! `configs` (the paper's config matrix, §6); shared bench helpers; the
//! per-table bench binaries; `report` (CSV → Markdown/LaTeX).
