//! `report` -- turns every CSV under `$RRPIR_RESULTS_DIR` into the paper's
//! tables: `results/report/summary.md` (Markdown) and
//! `results/report/tables.tex` (LaTeX, booktabs style). See
//! `rrpir_bench::report` for the per-ID column choices and the T2
//! derivation.
//!
//! Takes no flags beyond `--help` -- there is nothing to parametrize, it
//! reads whatever CSVs a prior `scripts/*.sh` run left under
//! `$RRPIR_RESULTS_DIR` (default `results/`) and writes both files under
//! `<that dir>/report/`, creating it if needed. A missing CSV renders as
//! "not run" in the relevant section rather than an error; this binary
//! itself exits non-zero only if it cannot read the results directory or
//! write its output (a real I/O failure, never a bad CSV).

use rrpir_bench::csv::results_dir;
use rrpir_bench::env::RunMeta;
use rrpir_bench::report::{DirCsvSource, build_report};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!(
            "report: turn every CSV under $RRPIR_RESULTS_DIR into results/report/summary.md \
             and results/report/tables.tex.\n\nUsage:\n  cargo run -p rrpir-bench --release \
             --bin report"
        );
        return Ok(());
    }

    let dir = results_dir();
    let out_dir = dir.join("report");
    std::fs::create_dir_all(&out_dir)?;

    let meta = RunMeta::from_env();
    let source = DirCsvSource::new(dir);
    let report = build_report(&source, &meta);

    let summary_path = out_dir.join("summary.md");
    let tables_path = out_dir.join("tables.tex");
    std::fs::write(&summary_path, &report.markdown)?;
    std::fs::write(&tables_path, &report.latex)?;

    println!("report: wrote {}", summary_path.display());
    println!("report: wrote {}", tables_path.display());
    Ok(())
}
