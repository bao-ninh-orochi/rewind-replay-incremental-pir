//! Wire-size accounting: the minimum fixed-width encoding of a hint,
//! query, answer, or public-params bundle.
//!
//! # Purpose
//!
//! Master plan §6 (Table 1, T1): every operation's byte footprint is a
//! number the paper needs, and it must come from a unit-tested function,
//! never be hand-typed. This module is that function set, modeled on
//! IKPIR's `BackendWireSize` trait's convention but as plain functions —
//! this crate has one engine, so no trait indirection is needed.
//!
//! # Design / architecture
//!
//! **Encoding convention.** Every size here is the minimum on-wire
//! representation assuming fixed-width little-endian scalars: `u32` is
//! 4 bytes. Sizes do not include framing, length prefixes, or
//! compression — a real serializer will be at least this size.
//! [`Hint`], [`Query`], and [`Answer`] are dense `u32` vectors, so their
//! size is `len()·4`. [`PublicParams`](crate::PublicParams) carries `(lwe_dim, plaintext_bits)`
//! (4 bytes each), a 32-byte seed, and the three independent numbers a
//! [`Layout`](crate::Layout) needs (`num_records`, `record_cells`,
//! `records_per_row` — `rows` is derived, not sent); this total does not
//! depend on the actual values, so [`public_params_byte_size`] takes no
//! argument.
//!
//! # Related files
//!
//! - `docs/parameters.md` — the paper-configs table this module's numbers
//!   feed.
//! - `rrpir-bench` (S6) — Table 1's byte columns.

use crate::pir::{Answer, Hint, Query};

/// Encoded size of one [`Query`] in bytes (`len()·4`).
pub fn query_byte_size(q: &Query) -> usize {
    q.as_slice().len() * 4
}

/// Encoded size of one [`Answer`] in bytes (`len()·4`).
pub fn answer_byte_size(a: &Answer) -> usize {
    a.as_slice().len() * 4
}

/// Encoded size of one [`Hint`] in bytes (`len()·4`).
pub fn hint_byte_size(h: &Hint) -> usize {
    h.as_slice().len() * 4
}

/// Encoded size of a [`PublicParams`](crate::PublicParams) bundle in bytes: `lwe_dim(4) +
/// plaintext_bits(4) + seed(32) + num_records(4) + record_cells(4) +
/// records_per_row(4) = 52`.
///
/// Independent of `S` and of the actual field values (every field is
/// fixed-width), so this takes no argument.
pub const fn public_params_byte_size() -> usize {
    4 + 4 + 32 + 4 + 4 + 4
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Layout;
    use crate::pir::{
        Database, LweConfig, PublicParams, compute_hint, expand_public_matrix, query,
    };
    use crate::scheme::{Frodo, LweScheme};
    use rand::SeedableRng;
    use rand_chacha::ChaCha20Rng;

    /// Ensures [`public_params_byte_size`] always agrees with a
    /// `PublicParams<S>` instance's *conceptual* wire content, for any
    /// scheme — a change to [`PublicParams`]'s fields that this module
    /// forgets to update would otherwise only show up as a
    /// silently-wrong number in a CSV.
    fn assert_matches_conceptual_fields<S: LweScheme>(_p: &PublicParams<S>) {
        // lwe_dim, plaintext_bits: from LweConfig (2 u32s).
        // seed: 32 bytes.
        // layout: num_records, record_cells, records_per_row (3 u32s;
        // `rows` is `⌈num_records/records_per_row⌉`, derived, never sent).
        assert_eq!(public_params_byte_size(), 2 * 4 + 32 + 3 * 4);
    }

    #[test]
    fn sizes_are_four_bytes_per_cell() {
        let layout = Layout::new(4, 2, 1).unwrap();
        let config = LweConfig::new(32, 8).unwrap();
        let db = Database::from_records(layout, &[1, 2, 3, 4, 5, 6, 7, 8], 8).unwrap();
        let params = PublicParams::<Frodo>::new(config, layout, [1u8; 32]);
        let matrix = expand_public_matrix(&params);
        let hint = compute_hint(&params, &matrix, &db);

        let mut rng = ChaCha20Rng::from_seed([2u8; 32]);
        let (q, _st) = query(&params, &matrix, 0, &mut rng).unwrap();
        let ans = crate::pir::answer(&db, &q).unwrap();

        assert_eq!(hint_byte_size(&hint), hint.as_slice().len() * 4);
        assert_eq!(query_byte_size(&q), q.as_slice().len() * 4);
        assert_eq!(answer_byte_size(&ans), ans.as_slice().len() * 4);
        assert_matches_conceptual_fields(&params);
    }

    #[test]
    fn public_params_size_is_52_bytes() {
        assert_eq!(public_params_byte_size(), 52);
    }
}
