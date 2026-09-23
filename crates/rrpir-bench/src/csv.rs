//! [`CsvSink`] — one CSV file per bench binary, refusing to mix schemas.
//!
//! # Purpose
//!
//! Every bench binary appends rows to its own `$RRPIR_RESULTS_DIR/<bench>.csv`
//! (default `results/`) across many separate invocations (one per config,
//! one per script run) — so the file must gain a header exactly once, and
//! any later invocation whose columns have changed (a bench binary edited to
//! add a column, run against an old CSV) must refuse rather than silently
//! interleave two row shapes in one file.
//!
//! # Related files
//!
//! - `crate::env` — `RunMeta`, the `git_commit`/`machine` columns every row
//!   also carries.

use crate::error::BenchError;
use std::io::Write;
use std::path::{Path, PathBuf};

/// An open CSV file under the results directory, header already written or
/// verified.
#[derive(Debug)]
pub struct CsvSink {
    file: std::fs::File,
}

impl CsvSink {
    /// Open (creating if needed) `$RRPIR_RESULTS_DIR/<bench>.csv` (default
    /// `results/`). Writes `header` if the file is new; refuses to append if
    /// an existing file's header differs.
    ///
    /// # Errors
    ///
    /// [`BenchError::CsvHeaderMismatch`] if the file exists with a different
    /// header; [`BenchError::Io`] on any filesystem failure.
    pub fn open(bench: &str, header: &[&str]) -> Result<Self, BenchError> {
        Self::open_in(&results_dir(), bench, header)
    }

    /// [`Self::open`], but in an explicit directory rather than
    /// `$RRPIR_RESULTS_DIR` — the seam that keeps this crate's own tests
    /// from touching real result files or the process environment.
    fn open_in(dir: &Path, bench: &str, header: &[&str]) -> Result<Self, BenchError> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{bench}.csv"));
        let header_line = header.join(",");

        let exists = path.is_file();
        if exists {
            let existing = std::fs::read_to_string(&path)?;
            let found = existing.lines().next().unwrap_or("");
            if found != header_line {
                return Err(BenchError::CsvHeaderMismatch {
                    path: path.display().to_string(),
                    expected: header_line,
                    found: found.to_string(),
                });
            }
        }

        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        if !exists {
            writeln!(file, "{header_line}")?;
        }
        Ok(Self { file })
    }

    /// Append one row: `fields`, joined with `,`, terminated with a newline.
    /// The caller has already formatted every field (numbers via
    /// `.to_string()`, etc.) — this type does no quoting or escaping, since
    /// every field this crate ever writes is a plain number, identifier, or
    /// git commit hash, never a value that could itself contain a comma.
    pub fn row(&mut self, fields: &[String]) -> Result<(), BenchError> {
        writeln!(self.file, "{}", fields.join(","))?;
        Ok(())
    }
}

/// `$RRPIR_RESULTS_DIR`, defaulting to `results/` (relative to the current
/// directory, which `scripts/*.sh` always set to the workspace root).
/// `pub`: `crate::report`'s binary reads the same variable, to find the
/// CSVs a prior bench run wrote, rather than duplicating this lookup.
pub fn results_dir() -> PathBuf {
    std::env::var("RRPIR_RESULTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("results"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh scratch directory per test, under the OS temp dir — avoids
    /// both a new dependency (no `tempfile`) and any race with a sibling
    /// test or with the real `results/` directory (this crate's tests never
    /// touch `$RRPIR_RESULTS_DIR` or call `CsvSink::open` directly).
    fn scratch_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("rrpir-bench-csv-test-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn open_writes_header_once_then_appends() {
        let dir = scratch_dir("append");
        let header = ["a", "b"];
        {
            let mut sink = CsvSink::open_in(&dir, "bench", &header).unwrap();
            sink.row(&["1".to_string(), "2".to_string()]).unwrap();
        }
        {
            let mut sink = CsvSink::open_in(&dir, "bench", &header).unwrap();
            sink.row(&["3".to_string(), "4".to_string()]).unwrap();
        }
        let contents = std::fs::read_to_string(dir.join("bench.csv")).unwrap();
        assert_eq!(contents, "a,b\n1,2\n3,4\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn csv_header_mismatch_is_refused() {
        let dir = scratch_dir("mismatch");
        {
            let mut sink = CsvSink::open_in(&dir, "bench", &["a", "b"]).unwrap();
            sink.row(&["1".to_string(), "2".to_string()]).unwrap();
        }
        let err = CsvSink::open_in(&dir, "bench", &["a", "b", "c"]).unwrap_err();
        assert!(matches!(err, BenchError::CsvHeaderMismatch { .. }));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn different_bench_names_get_different_files() {
        let dir = scratch_dir("distinct");
        CsvSink::open_in(&dir, "bench_one", &["a"]).unwrap();
        CsvSink::open_in(&dir, "bench_two", &["a", "b"]).unwrap();
        assert!(dir.join("bench_one.csv").exists());
        assert!(dir.join("bench_two.csv").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
