//! Stub for the client-work-per-epoch comparison (Sec. 4.5, Sec. 8.2):
//! patch-every-batch, deferred patch, Rewind with a fixed pin, and Rewind
//! with the break-even pin-moving rule, versus queries per epoch `Q`. Not
//! yet implemented. Paper config ID `F1` (`docs/paper-numbers.md`).

fn main() {
    rrpir_bench::cli::run_stub("f1_epoch");
}
