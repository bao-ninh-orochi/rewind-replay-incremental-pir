//! [`replay`] — move a recovered record forward from the pin to the
//! current version (paper §4, Lemma 4.3).
//!
//! # Purpose
//!
//! `Replay(i, v, F) = v + F[i] mod p`. Since `F[i] = D_cur[i] − D_{t̄}[i]`
//! over `Z` and both databases have cells in `[0,p)`, `v ↦ v + F[i] mod p`
//! is a bijection of `[0,p)^w` (Lemma 4.3), so `Replay` recovers
//! `D_cur[i]` exactly when [`rrpir_lwe::recover`] would have decoded
//! `D_{t̄}[i]` correctly — no new failure mode, and no LWE operation, so
//! it adds no noise (§4: "`Replay` costs `w` additions and no LWE
//! operation").
//!
//! # Design / architecture
//!
//! `p` is always a power of two in this crate (`p = 2^plaintext_bits`),
//! so both the addition and the reduction are one wrapping add and one
//! mask per cell — no explicit modulo. `delta` is `None` for a record
//! untouched since the pin ([`crate::Staleness::record`] returns `None`
//! for such a record), in which case `Replay` is the identity, matching
//! `F[i] = 0`.
//!
//! # Complexity
//!
//! `Θ(w)` wrapping additions (Proposition 4.6: `Replay` touches `w`
//! cells, no more).
//!
//! # Related files
//!
//! - [`crate::staleness`] — supplies `F[i]` via [`crate::Staleness::record`].
//! - [`crate::rewind::rewind`] — the matching backward move, `Rewind`.
//! - [`crate::client`] — `Client::finish` calls `recover` then this.

/// `Replay(i, v, F)` (paper Fig. 3, Lemma 4.3): `v'[κ] = (v[κ] +
/// F[i][κ]) mod p` for every `κ`, and the identity where `delta` has no
/// entry for `κ` (i.e. `F[i][κ] = 0`).
///
/// # Arguments
///
/// - `v` — the record [`rrpir_lwe::recover`] decoded at the pin, length `w`.
/// - `delta` — `F[i]`, i.e. [`crate::Staleness::record`]`(i)`: `None` if
///   record `i` has not changed since the pin, else its sorted `(cell,
///   γ)` entries.
/// - `plaintext_bits` — `log2(p)`; `p = 2^plaintext_bits` is always a
///   power of two in this crate, so the reduction is a bit-mask.
///
/// # Constraints
///
/// `plaintext_bits` must be in `1..=31` (mirrors
/// `rrpir_lwe::arith`'s convention for the same quantity); every `cell` in
/// `delta` must be `< v.len()` — always true for a `delta` obtained from
/// [`crate::Staleness::record`] against the record's own width `w`, since
/// [`crate::Staleness::apply`] already checked every cell `< w` when the
/// entry was accumulated. A violation of either is an internal-invariant
/// bug, not caller input, and panics via `debug_assert`/`expect`.
///
/// # Returns
///
/// `v'`, length `v.len()`.
pub fn replay(v: &[u32], delta: Option<&[(u32, i32)]>, plaintext_bits: u32) -> Vec<u32> {
    debug_assert!(
        (1..=31).contains(&plaintext_bits),
        "replay: plaintext_bits out of range"
    );
    let mask = (1u32 << plaintext_bits) - 1;
    let mut out = v.to_vec();
    if let Some(entries) = delta {
        for &(cell, gamma) in entries {
            let slot = out.get_mut(cell as usize).expect(
                "replay: F[i]'s cell out of range for v — internal invariant, \
                 Staleness::apply already bounds-checked every cell against w",
            );
            *slot = slot.wrapping_add(gamma as u32) & mask;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_when_no_staleness() {
        let v = vec![1, 2, 3];
        assert_eq!(replay(&v, None, 8), v);
    }

    #[test]
    fn adds_and_reduces_mod_p() {
        let v = vec![250u32, 10, 0];
        // p = 2^8 = 256.
        let delta: &[(u32, i32)] = &[(0, 10), (1, -20), (2, 256 - 1)];
        let out = replay(&v, Some(delta), 8);
        // 250+10=260 mod 256 = 4; 10-20=-10 mod 256 = 246; 0+255=255.
        assert_eq!(out, vec![4, 246, 255]);
    }

    #[test]
    fn cells_absent_from_delta_are_untouched() {
        let v = vec![7u32, 8, 9];
        let delta: &[(u32, i32)] = &[(1, 1)];
        let out = replay(&v, Some(delta), 8);
        assert_eq!(out, vec![7, 9, 9]);
    }

    /// Lemma 4.3, spot check: `Replay` is a bijection of `[0,p)^w` for a
    /// fixed `F[i]` — applying it to every input in a small `p` covers
    /// the space exactly once. The full proptest over random `F` lives in
    /// `tests/lemma_4_3.rs`.
    #[test]
    fn bijection_spot_check_small_p() {
        let plaintext_bits = 3; // p = 8
        let delta: &[(u32, i32)] = &[(0, 5)];
        let mut seen = std::collections::HashSet::new();
        for x in 0..8u32 {
            let out = replay(&[x], Some(delta), plaintext_bits);
            assert!(seen.insert(out[0]), "collision at x={x}");
        }
        assert_eq!(seen.len(), 8);
    }
}
