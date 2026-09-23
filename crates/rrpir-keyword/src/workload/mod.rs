//! The `eth_getBalance` workload (paper §9): a trace-driven per-block op
//! generator over synthetic accounts, and the balance/checksum value codec
//! its values use.
//!
//! # Purpose
//!
//! This crate carries no trace data of its own. [`parse_block_counts`]
//! reads the `inserts`/`updates`/`deletes` columns, by name, from a
//! mainnet trace CSV a caller supplies — e.g. the canonical
//! `crates/rrpir-bench/data/cans2026-mainnet-window.csv` (per-block
//! mutation counts measured from the author's CANS 2026 deployment's own
//! 959-block mainnet window; see that file's own `PROVENANCE.md`) — and
//! [`WorkloadGenerator`] turns each block's counts into an actual
//! [`crate::KeywordOp`] sequence over synthetic addresses and balances.
//! Composing the two reproduces a deployment's *shape* (how much changes
//! per block) without this crate reproducing any real account data, or
//! duplicating whichever trace file a caller chooses to load.
//!
//! # Related files
//!
//! - `examples/eth_getbalance.rs` — a small end-to-end run over a short
//!   inline sample of counts.

pub mod generator;
pub mod value;

use crate::error::KeywordError;
pub use generator::{BalanceModel, BlockCounts, WorkloadGenerator};
pub use value::{MAX_BALANCE, VALUE_BYTES, decode_value, encode_value};

/// Parse a mainnet trace CSV into one [`BlockCounts`] per data row, reading
/// only the `inserts`/`updates`/`deletes` columns by name — so it accepts
/// either the minimal `block,inserts,updates,deletes` shape or a richer
/// one such as the canonical `block,inserts,updates,deletes,noop_deletes,
/// credits,touched_cells,delta_bytes` header (e.g.
/// `crates/rrpir-bench/data/cans2026-mainnet-window.csv`), in any column
/// order; every other column is ignored.
///
/// This crate carries no trace data of its own — callers load whichever
/// file they need (this workspace's canonical copy, or any other) and pass
/// its contents here.
///
/// # Errors
///
/// [`KeywordError::TraceParseError`] if `csv` has no header row, the
/// header is missing an `inserts`/`updates`/`deletes` column, or a data
/// row is missing a needed field or holds a non-numeric value in one —
/// this is real caller input (ONR-005), never a compile-time asset.
pub fn parse_block_counts(csv: &str) -> Result<Vec<BlockCounts>, KeywordError> {
    let mut lines = csv.lines().filter(|line| !line.trim().is_empty());
    let header = lines
        .next()
        .ok_or_else(|| KeywordError::TraceParseError("empty input, no header row".to_string()))?;
    let columns: Vec<&str> = header.split(',').map(str::trim).collect();
    let column_index = |name: &str| -> Result<usize, KeywordError> {
        columns.iter().position(|&c| c == name).ok_or_else(|| {
            KeywordError::TraceParseError(format!("header is missing column {name:?}"))
        })
    };
    let inserts_col = column_index("inserts")?;
    let updates_col = column_index("updates")?;
    let deletes_col = column_index("deletes")?;
    let needed = inserts_col.max(updates_col).max(deletes_col);

    let mut out = Vec::new();
    for (row_number, line) in lines.enumerate() {
        let fields: Vec<&str> = line.split(',').collect();
        if fields.len() <= needed {
            return Err(KeywordError::TraceParseError(format!(
                "row {row_number}: expected at least {} columns, got {}",
                needed + 1,
                fields.len()
            )));
        }
        let field = |col: usize| -> Result<u32, KeywordError> {
            fields[col].trim().parse().map_err(|_| {
                KeywordError::TraceParseError(format!(
                    "row {row_number}: {:?} is not a number",
                    fields[col]
                ))
            })
        };
        out.push(BlockCounts {
            inserts: field(inserts_col)?,
            updates: field(updates_col)?,
            deletes: field(deletes_col)?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The canonical trace's own header shape: extra columns
    /// (`noop_deletes`, `credits`, `touched_cells`, `delta_bytes`, and
    /// `block` itself) are all present and simply ignored.
    #[test]
    fn parse_block_counts_reads_the_canonical_header_shape() {
        let csv = "block,inserts,updates,deletes,noop_deletes,credits,touched_cells,delta_bytes\n\
                   25893198,6,145,3,0,16,1273,3811\n\
                   25893199,32,408,4,0,16,4078,12114\n";
        let counts = parse_block_counts(csv).unwrap();
        assert_eq!(
            counts,
            vec![
                BlockCounts {
                    inserts: 6,
                    updates: 145,
                    deletes: 3
                },
                BlockCounts {
                    inserts: 32,
                    updates: 408,
                    deletes: 4
                },
            ]
        );
    }

    #[test]
    fn parse_block_counts_reads_any_column_order() {
        let csv = "deletes,block,updates,inserts\n3,1,2,1\n";
        let counts = parse_block_counts(csv).unwrap();
        assert_eq!(
            counts,
            vec![BlockCounts {
                inserts: 1,
                updates: 2,
                deletes: 3
            }]
        );
    }

    #[test]
    fn parse_block_counts_rejects_a_missing_column() {
        let err = parse_block_counts("block,inserts,updates\n1,2,3\n").unwrap_err();
        assert!(matches!(err, KeywordError::TraceParseError(_)));
    }

    #[test]
    fn parse_block_counts_rejects_a_short_row() {
        let err = parse_block_counts("block,inserts,updates,deletes\n1,2,3\n").unwrap_err();
        assert!(matches!(err, KeywordError::TraceParseError(_)));
    }

    #[test]
    fn parse_block_counts_rejects_a_non_numeric_value() {
        let err = parse_block_counts("inserts,updates,deletes\nx,2,3\n").unwrap_err();
        assert!(matches!(err, KeywordError::TraceParseError(_)));
    }

    #[test]
    fn parse_block_counts_rejects_empty_input() {
        assert!(matches!(
            parse_block_counts(""),
            Err(KeywordError::TraceParseError(_))
        ));
    }
}
