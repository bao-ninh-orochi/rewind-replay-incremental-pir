//! [`BenchError`] — this crate's error type for CSV I/O and paper-config
//! lookups.
//!
//! # Design
//!
//! A flat, hand-rolled enum (house style: no `thiserror`/`anyhow`). The
//! `Io` variant carries the underlying [`std::io::Error`]'s message as a
//! `String` rather than the error itself, so `BenchError` stays `Clone` +
//! `PartialEq` + `Eq` and is directly comparable in tests — this crate's
//! counterpart to `rrpir_lwe::LweError` keeping every field `Copy`; an I/O
//! error cannot be, so its `Display` text is captured instead.

use std::fmt;

/// Errors returned by this crate's CSV and config-lookup entry points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BenchError {
    /// [`crate::csv::CsvSink::open`]: the file at `path` already exists with
    /// a different header — refusing to mix two row schemas in one CSV.
    CsvHeaderMismatch {
        /// The file that was rejected.
        path: String,
        /// The header this run wanted to write.
        expected: String,
        /// The header already on disk.
        found: String,
    },
    /// Any I/O failure opening or writing a CSV file. Message only
    /// (`std::io::Error` is not `PartialEq`) — see the module docs.
    Io(String),
    /// [`crate::configs::by_name`]: no paper config is registered under
    /// this name.
    UnknownConfig {
        /// The name that was looked up.
        name: String,
    },
    /// [`crate::eth_trace::parse_trace_comparisons`]: a trace CSV has no
    /// header row, is missing a needed column, or holds a non-numeric or
    /// too-short data row.
    TraceParseError(String),
    /// [`crate::ethdiff::parse`]: an `ETHDIFF1` trace file is malformed (bad
    /// magic, truncated, an id outside the id space, unsorted ids, trailing
    /// bytes). Caller input, never a panic.
    TraceFormat(String),
    /// [`crate::report::Table::parse`]: a results CSV has no header row, or
    /// a data row has fewer fields than the header — reading a file a prior
    /// bench run wrote, never a compile-time asset (ONR-005). A merely
    /// *missing* CSV is not this variant (`report` prints "not run" for
    /// that instead of erroring).
    ReportParseError(String),
}

impl fmt::Display for BenchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CsvHeaderMismatch {
                path,
                expected,
                found,
            } => write!(
                f,
                "{path}: refusing to append rows with a different header (existing: {found}; this run: {expected})"
            ),
            Self::Io(msg) => write!(f, "I/O error: {msg}"),
            Self::UnknownConfig { name } => write!(f, "unknown paper config: {name}"),
            Self::TraceParseError(msg) => write!(f, "trace parse error: {msg}"),
            Self::TraceFormat(msg) => write!(f, "malformed ETHDIFF1 trace: {msg}"),
            Self::ReportParseError(msg) => write!(f, "report: results CSV parse error: {msg}"),
        }
    }
}

impl std::error::Error for BenchError {}

impl From<std::io::Error> for BenchError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_variant_displays_something_specific() {
        let variants = [
            BenchError::CsvHeaderMismatch {
                path: "results/x.csv".into(),
                expected: "a,b".into(),
                found: "a,b,c".into(),
            },
            BenchError::Io("disk full".into()),
            BenchError::UnknownConfig {
                name: "nope".into(),
            },
            BenchError::TraceParseError("bad row".into()),
            BenchError::TraceFormat("bad magic".into()),
            BenchError::ReportParseError("bad row".into()),
        ];
        let mut seen = std::collections::HashSet::new();
        for v in variants {
            let msg = v.to_string();
            assert!(!msg.is_empty());
            assert!(seen.insert(msg), "duplicate Display message for {v:?}");
        }
    }

    #[test]
    fn io_error_round_trips_through_from() {
        let io_err = std::io::Error::other("boom");
        let err: BenchError = io_err.into();
        assert!(matches!(err, BenchError::Io(msg) if msg.contains("boom")));
    }
}
