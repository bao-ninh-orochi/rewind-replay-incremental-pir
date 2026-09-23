//! [`KeywordConfig`] — the keyword deployment's shape, and the two budget
//! computations of Theorem 7.1 (paper §7) that decide it is sound.
//!
//! # Purpose
//!
//! A keyword deployment picks a KV-SCF geometry (`num_buckets`,
//! `bucket_size = z`, `fingerprint_bits = f`, `value_bits = v`) and an LWE
//! dimension. The paper's Theorem 7.1 bounds two failure probabilities
//! that must both be negligible: the index PIR's own decode failure
//! (`d·δ`, handled by `derive_pb` taking half the `κ`
//! budget) and the KV-SCF's fingerprint-collision term (handled here,
//! taking the other half). [`KeywordConfig::validate`] is the gate: a
//! configuration whose filter term is not comfortably below `2^-(κ+1)` is
//! refused before any store is built.
//!
//! # The filter term
//!
//! Theorem 7.1 states two bounds: `d·z·2^-f` for an absent key (some other
//! occupant's fingerprint happens to match one of the `d·z` slots
//! scanned), and `|X_t|/N·2^-f` for a present one (`N` = one segment's
//! bucket count, `d segments of N buckets` in the construction's own
//! words — confirmed against the CANS numbers: `num_buckets_total =
//! d·N`). Since a filter can never hold more than `d·N·z` keys (its total
//! slot count), `|X_t| <= d·N·z` always, so `|X_t|/N <= d·z` always: the
//! absent-key term is the config-only worst case and it dominates the
//! present-key term at *every* load. [`filter_term_absent`] is therefore
//! the one [`KeywordConfig::validate`] gates on; [`filter_term_present`] is
//! kept alongside it (used by `t6_geometry_achieves_kappa_40` below) so
//! both of the theorem's formulas are pinned by a test, not just the one
//! that happens to bind.
//!
//! # Related files
//!
//! - `derive_pb` — the other half of the budget (the
//!   index-decode noise term), and the `pb`/`Layout` this config resolves
//!   to for a given arity.
//! - `docs/keyword.md` — restates both formulas and the domination
//!   argument for a human reader.

use crate::error::KeywordError;

/// The KV-SCF geometry and LWE dimension a keyword deployment is built
/// from. `d` (the arity) is not a field here — it is a property of the
/// [`crate::scheme::KeywordScheme`] type parameter `KeywordServer`/
/// `KeywordConfig::validate` are used with, since `segmented-cuckoo`
/// encodes arity in the scheme type rather than a runtime value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeywordConfig {
    /// Total buckets across every segment (`segmented_cuckoo`'s own
    /// `num_buckets`; one segment holds `num_buckets / d` of them).
    pub num_buckets: u32,
    /// Slots per bucket (`z`).
    pub bucket_size: u32,
    /// Fingerprint width in bits (`f`).
    pub fingerprint_bits: u32,
    /// Value width in bits (`v`).
    pub value_bits: u32,
    /// The LWE dimension `n` each segment's index PIR runs at.
    pub lwe_dim: u32,
    /// The target combined correctness/security parameter `κ`: both the
    /// index-decode term and the filter term are held to `2^-(κ+1)`, so
    /// their union bound is `<= 2^-κ`.
    pub kappa: u32,
}

impl KeywordConfig {
    /// Refuse a configuration whose absent-key filter term exceeds the
    /// `2^-(kappa+1)` budget (see the module docs for why checking only
    /// the absent-key term is sufficient).
    ///
    /// # Errors
    ///
    /// [`KeywordError::FilterTermExceedsBudget`] if
    /// `log2(arity * bucket_size) - fingerprint_bits > -(kappa + 1)`.
    pub fn validate(&self, arity: u32) -> Result<(), KeywordError> {
        let term = filter_term_absent(arity, self.bucket_size, self.fingerprint_bits);
        let kappa_budget = self.kappa + 1;
        if term > -f64::from(kappa_budget) {
            return Err(KeywordError::FilterTermExceedsBudget {
                log2_term: term,
                kappa_budget,
            });
        }
        Ok(())
    }
}

/// Theorem 7.1's false-positive term for a key **absent** from the filter:
/// `log2(d·z) - f`, i.e. the probability some other occupant's
/// fingerprint matches one of the `d·z` slots scanned is `2^` this value.
/// `pub` (not just used by [`KeywordConfig::validate`]) so a bench/report
/// consumer can print the achieved bound at a specific deployment's
/// geometry (e.g. the T6 `eth_getBalance` numbers).
pub fn filter_term_absent(arity: u32, bucket_size: u32, fingerprint_bits: u32) -> f64 {
    (f64::from(arity) * f64::from(bucket_size)).log2() - f64::from(fingerprint_bits)
}

