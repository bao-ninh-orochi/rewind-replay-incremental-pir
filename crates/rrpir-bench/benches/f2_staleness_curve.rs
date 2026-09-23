//! Stub for the per-query client cost curve versus staleness `c` (Sec.
//! 8.1): `Query`+`Rewind`+`Recover`+`Replay`, `Recover` as the baseline,
//! server-side `Rewind`, client-restricted versus full `Rewind`. Not yet
//! implemented. Paper config ID `F2` (`docs/paper-numbers.md`).

fn main() {
    rrpir_bench::cli::run_stub("f2_staleness_curve");
}
