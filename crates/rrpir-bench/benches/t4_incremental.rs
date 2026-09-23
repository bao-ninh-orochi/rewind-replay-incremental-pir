//! Stub for the incremental-index costs (Sec. 5): insert/update/delete
//! throughput, amortized server work per insert over a doubling resize run,
//! and growth without a new hint. Not yet implemented. Paper config ID `T4`
//! (`docs/paper-numbers.md`).

fn main() {
    rrpir_bench::cli::run_stub("t4_incremental");
}