/// Theorem 7.1's term for a key **present** at version `t`: `log2(|X_t| /
/// N) - f`, where `N` is one segment's bucket count (`segment_size`) and
/// `expected_keys` stands for `|X_t|`. Always `<= `[`filter_term_absent`]
/// when `expected_keys` is at most the filter's total slot capacity
/// (`arity * segment_size * bucket_size`) — see the module docs. `pub` for
/// the same reason as [`filter_term_absent`].
pub fn filter_term_present(expected_keys: u32, segment_size: u32, fingerprint_bits: u32) -> f64 {
    (f64::from(expected_keys) / f64::from(segment_size)).log2() - f64::from(fingerprint_bits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrpir_lwe::{Geometry, Layout, Simple, max_plaintext_bits};

    /// A generous configuration (large `f`, small `d·z`) comfortably meets
    /// the budget at both tested arities.
    #[test]
    fn generous_config_is_accepted_at_both_tested_arities() {
        let config = KeywordConfig {
            num_buckets: 1 << 20,
            bucket_size: 4,
            fingerprint_bits: 64,
            value_bits: 112,
            lwe_dim: 1275,
            kappa: 40,
        };
        assert!(config.validate(2).is_ok());
        assert!(config.validate(4).is_ok());
    }

    /// `config_refuses_filter_term_above_budget` (plan normative name): a
    /// tiny fingerprint cannot meet any reasonable budget, at either
    /// tested arity.
    #[test]
    fn config_refuses_filter_term_above_budget() {
        let config = KeywordConfig {
            num_buckets: 64,
            bucket_size: 4,
            fingerprint_bits: 4,
            value_bits: 8,
            lwe_dim: 512,
            kappa: 40,
        };
        // log2(2*4) - 4 = log2(8) - 4 = 3 - 4 = -1, nowhere near <= -41.
        assert!(matches!(
            config.validate(2),
            Err(KeywordError::FilterTermExceedsBudget { .. })
        ));
        // log2(4*4) - 4 = log2(16) - 4 = 4 - 4 = 0, worse still.
        assert!(matches!(
            config.validate(4),
            Err(KeywordError::FilterTermExceedsBudget { .. })
        ));
    }

    /// The present-key term never exceeds the absent-key term at any load
    /// up to the filter's total slot capacity (the domination argument the
    /// module docs make, checked numerically over a spread of loads).
    #[test]
    fn present_key_term_never_exceeds_absent_key_term_within_capacity() {
        let arity = 2u32;
        let segment_size = 1024u32;
        let bucket_size = 4u32;
        let f = 20u32;
        let capacity = arity * segment_size * bucket_size;
        let absent = filter_term_absent(arity, bucket_size, f);
        for &load_pct in &[1, 10, 50, 90, 100] {
            let expected_keys = capacity * load_pct / 100;
            let present = filter_term_present(expected_keys.max(1), segment_size, f);
            assert!(
                present <= absent + 1e-9,
                "load {load_pct}%: present={present} exceeds absent={absent}"
            );
        }
    }

    /// `t6_geometry_achieves_kappa_40` (plan normative name): the T6
    /// geometry (`f=64`, a 112-bit value, `(d,z)=(2,4)`) selects `pb=8`
    /// (hence 22 cells/slot, matching the CANS deployment's own slot
    /// width), and the achieved *combined* kappa — index term and filter
    /// term summed by a union bound — is at least 40. `rows` is taken at
    /// the deployment's own segment size (`67,108,864 / 2`); `Layout`/
    /// `Geometry` are pure `Copy` arithmetic, so this costs nothing to run
    /// at that scale (no matrix is ever allocated).
    #[test]
    fn t6_geometry_achieves_kappa_40() {
        let arity = 2u32;
        let bucket_size = 4u32;
        let fingerprint_bits = 64u32;
        let value_bits = 112u32;
        let kappa = 40u32;
        let segment_size = 67_108_864 / arity;

        let geometry = |pb: u32| -> Option<Geometry> {
            let cps = (fingerprint_bits + value_bits).div_ceil(pb);
            let w = bucket_size * cps;
            let layout = Layout::for_scheme::<Simple>(segment_size, w).ok()?;
            Some(Geometry {
                rows: layout.rows(),
                cells_decoded: arity * w,
            })
        };
        let pb = max_plaintext_bits::<Simple>(kappa + 1, geometry).expect("pb=1 always feasible");
        assert_eq!(pb, 8);
        let cps = (fingerprint_bits + value_bits).div_ceil(pb);
        assert_eq!(cps, 22, "22 cells/slot, matching the CANS deployment");

        let w = bucket_size * cps;
        let layout = Layout::for_scheme::<Simple>(segment_size, w).unwrap();
        let index_log2_tail = rrpir_lwe::meets_budget::<Simple>(
            kappa + 1,
            pb,
            Geometry {
                rows: layout.rows(),
                cells_decoded: arity * w,
            },
        );
        assert!(index_log2_tail, "index term must itself meet kappa+1");

        let config = KeywordConfig {
            num_buckets: segment_size * arity,
            bucket_size,
            fingerprint_bits,
            value_bits,
            lwe_dim: 1275,
            kappa,
        };
        assert!(
            config.validate(arity).is_ok(),
            "filter term must meet kappa+1"
        );

        // `index_log2_tail` (checked above via `meets_budget`) proves the
        // index-decode failure probability is `<= 2^-(kappa+1)`, and
        // `config.validate` proves the filter term is too. Theorem 7.1's
        // guarantee is a union bound over the two, so the achieved combined
        // failure probability is `<= 2^-(kappa+1) + 2^-(kappa+1) = 2^-kappa`:
        // this geometry achieves the target `kappa = 40`.
    }
}
