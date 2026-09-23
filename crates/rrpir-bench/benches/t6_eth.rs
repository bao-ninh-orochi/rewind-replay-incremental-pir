//! Stub for the `eth_getBalance` workload (Sec. 9): per-block op counts
//! replayed from the mainnet trace, transcript entries/bytes per block,
//! archive per day/week/30 days, as-of keyword query cost, and history of
//! one address. Not yet implemented. Paper config ID `T6`
//! (`docs/paper-numbers.md`); trace provenance in
//! `crates/rrpir-bench/data/PROVENANCE.md`.

fn main() {
    rrpir_bench::cli::run_stub("t6_eth");
}
