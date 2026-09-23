//! `paper_constants` -- prints and records Proposition 4.6's non-triviality
//! constants (Sec. 4.4, Sec. 8.1) and the Sec. 9 archive-size projections,
//! computed from formulas, never hand-typed: the paper's illustrative 1 GiB
//! `SimplePIR` example (`n=2^10`) and the same shape recomputed at the
//! deployed `n=1275` (`docs/parameters.md`). Paper config ID `N0`
//! (`docs/paper-numbers.md`).
//!
//! Takes no flags -- there is nothing to parametrize: `N0` is exactly these
//! two fixed `n` values and the fixed Sec. 9 figures the paper's own text
//! states. Writes one row per `n` to `results/n0_constants.csv`
//! (`$RRPIR_RESULTS_DIR` overrides the directory) and prints a
//! human-readable table to stdout.

use rrpir_bench::constants::{archive_projection, illustrative_shape};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;

const HEADER: &[&str] = &[
    "bench",
    "lwe_dim",
    "num_records",
    "record_bits",
    "record_cells",
    "records_per_row",
    "rows",
    "cols",
    "plaintext_bits",
    "hint_bytes",
    "hint_mib",
    "db_bits",
    "theta",
    "l_bits",
    "threshold_fraction",
    "threshold_percent",
    "c_times_cells",
    "c_times_fraction",
    "c_times_percent",
    "git_commit",
    "machine",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("n0_constants", HEADER)?;

    println!(
        "Proposition 4.6 constants, 1 GiB SimplePIR shape (N=2^20, w=1024, pb=8, rho=omega=2^15):"
    );
    println!(
        "{:<8} {:>14} {:>10} {:>10} {:>4} {:>12} {:>10}",
        "n", "hint_bytes", "hint_MiB", "theta", "L", "threshold%", "c_x%"
    );
    for &n in &[1024u32, 1275] {
        let s = illustrative_shape(n);
        let hint_mib = s.hint_bytes as f64 / (1024.0 * 1024.0);
        println!(
            "{:<8} {:>14} {:>10.3} {:>10.6} {:>4} {:>12.4} {:>10.4}",
            n,
            s.hint_bytes,
            hint_mib,
            s.theta,
            s.l_bits,
            s.threshold_fraction * 100.0,
            s.c_times_fraction * 100.0
        );
        sink.row(&[
            "n0_constants".to_string(),
            n.to_string(),
            s.num_records.to_string(),
            s.record_bits.to_string(),
            s.record_cells.to_string(),
            s.records_per_row.to_string(),
            s.rows.to_string(),
            s.cols.to_string(),
            s.plaintext_bits.to_string(),
            s.hint_bytes.to_string(),
            format!("{hint_mib:.6}"),
            s.db_bits.to_string(),
            format!("{:.10}", s.theta),
            s.l_bits.to_string(),
            format!("{:.10}", s.threshold_fraction),
            format!("{:.6}", s.threshold_fraction * 100.0),
            s.c_times_cells.to_string(),
            format!("{:.10}", s.c_times_fraction),
            format!("{:.6}", s.c_times_fraction * 100.0),
            meta.git_commit.clone(),
            meta.machine.clone(),
        ])?;
    }

    // Sec. 9 cites the CANS 2026 eth_getBalance deployment's reported
    // per-block transcript size (10.8 kB), block rate (7200/day), and store
    // size (23.6 GB); these projections are not this crate's own
    // measurement (a trace-driven measurement is a separate, later bench).
    let proj = archive_projection(10.8, 7200.0, 23.6);
    println!();
    println!("Section 9 archive projections (10.8 kB/block, 7200 blocks/day, 23.6 GB store):");
    println!(
        "  {:.2} MB/day, {:.2} GB/week, {:.2} GB/30 days, ~{:.1} months to outgrow the store",
        proj.mb_per_day, proj.gb_per_week, proj.gb_per_30_days, proj.months_to_outgrow_store
    );

    Ok(())
}
