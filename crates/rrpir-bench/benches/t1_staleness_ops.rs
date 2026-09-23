//! Stub for the staleness-update half of Table 1 (Sec. 8.1): `DBMutation`,
//! transcript entries/bytes, `StalenessUpdate`, `Rewind` (client-full,
//! client-restricted, server), `Replay`, and patch-per-changed-cell costs.
//! Not yet implemented. Paper config ID `T1` (`docs/paper-numbers.md`).

fn main() {
    rrpir_bench::cli::run_stub("t1_staleness_ops");
}
