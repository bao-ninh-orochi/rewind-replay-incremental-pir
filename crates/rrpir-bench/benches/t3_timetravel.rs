//! Stub for the time-travel costs (Sec. 6): server time/bytes at any target
//! version, client as-of overhead versus distance to the pin, history of one
//! record, archive bytes per version and index memory. Not yet implemented.
//! Paper config ID `T3` (`docs/paper-numbers.md`).

fn main() {
    rrpir_bench::cli::run_stub("t3_timetravel");
}
