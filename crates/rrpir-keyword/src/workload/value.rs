//! The `eth_getBalance` value codec (paper §9): balance (96 bits) ‖
//! checksum (16 bits) = 112 bits, matching the T6 geometry's `value_bits`.
//!
//! # Purpose
//!
//! The CANS 2026 deployment packs a 32-bit fingerprint plus a verified
//! 32-bit key tag inside a 144-bit value; this crate takes the paper's
//! simpler, equivalent route (S5 plan, scanner finding R1-B1): a wider
//! 64-bit fingerprint at the KV-SCF layer instead of an in-value key tag,
//! so the value only needs to carry the payload itself. `checksum` here is
//! **not** a security mechanism — Theorem 7.1's guarantees come entirely
//! from the fingerprint width `f = 64`, not from this field. Its only job
//! is to make a corrupted value observable: [`decode_value`] returns
//! [`KeywordError::ChecksumMismatch`] rather than silently returning a
//! wrong balance.
//!
//! # Related files
//!
//! - [`crate::config`] — `value_bits = 112` is exactly `VALUE_BYTES * 8`,
//!   part of the T6 geometry `KeywordConfig::validate`/`derive_pb` check.
//! - [`super::generator`] — the sole in-crate producer/consumer of these
//!   bytes, via the synthetic balances it generates.

use crate::error::KeywordError;

/// Balance width in bytes (96 bits).
pub const BALANCE_BYTES: usize = 12;
/// Checksum width in bytes (16 bits).
pub const CHECKSUM_BYTES: usize = 2;
/// Total value width in bytes (112 bits) — matches
/// [`crate::KeywordConfig::value_bits`] `/ 8` for the T6 geometry.
pub const VALUE_BYTES: usize = BALANCE_BYTES + CHECKSUM_BYTES;

/// The largest balance representable in the 96-bit field.
pub const MAX_BALANCE: u128 = (1u128 << (BALANCE_BYTES * 8)) - 1;

/// A plain, non-cryptographic 16-bit integrity fold over the 12 balance
/// bytes (FNV-1a, folded to 16 bits). Deterministic and collision-prone by
/// design — it exists only to catch accidental corruption, not to resist
/// an adversary (see the module docs).
fn checksum(balance_bytes: &[u8; BALANCE_BYTES]) -> u16 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in balance_bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    ((hash >> 16) ^ (hash & 0xffff)) as u16
}

/// Encode `balance` as `VALUE_BYTES` bytes: little-endian balance followed
/// by its little-endian checksum.
///
/// # Errors
///
/// [`KeywordError::BalanceOutOfRange`] if `balance > `[`MAX_BALANCE`].
pub fn encode_value(balance: u128) -> Result<[u8; VALUE_BYTES], KeywordError> {
    if balance > MAX_BALANCE {
        return Err(KeywordError::BalanceOutOfRange { max: MAX_BALANCE });
    }
    let full = balance.to_le_bytes();
    let mut balance_bytes = [0u8; BALANCE_BYTES];
    balance_bytes.copy_from_slice(&full[..BALANCE_BYTES]);

    let mut out = [0u8; VALUE_BYTES];
    out[..BALANCE_BYTES].copy_from_slice(&balance_bytes);
    out[BALANCE_BYTES..].copy_from_slice(&checksum(&balance_bytes).to_le_bytes());
    Ok(out)
}

/// Decode `bytes` (length `VALUE_BYTES`) back to a balance, recomputing and
/// checking the checksum first.
///
/// # Errors
///
/// [`KeywordError::ValueLengthMismatch`] if `bytes.len() != VALUE_BYTES`;
/// [`KeywordError::ChecksumMismatch`] if the stored checksum does not match
/// the balance bytes — a corrupted value is reported, never silently
/// returned as a wrong balance.
pub fn decode_value(bytes: &[u8]) -> Result<u128, KeywordError> {
    if bytes.len() != VALUE_BYTES {
        return Err(KeywordError::ValueLengthMismatch {
            expected: VALUE_BYTES,
            got: bytes.len(),
        });
    }
    let mut balance_bytes = [0u8; BALANCE_BYTES];
    balance_bytes.copy_from_slice(&bytes[..BALANCE_BYTES]);
    let stored = u16::from_le_bytes([bytes[BALANCE_BYTES], bytes[BALANCE_BYTES + 1]]);
    if checksum(&balance_bytes) != stored {
        return Err(KeywordError::ChecksumMismatch);
    }
    let mut full = [0u8; 16];
    full[..BALANCE_BYTES].copy_from_slice(&balance_bytes);
    Ok(u128::from_le_bytes(full))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `workload_value_codec_round_trip` (plan normative name).
    #[test]
    fn workload_value_codec_round_trip() {
        for balance in [0u128, 1, 12_345_678_900, MAX_BALANCE] {
            let encoded = encode_value(balance).unwrap();
            assert_eq!(encoded.len(), VALUE_BYTES);
            assert_eq!(decode_value(&encoded).unwrap(), balance);
        }
    }

    #[test]
    fn balance_above_96_bits_is_rejected() {
        assert!(matches!(
            encode_value(MAX_BALANCE + 1),
            Err(KeywordError::BalanceOutOfRange { .. })
        ));
    }

    /// A corrupted checksum must decode as a failure, never as a balance
    /// (plan normative wording, part of `workload_value_codec_round_trip`).
    #[test]
    fn corrupted_checksum_never_decodes_as_a_balance() {
        let mut encoded = encode_value(42).unwrap();
        encoded[BALANCE_BYTES] ^= 0xff;
        assert!(matches!(
            decode_value(&encoded),
            Err(KeywordError::ChecksumMismatch)
        ));
    }

    #[test]
    fn corrupted_balance_byte_is_also_caught() {
        let mut encoded = encode_value(42).unwrap();
        encoded[0] ^= 0xff;
        assert!(matches!(
            decode_value(&encoded),
            Err(KeywordError::ChecksumMismatch)
        ));
    }

    #[test]
    fn wrong_length_is_rejected() {
        assert!(matches!(
            decode_value(&[0u8; 3]),
            Err(KeywordError::ValueLengthMismatch {
                expected: VALUE_BYTES,
                got: 3
            })
        ));
    }
}
