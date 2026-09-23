//! The CANS-deployment comparison columns of the canonical mainnet trace
//! (paper §9): `block`, `touched_cells`, `delta_bytes`.
//!
//! # Purpose
//!
//! `crates/rrpir-bench/data/cans2026-mainnet-window.csv` carries the
//! 959-block window's per-block operation counts (read by
//! [`rrpir_keyword::workload::parse_block_counts`], which by design
//! (`crates/rrpir-keyword/CLAUDE.md`) only reads the replayable
//! `inserts`/`updates`/`deletes` columns and knows nothing of the
//! deployment's own reported figures) *and* the deployment's own reported
//! per-block cost, kept only for a side-by-side comparison
//! (`crates/rrpir-bench/data/PROVENANCE.md`). This module reads the
//! latter, so `t6_eth` can print its own measured `entries`/`codec_bytes`
//! next to `touched_cells`/`delta_bytes` for the same block.
//!
//! # Design
//!
//! By-name, any-column-order parsing, deliberately mirroring
//! [`rrpir_keyword::workload::parse_block_counts`]'s own convention line
//! for line rather than sharing code across the crate boundary — that
//! crate carries no trace data or comparison notion of its own, and this
//! one has no reason to depend on it just for a parser.
//!
//! # Related files
//!
//! - `crates/rrpir-bench/data/PROVENANCE.md` — column definitions and
//!   provenance of the source figures.
//! - `benches/t6_eth.rs` — the sole consumer; parses the same file with
//!   both this function and `parse_block_counts`, and relies on the two
//!   producing the same number of rows in the same order.

use crate::error::BenchError;

/// One trace row's CANS-deployment comparison figures (paper §9): the
/// mainnet block number, and the cell/byte counts the deployment's own
/// hint patch produced for that block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceComparison {
    /// Mainnet block number (`crates/rrpir-bench/data/PROVENANCE.md`).
    pub block: u64,
    /// `Z_p` cells the deployment's hint patch changed in this block.
    pub touched_cells: u32,
    /// Bytes of the deployment's own per-block delta encoding.
    pub delta_bytes: u32,
}

/// Parse `block`/`touched_cells`/`delta_bytes`, by name, in any column
/// order — every other column (`inserts`, `updates`, `noop_deletes`,
/// `credits`, ...) is ignored.
///
/// # Errors
///
/// [`BenchError::TraceParseError`] if `csv` has no header row, the header
/// is missing one of the three columns, or a data row is missing a needed
/// field or holds a non-numeric value in one — this reads a file the
/// caller supplies, never a compile-time asset (ONR-005).
pub fn parse_trace_comparisons(csv: &str) -> Result<Vec<TraceComparison>, BenchError> {
    let mut lines = csv.lines().filter(|line| !line.trim().is_empty());
    let header = lines
        .next()
        .ok_or_else(|| BenchError::TraceParseError("empty input, no header row".to_string()))?;
    let columns: Vec<&str> = header.split(',').map(str::trim).collect();
    let column_index = |name: &str| -> Result<usize, BenchError> {
        columns.iter().position(|&c| c == name).ok_or_else(|| {
            BenchError::TraceParseError(format!("header is missing column {name:?}"))
        })
    };
    let block_col = column_index("block")?;
    let touched_col = column_index("touched_cells")?;
    let delta_col = column_index("delta_bytes")?;
    let needed = block_col.max(touched_col).max(delta_col);

    let mut out = Vec::new();
    for (row_number, line) in lines.enumerate() {
        let fields: Vec<&str> = line.split(',').collect();
        if fields.len() <= needed {
            return Err(BenchError::TraceParseError(format!(
                "row {row_number}: expected at least {} columns, got {}",
                needed + 1,
                fields.len()
            )));
        }
        let field = |col: usize| -> Result<&str, BenchError> { Ok(fields[col].trim()) };
        let parse_u64 = |col: usize| -> Result<u64, BenchError> {
            field(col)?.parse().map_err(|_| {
                BenchError::TraceParseError(format!(
                    "row {row_number}: {:?} is not a number",
                    fields[col]
                ))
            })
        };
        let parse_u32 = |col: usize| -> Result<u32, BenchError> {
            field(col)?.parse().map_err(|_| {
                BenchError::TraceParseError(format!(
                    "row {row_number}: {:?} is not a number",
                    fields[col]
                ))
            })
        };
        out.push(TraceComparison {
            block: parse_u64(block_col)?,
            touched_cells: parse_u32(touched_col)?,
            delta_bytes: parse_u32(delta_col)?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The canonical trace's own header shape: extra columns are ignored.
    #[test]
    fn parse_trace_comparisons_reads_the_canonical_header_shape() {
        let csv = "block,inserts,updates,deletes,noop_deletes,credits,touched_cells,delta_bytes\n\
                   25893198,6,145,3,0,16,1273,3811\n\
                   25893199,32,408,4,0,16,4078,12114\n";
        let rows = parse_trace_comparisons(csv).unwrap();
        assert_eq!(
            rows,
            vec![
                TraceComparison {
                    block: 25_893_198,
                    touched_cells: 1273,
                    delta_bytes: 3811
                },
                TraceComparison {
                    block: 25_893_199,
                    touched_cells: 4078,
                    delta_bytes: 12114
                },
            ]
        );
    }

    #[test]
    fn parse_trace_comparisons_reads_any_column_order() {
        let csv = "delta_bytes,block,touched_cells\n10,1,2\n";
        let rows = parse_trace_comparisons(csv).unwrap();
        assert_eq!(
            rows,
            vec![TraceComparison {
                block: 1,
                touched_cells: 2,
                delta_bytes: 10
            }]
        );
    }

    #[test]
    fn parse_trace_comparisons_rejects_a_missing_column() {
        let err = parse_trace_comparisons("block,touched_cells\n1,2\n").unwrap_err();
        assert!(matches!(err, BenchError::TraceParseError(_)));
    }

    #[test]
    fn parse_trace_comparisons_rejects_a_short_row() {
        let err = parse_trace_comparisons("block,touched_cells,delta_bytes\n1,2\n").unwrap_err();
        assert!(matches!(err, BenchError::TraceParseError(_)));
    }

    #[test]
    fn parse_trace_comparisons_rejects_a_non_numeric_value() {
        let err = parse_trace_comparisons("block,touched_cells,delta_bytes\nx,2,3\n").unwrap_err();
        assert!(matches!(err, BenchError::TraceParseError(_)));
    }

    #[test]
    fn parse_trace_comparisons_rejects_empty_input() {
        assert!(matches!(
            parse_trace_comparisons(""),
            Err(BenchError::TraceParseError(_))
        ));
    }

    /// The real canonical trace file parses cleanly end to end, at the
    /// row count `benches/t6_eth.rs` relies on matching
    /// `parse_block_counts`'s own parse of the same file.
    #[test]
    fn parse_trace_comparisons_matches_the_real_canonical_file() {
        let csv = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/data/cans2026-mainnet-window.csv"
        ))
        .expect("canonical trace file must exist");
        let rows = parse_trace_comparisons(&csv).unwrap();
        assert_eq!(rows.len(), 959);
        assert_eq!(rows[0].block, 25_893_198);
    }
}
