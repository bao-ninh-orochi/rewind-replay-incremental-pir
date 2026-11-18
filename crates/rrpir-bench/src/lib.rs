#![warn(missing_docs)]
//! Benchmark binaries, paper constants, and the CSV report generator.
//!
//! Implements the paper's Sec. 8 (measured Table 1, Rewind-vs-patch, epoch
//! and staleness curves, pin policy) and Sec. 9 (time travel, incremental,
//! and the `eth_getBalance` workload) as a set of `clap`-parsed benchmark
//! binaries that write CSV under `results/`, plus the analytic
//! paper-constants module (`docs/paper-numbers.md`, ID `N0`) and a report
//! generator ([`report`]) that turns the CSVs into the paper's tables.
//!
//! # Module map
//!
//! | Module | Contents |
//! |---|---|
//! | [`cell_sim`] | the per-cell break-even rule `BE(θ)` and the per-cell offline optimum as pure counting (T5, T7) |
//! | [`cli`] | [`cli::CommonArgs`], the flags every bench binary shares, and the shared stub body for a not-yet-implemented bench |
//! | [`configs`] | [`configs::PaperConfig`], the paper's config matrix (`docs/paper-numbers.md`) |
//! | [`constants`] | Proposition 4.6 / Sec. 9 analytic constants (ID `N0`) |
//! | [`csv`] | [`csv::CsvSink`], one schema-checked CSV file per bench |
//! | [`mod@env`] | [`env::RunMeta`], the `git_commit`/`machine` provenance columns |
//! | [`error`] | [`BenchError`] |
//! | [`eth_trace`] | [`eth_trace::parse_trace_comparisons`], the CANS-deployment comparison columns of the T6 mainnet trace |
//! | [`ethdiff`] | the `ETHDIFF1` balance-change trace of T7: loader, dev generator, query schedule, event list |
//! | [`measure`] | [`measure::measure`]/[`measure::Stats`], the warm-up-then-repeat timing harness |
//! | [`report`] | [`report::build_report`], the CSV-to-Markdown/LaTeX report generator (ID → table map: `docs/paper-numbers.md`) |
//! | [`sim_rows`] | the policy-table columns T5 and T7 (ops mode) share, and the price/threshold flags |
//! | [`staleness_build`] | [`staleness_build::GrowingStaleness`] and batch builders with exact, guaranteed entry counts (T1, F1, F2) |
//! | [`t5_sim`] | the pure combinatorial pin-policy simulator and whole-state offline optimum (T5, T7) |
//! | [`t7_replay`] | T7 clock/archive: one block of changed accounts as real database updates, with a shadow database |
//! | [`throughput`] | [`throughput::answer_bytes`], the cells-vs-logical byte counts behind `Answer`'s GB/s columns |
//! | [`workload`] | seeded synthetic records and change sets |
//!
//! Bench targets (`benches/`, `harness = false`) are declared in
//! `Cargo.toml`; a target not yet implemented is a stub that parses
//! [`cli::CommonArgs`] and exits `0` (see [`cli::run_stub`]).

pub mod cell_sim;
pub mod cli;
pub mod configs;
pub mod constants;
pub mod csv;
pub mod env;
pub mod error;
pub mod eth_trace;
pub mod ethdiff;
pub mod measure;
pub mod report;
pub mod sim_rows;
pub mod staleness_build;
pub mod t5_sim;
pub mod t7_replay;
pub mod throughput;
pub mod workload;

pub use error::BenchError;
