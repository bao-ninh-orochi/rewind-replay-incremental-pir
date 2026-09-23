//! The `eth_getBalance` workload (paper §9): a trace-driven per-block op
//! generator over synthetic accounts, and the balance/checksum value
//! codec its values use.
//!
//! # Purpose
//!
//! [`mainnet_959`] loads the committed per-block insert/update/delete
//! counts measured from the author's CANS 2026 deployment (`d`=2 KV-SCF,
//! 959 consecutive mainnet blocks — provenance in
//! `data/eth_getbalance_blocks.csv`'s header); [`WorkloadGenerator`] turns
//! each block's counts into an actual [`crate::KeywordOp`] sequence over
//! synthetic addresses and balances (master plan D8: real counts,
//! synthetic content). Composing the two reproduces the deployment's
//! *shape* (how much changes per block) without reproducing any real
//! account data.
//!
//! # Related files
//!
//! - `examples/eth_getbalance.rs` — a small end-to-end run over a handful
//!   of trace blocks.
//! - `data/eth_getbalance_blocks.csv` — the committed trace.

pub mod generator;
pub mod value;

pub use generator::{BlockCounts, WorkloadGenerator};
pub use value::{MAX_BALANCE, VALUE_BYTES, decode_value, encode_value};

/// The trace committed alongside this crate (see the file's own header
/// comment for full provenance): `block,inserts,updates,deletes`, 959
/// mainnet blocks.
const TRACE_CSV: &str = include_str!("../../data/eth_getbalance_blocks.csv");

/// One trace block: its (informational) mainnet block number and the
/// insert/update/delete counts measured for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceBlock {
    /// The mainnet block number this row was measured at (informational
    /// only — nothing in this crate depends on its value).
    pub block: u64,
    /// The counts to replay for this block.
    pub counts: BlockCounts,
}

/// Parse the committed 959-block trace (`data/eth_getbalance_blocks.csv`).
///
/// The file is a compile-time asset this crate ships and tests, not
/// caller input, so a malformed row indicates a bug in the committed data
/// itself rather than something a caller could trigger — hence the
/// `expect`s below (ONR-005 is about untrusted *runtime* input; this data
/// is fixed at compile time and covered by
/// `trace_loads_expected_row_count`).
pub fn mainnet_959() -> Vec<TraceBlock> {
    TRACE_CSV
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .skip(1) // the "block,inserts,updates,deletes" header row
        .map(|line| {
            let mut fields = line.split(',');
            let mut next = |what: &'static str| -> u64 {
                fields
                    .next()
                    .unwrap_or_else(|| panic!("trace row missing field {what}: {line:?}"))
                    .trim()
                    .parse()
                    .unwrap_or_else(|e| panic!("trace row field {what} is not a number: {e}"))
            };
            let block = next("block");
            let inserts = next("inserts");
            let updates = next("updates");
            let deletes = next("deletes");
            TraceBlock {
                block,
                counts: BlockCounts {
                    inserts: inserts as u32,
                    updates: updates as u32,
                    deletes: deletes as u32,
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_loads_expected_row_count() {
        let rows = mainnet_959();
        assert_eq!(rows.len(), 959);
        // Spot-check the first row against the source CSV (see the data
        // file's header for provenance).
        assert_eq!(rows[0].block, 25_893_198);
        assert_eq!(
            rows[0].counts,
            BlockCounts {
                inserts: 6,
                updates: 145,
                deletes: 3
            }
        );
    }

    #[test]
    fn trace_block_numbers_are_strictly_increasing() {
        let rows = mainnet_959();
        for pair in rows.windows(2) {
            assert!(pair[1].block > pair[0].block);
        }
    }
}
