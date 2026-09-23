//! `Answer` throughput accounting: the two GB/s framings `t1_lwe_ops`
//! reports for the server's `Answer` operation.
//!
//! # Purpose
//!
//! `Answer` (paper Sec. 4.1: `ans = qu*D`) scans the whole `rho x omega`
//! matrix regardless of how tightly records are packed into cells, so there
//! are two distinct, both legitimate, byte counts to divide by the same
//! elapsed time:
//!
//! - **cells** (`answer_bytes().0`): `rho * omega * 4` bytes -- the literal
//!   number of stored `u32` cells the server's matvec touches. This is the
//!   honest memory/matvec bandwidth figure, and it can exceed the payload
//!   whenever the layout pads (unused row capacity beyond `num_records`, or
//!   unused columns beyond `records_per_row * record_cells`).
//! - **logical** (`answer_bytes().1`): `num_records * record_bits / 8`
//!   bytes -- the true application-level payload, independent of cell
//!   packing. `record_cells * plaintext_bits` is *not* the same quantity
//!   whenever `plaintext_bits` does not evenly divide `record_bits`
//!   (`frodo-16`, `pb=10`, `record_bits=8192`: `record_cells =
//!   ceil(8192/10) = 820`, so `record_cells*plaintext_bits = 8200` bits,
//!   8 bits more than `record_bits` per record -- `frodo-18`/`simple-18`,
//!   `pb=9`, are the other two paper configs where this rounding bites).
//!   Using `record_bits` directly (the config's own field, before the
//!   noise-budget derivation rounds it up into whole cells) avoids that
//!   rounding entirely, so `logical` never depends on which `plaintext_bits`
//!   the noise budget happened to choose.

use rrpir_lwe::Layout;

/// `(cells_bytes, logical_bytes)` for one `Answer` over `layout`, at the
/// config's original `record_bits` (see the module docs for why these two
/// counts differ and why `logical_bytes` must come from `record_bits`
/// rather than from `layout.record_cells() * plaintext_bits`).
pub fn answer_bytes(layout: &Layout, record_bits: u32) -> (u64, u64) {
    let cells_bytes = u64::from(layout.rows()) * u64::from(layout.cols()) * 4;
    let logical_bytes = u64::from(layout.num_records()) * u64::from(record_bits) / 8;
    (cells_bytes, logical_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrpir_lwe::{DEFAULT_KAPPA, Frodo, index_pir_params};

    /// `frodo-16`'s shape (`num_records=2^16`, `record_bits=8192`) picks
    /// `pb=10`, `w=820` (`ceil(8192/10)=820`, confirmed by
    /// `rrpir_lwe::noise::paper_configs_table`): `record_cells*plaintext_bits
    /// = 8200` bits/record, 8 bits more than the true `record_bits=8192` --
    /// exactly the rounding [`answer_bytes`] must not reproduce. Pins the
    /// bug this module was added to fix (a PR review caught `t1_lwe_ops`
    /// computing `logical_bytes` from the padded cell width instead).
    #[test]
    fn logical_bytes_uses_record_bits_not_padded_cells() {
        let (_config, layout) =
            index_pir_params::<Frodo>(1566, 1 << 16, 8192, DEFAULT_KAPPA).unwrap();
        assert_eq!(
            layout.record_cells(),
            820,
            "precondition: pb=10 does not evenly divide record_bits=8192"
        );

        let (_, logical_bytes) = answer_bytes(&layout, 8192);
        let expected = u64::from(layout.num_records()) * 8192 / 8;
        assert_eq!(logical_bytes, expected);

        // The bug this test guards against: computing logical bytes from
        // the padded cell width instead overcounts every record.
        let padded_pb = 10u64;
        let padded =
            u64::from(layout.num_records()) * u64::from(layout.record_cells()) * padded_pb / 8;
        assert!(
            padded > logical_bytes,
            "the padded-cell formula must overcount the true payload"
        );
    }

    /// A shape where `plaintext_bits` divides `record_bits` exactly: both
    /// formulas would agree there, so this only pins that the non-buggy
    /// case still gives the expected byte count.
    #[test]
    fn logical_bytes_matches_hand_computation_when_unpadded() {
        let (_config, layout) =
            index_pir_params::<Frodo>(1566, 1 << 8, 256, DEFAULT_KAPPA).unwrap();
        let (_, logical_bytes) = answer_bytes(&layout, 256);
        assert_eq!(logical_bytes, u64::from(layout.num_records()) * 256 / 8);
    }

    #[test]
    fn cells_bytes_is_the_full_stored_matrix_in_bytes() {
        let (_config, layout) =
            index_pir_params::<Frodo>(1566, 1 << 8, 256, DEFAULT_KAPPA).unwrap();
        let (cells_bytes, _) = answer_bytes(&layout, 256);
        assert_eq!(
            cells_bytes,
            u64::from(layout.rows()) * u64::from(layout.cols()) * 4
        );
    }
}
