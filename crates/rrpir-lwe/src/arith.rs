// PORTED-FROM: IKPIR crates/ikpir-common/src/backend/frodo/arith.rs @ fcfb2b5 (Apache-2.0)
// Changed: renamed `round_p_to_q` -> `lift_p_to_q`; de-duplicated against
// the byte-identical copy at backend/simple/arith.rs (IKPIR keeps two
// copies, one per backend, "so each backend reads as a self-contained
// reference" — this crate has one engine, so one copy suffices).

//! `lift_p_to_q` / `round_q_to_p` — Δ-scaling between the plaintext ring
//! `Z_p` and the ciphertext ring `Z_q`.
//!
//! # Purpose
//!
//! Paper §4.1 (Fig. 3): a plaintext cell `x ∈ [0,p)` is encoded into
//! `Z_q` (`q = 2^32`) as `x·Δ` with `Δ = ⌊q/p⌋`, and recovered from a noisy
//! `y ∈ Z_q` by rounding to the nearest multiple of `Δ` and dividing:
//! `⌊(y+Δ/2)/Δ⌋ mod p`. Because this crate fixes `p = 2^plaintext_bits`,
//! `Δ` is always a power of two, so both directions are shifts, not
//! divisions.
//!
//! # Design
//!
//! - `lift_p_to_q(x)` = `x << (32 - plaintext_bits)`.
//! - `round_q_to_p(y)` = `(y + Δ/2) >> (32 - plaintext_bits)`, with the
//!   `+ Δ/2` using wrapping addition — safe because the shift immediately
//!   after discards exactly the bits a carry-out would have set.
//!
//! Both are `#[inline]`, `O(1)`, and called once per cell on every hot
//! path (`query`'s `Δ·u_{row(i)}` term, `recover`'s per-cell rounding).
//!
//! # Complexity
//!
//! `O(1)` per call.
//!
//! # Related files
//!
//! - [`crate::pir`] — `query` calls `lift_p_to_q`; `recover` calls
//!   `round_q_to_p`.

/// Lift `x ∈ [0, p)` into `Z_q` (`q = 2^32`), i.e. compute `x·Δ`.
///
/// # Arguments
///
/// - `x` — value to lift; must satisfy `x < 2^plaintext_bits` (the "every
///   cell's high bits are zero" convention this crate relies on).
/// - `plaintext_bits` — `log2(p)`, in `1..=31`.
///
/// # Returns
///
/// `x << (32 - plaintext_bits)`, i.e. `x·Δ` with `Δ = 2^(32-plaintext_bits)`.
///
/// # Constraints
///
/// Debug-only assertions catch a `plaintext_bits` outside `1..=31` or an
/// `x` that does not fit; both are internal-invariant violations (every
/// caller in this crate already validated its `plaintext_bits`/cell values
/// through [`crate::LweConfig::new`] / [`crate::Database::from_records`]),
/// not caller-input errors, so this function does not return `Result`.
#[inline]
pub(crate) fn lift_p_to_q(x: u32, plaintext_bits: u32) -> u32 {
    debug_assert!((1..=31).contains(&plaintext_bits));
    debug_assert!(x < (1u32 << plaintext_bits), "x exceeds plaintext range");
    x << (32 - plaintext_bits)
}

/// Round `y ∈ Z_q` to the nearest multiple of `Δ = 2^(32-plaintext_bits)`
/// and divide, recovering a value in `[0, p)`.
///
/// # Arguments
///
/// - `y` — ciphertext-side scalar (e.g. one coordinate of `ans - s·H`).
/// - `plaintext_bits` — `log2(p)`, in `1..=31`.
///
/// # Returns
///
/// `⌊(y + Δ/2) / Δ⌋ mod p`, computed as a wrapping add followed by a
/// shift (no explicit modulo needed: the shift discards the high bits).
///
/// # Constraints
///
/// Debug-only assertion on `plaintext_bits` (see [`lift_p_to_q`]).
#[inline]
pub(crate) fn round_q_to_p(y: u32, plaintext_bits: u32) -> u32 {
    debug_assert!((1..=31).contains(&plaintext_bits));
    let shift = 32 - plaintext_bits;
    // wrapping_add is intentional: any carry out of bit 31 is exactly the
    // bits `>> shift` discards next.
    y.wrapping_add(1u32 << (shift - 1)) >> shift
}

#[cfg(test)]
mod tests {
    //! Two invariants, ported from IKPIR's own `arith.rs` tests:
    //! 1. `round_q_to_p(lift_p_to_q(x)) == x` for every valid `x`.
    //! 2. `round_q_to_p` rounds to nearest, ties going up.

    use super::*;

    /// Lift then round recovers the original value, at every supported
    /// `plaintext_bits` and at the range boundaries.
    #[test]
    fn round_trip_identity() {
        for &bits in &[1u32, 8, 9, 10, 16, 31] {
            let p = 1u32 << bits;
            let candidates: &[u32] = &[0, 1, p / 2, p.saturating_sub(2), p - 1];
            for &x in candidates {
                if x < p {
                    let lifted = lift_p_to_q(x, bits);
                    let recovered = round_q_to_p(lifted, bits);
                    assert_eq!(
                        recovered, x,
                        "round-trip failed for x={x}, plaintext_bits={bits}"
                    );
                }
            }
        }
    }

    /// `round_q_to_p` snaps to the nearest `Δ`-multiple: just below the
    /// midpoint rounds down, exactly at the midpoint rounds up.
    #[test]
    fn rounds_to_nearest() {
        let bits = 8u32; // Δ = 2^24
        let delta = 1u32 << (32 - bits);

        let k: u32 = 5;
        let y_low = delta.wrapping_mul(k).wrapping_add(delta / 2 - 1);
        assert_eq!(round_q_to_p(y_low, bits), k);

        let y_high = delta.wrapping_mul(k).wrapping_add(delta / 2);
        assert_eq!(round_q_to_p(y_high, bits), k + 1);
    }
}
