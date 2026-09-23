//! Stub for the pin-policy comparison (Sec. 8.2, exact counts, no crypto):
//! queries until the break-even rule fires, the single-changed-cell
//! 2-competitive trace, and the observed ratio against the offline optimum
//! on synthetic traces. Not yet implemented. Paper config ID `T5`
//! (`docs/paper-numbers.md`).

fn main() {
    rrpir_bench::cli::run_stub("t5_pin_policy");
}
