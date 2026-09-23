//! The wire codec for a [`Transcript`] — normative spec in
//! `docs/transcript-format.md`.
//!
//! # Purpose
//!
//! `DBMutation` publishes a transcript per batch (paper §4); this module
//! is the byte encoding a server sends and a client parses. It is a
//! separate, compact format from the paper's own fixed-width accounting
//! `L` ([`crate::entry_bits`]/[`Transcript::fixed_width_bits`]) — that
//! formula bounds the *worst case*; this codec is usually smaller,
//! since it stores gaps between increasing indices rather than the
//! indices themselves.
//!
//! # Design / architecture
//!
//! `"RRT1"` magic, then unsigned LEB128 varints throughout: the version,
//! the number of record groups, and per group a record gap and a cell
//! count, then per cell a cell gap and a zigzag-encoded signed delta.
//! Records (and, within a record, cells) are stored as **gaps** — each
//! index minus the previous plus one — because a [`Transcript`]'s
//! entries are already sorted strictly increasing by `(record, cell)`
//! (the same invariant [`Transcript::validate`] checks), so every gap is
//! `>= 0` and small batches touching nearby records/cells compress well.
//! [`decode`] reconstructs indices by undoing the gaps in `u64` (so a
//! pathological gap can never overflow `u32` arithmetic mid-parse) and
//! checks each one against `b` as soon as it is known — the entries this
//! function builds are therefore already canonical by construction, and
//! it hands them to `Transcript::from_parts` directly rather than
//! re-validating via [`Transcript::validate`].
//!
//! Every varint is canonical LEB128: the fewest bytes that represent the
//! value, at most 5 for a `u32`. [`decode`] rejects a longer encoding
//! (an unnecessary trailing zero byte, a 6th byte, or a 5th byte whose
//! bits push the value past `u32::MAX`) — "over-long varints" in the
//! spec's rejection list — the same way it rejects any other malformed
//! input: a typed [`UipirError`], never a panic, and no partial
//! `Transcript` is ever returned.
//!
//! # Complexity
//!
//! `O(|entries|)` for both directions.
//!
//! # Related files
//!
//! - [`crate::transcript`] — the `Transcript`/`TranscriptBounds` this
//!   module encodes and validates against.
//! - `docs/transcript-format.md` — the normative byte-level spec, with a
//!   worked example.

use crate::error::UipirError;
use crate::transcript::{Transcript, TranscriptBounds};
use rrpir_lwe::CellDelta;

const MAGIC: [u8; 4] = *b"RRT1";

/// Append `value` to `out` as a canonical unsigned LEB128 varint (fewest
/// bytes, at most 5 for a `u32`).
fn write_varint(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Read one canonical unsigned LEB128 varint from `bytes` at `*pos`,
/// advancing `*pos` past it.
///
/// # Errors
///
/// [`UipirError::UnexpectedEof`] if `bytes` ends before the varint's
/// terminal (non-continuation) byte; [`UipirError::VarintTooLong`] if
/// more than 5 bytes are read, the accumulated value would not fit
/// `u32`, or the encoding is not canonical (a terminal byte reached
/// after more than one byte whose own 7 bits are all zero — that byte
/// was unnecessary; a shorter encoding of the same value exists).
fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u32, UipirError> {
    let mut result: u64 = 0;
    let mut shift = 0u32;
    let mut count = 0u32;
    loop {
        if count >= 5 {
            return Err(UipirError::VarintTooLong);
        }
        let byte = *bytes.get(*pos).ok_or(UipirError::UnexpectedEof)?;
        *pos += 1;
        count += 1;
        let low7 = u64::from(byte & 0x7f);
        result |= low7 << shift;
        if byte & 0x80 == 0 {
            if count > 1 && low7 == 0 {
                // A terminal byte contributing no bits is never needed:
                // the previous byte could have been terminal instead.
                return Err(UipirError::VarintTooLong);
            }
            return u32::try_from(result).map_err(|_| UipirError::VarintTooLong);
        }
        shift += 7;
    }
}

/// Map a signed `i32` to an unsigned `u32` with small magnitudes near
/// zero mapping to small codes (standard zigzag: `0,-1,1,-2,2,… ↦
/// 0,1,2,3,4,…`).
fn zigzag_encode(n: i32) -> u32 {
    ((n << 1) ^ (n >> 31)) as u32
}

/// Inverse of [`zigzag_encode`].
fn zigzag_decode(u: u32) -> i32 {
    ((u >> 1) as i32) ^ -((u & 1) as i32)
}

/// Encode `t` per the wire format (`docs/transcript-format.md`).
///
/// The empty transcript (`t.is_empty()`) encodes as just the magic, the
/// version, and a `record_groups = 0` varint — required to round-trip by
/// [`decode`] (`round_trips_empty_transcript`), since an empty batch is
/// still a version.
pub fn encode(t: &Transcript) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC);
    write_varint(&mut out, t.version());

    // Entries are already sorted strictly by (record, cell)
    // (Transcript's own invariant), so grouping by record is one linear
    // pass with no sort.
    let entries = t.entries();
    let mut groups: Vec<&[CellDelta]> = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        let record = entries[i].record;
        let start = i;
        while i < entries.len() && entries[i].record == record {
            i += 1;
        }
        groups.push(&entries[start..i]);
    }

    write_varint(&mut out, groups.len() as u32);
    let mut prev_record: Option<u32> = None;
    for cells in groups {
        let record = cells[0].record;
        let record_gap = match prev_record {
            None => record,
            Some(prev) => record - prev - 1,
        };
        write_varint(&mut out, record_gap);
        write_varint(&mut out, cells.len() as u32);
        prev_record = Some(record);

        let mut prev_cell: Option<u32> = None;
        for c in cells {
            let cell_gap = match prev_cell {
                None => c.cell,
                Some(prev) => c.cell - prev - 1,
            };
            write_varint(&mut out, cell_gap);
            write_varint(&mut out, zigzag_encode(c.delta));
            prev_cell = Some(c.cell);
        }
    }
    out
}

/// Decode a wire-format `Transcript`, validating every field against `b`
/// as it is parsed (ONR-005: `bytes` crosses a trust boundary).
///
/// # Errors
///
/// [`UipirError::UnexpectedEof`] if `bytes` is too short at any point
/// (including for the magic itself); [`UipirError::BadMagic`] if the
/// first four bytes are not `"RRT1"`; [`UipirError::VarintTooLong`] for a
/// malformed varint; [`UipirError::ZeroCellCount`] for a group whose
/// `cell_count` is `0`; [`UipirError::RecordIndexOutOfRange`] /
/// [`UipirError::CellIndexOutOfRange`] if a gap advances an index to or
/// past `b`'s bound (this also catches a gap large enough to overflow —
/// the running index is computed in `u64`, so it cannot wrap, and is
/// then compared against the `u32` bound); [`UipirError::ZeroDelta`] /
/// [`UipirError::DeltaOutOfRange`] for a decoded `γ`; and
/// [`UipirError::TrailingBytes`] if bytes remain after the last field.
pub fn decode(bytes: &[u8], b: &TranscriptBounds) -> Result<Transcript, UipirError> {
    if bytes.len() < MAGIC.len() {
        return Err(UipirError::UnexpectedEof);
    }
    if bytes[..MAGIC.len()] != MAGIC {
        return Err(UipirError::BadMagic);
    }
    let mut pos = MAGIC.len();

    let version = read_varint(bytes, &mut pos)?;
    let group_count = read_varint(bytes, &mut pos)?;
    let modulus: i64 = 1i64 << u64::from(b.plaintext_bits);

    let mut entries = Vec::new();
    let mut prev_record: Option<u32> = None;
    for _ in 0..group_count {
        let record_gap = read_varint(bytes, &mut pos)?;
        let record64 = match prev_record {
            None => u64::from(record_gap),
            Some(prev) => u64::from(prev) + u64::from(record_gap) + 1,
        };
        if record64 >= u64::from(b.num_records) {
            return Err(UipirError::RecordIndexOutOfRange {
                index: record64.min(u64::from(u32::MAX)) as u32,
                bound: b.num_records,
            });
        }
        let record = record64 as u32;

        let cell_count = read_varint(bytes, &mut pos)?;
        if cell_count == 0 {
            return Err(UipirError::ZeroCellCount);
        }

        let mut prev_cell: Option<u32> = None;
        for _ in 0..cell_count {
            let cell_gap = read_varint(bytes, &mut pos)?;
            let cell64 = match prev_cell {
                None => u64::from(cell_gap),
                Some(prev) => u64::from(prev) + u64::from(cell_gap) + 1,
            };
            if cell64 >= u64::from(b.record_cells) {
                return Err(UipirError::CellIndexOutOfRange {
                    index: cell64.min(u64::from(u32::MAX)) as u32,
                    bound: b.record_cells,
                });
            }
            let cell = cell64 as u32;

            let code = read_varint(bytes, &mut pos)?;
            let delta = zigzag_decode(code);
            if delta == 0 {
                return Err(UipirError::ZeroDelta { record, cell });
            }
            if i64::from(delta).abs() >= modulus {
                return Err(UipirError::DeltaOutOfRange {
                    record,
                    cell,
                    delta,
                });
            }

            entries.push(CellDelta {
                record,
                cell,
                delta,
            });
            prev_cell = Some(cell);
        }
        prev_record = Some(record);
    }

    if pos != bytes.len() {
        return Err(UipirError::TrailingBytes);
    }

    Ok(Transcript::from_parts(version, entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn bounds() -> TranscriptBounds {
        TranscriptBounds {
            num_records: 8,
            record_cells: 4,
            plaintext_bits: 4, // p = 16
        }
    }

    fn entry(record: u32, cell: u32, delta: i32) -> CellDelta {
        CellDelta {
            record,
            cell,
            delta,
        }
    }

    #[test]
    fn round_trips_empty_transcript() {
        let t = Transcript::from_parts(7, vec![]);
        let bytes = encode(&t);
        assert_eq!(bytes, vec![b'R', b'R', b'T', b'1', 7, 0]);
        let back = decode(&bytes, &bounds()).unwrap();
        assert_eq!(back.version(), 7);
        assert!(back.is_empty());
    }

    /// Hand-computed encoding (see the module's rustdoc derivation in
    /// the implementation checklist / PR description): version 5,
    /// entries `(1,2,+3)`, `(1,3,-1)`, `(4,0,+7)` at `p=16`.
    #[test]
    fn worked_example_bytes() {
        let t = Transcript::from_parts(5, vec![entry(1, 2, 3), entry(1, 3, -1), entry(4, 0, 7)]);
        let bytes = encode(&t);
        assert_eq!(
            bytes,
            vec![
                b'R', b'R', b'T', b'1', // magic
                0x05, // version = 5
                0x02, // record_groups = 2
                0x01, 0x02, // record gap=1 (record=1), cell_count=2
                0x02, 0x06, // cell gap=2 (cell=2), zigzag(3)=6
                0x00, 0x01, // cell gap=0 (cell=3), zigzag(-1)=1
                0x02, 0x01, // record gap=2 (record=1+2+1=4), cell_count=1
                0x00, 0x0E, // cell gap=0 (cell=0), zigzag(7)=14
            ]
        );
        let back = decode(&bytes, &bounds()).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn rejects_bad_magic() {
        let bytes = b"XXXX\x00\x00".to_vec();
        assert_eq!(decode(&bytes, &bounds()), Err(UipirError::BadMagic));
    }

    #[test]
    fn rejects_truncation_at_every_stage() {
        assert_eq!(decode(b"RR", &bounds()), Err(UipirError::UnexpectedEof));
        assert_eq!(decode(b"RRT1", &bounds()), Err(UipirError::UnexpectedEof));
        assert_eq!(
            decode(b"RRT1\x00", &bounds()),
            Err(UipirError::UnexpectedEof)
        );
        // A group header with no cells or delta bytes following.
        assert_eq!(
            decode(&[b'R', b'R', b'T', b'1', 0, 1, 0], &bounds()),
            Err(UipirError::UnexpectedEof)
        );
    }

    #[test]
    fn rejects_trailing_bytes() {
        let t = Transcript::from_parts(1, vec![]);
        let mut bytes = encode(&t);
        bytes.push(0xFF);
        assert_eq!(decode(&bytes, &bounds()), Err(UipirError::TrailingBytes));
    }

    #[test]
    fn rejects_zero_cell_count() {
        // magic, version=0, 1 group, record gap=0 (record=0), cell_count=0.
        let bytes = vec![b'R', b'R', b'T', b'1', 0, 1, 0, 0];
        assert_eq!(decode(&bytes, &bounds()), Err(UipirError::ZeroCellCount));
    }

    #[test]
    fn rejects_record_gap_reaching_bound() {
        let t = Transcript::from_parts(1, vec![entry(0, 0, 1)]);
        let bytes = encode(&t);
        // num_records=1: even record 0 is out of range (bound is 0).
        let tight = TranscriptBounds {
            num_records: 0,
            ..bounds()
        };
        assert_eq!(
            decode(&bytes, &tight),
            Err(UipirError::RecordIndexOutOfRange { index: 0, bound: 0 })
        );
    }

    #[test]
    fn rejects_cell_gap_reaching_bound() {
        let t = Transcript::from_parts(1, vec![entry(0, 3, 1)]);
        let bytes = encode(&t);
        let tight = TranscriptBounds {
            record_cells: 3,
            ..bounds()
        };
        assert_eq!(
            decode(&bytes, &tight),
            Err(UipirError::CellIndexOutOfRange { index: 3, bound: 3 })
        );
    }

    #[test]
    fn rejects_delta_out_of_range() {
        // p = 16 (plaintext_bits=4): |delta| must be < 16.
        let t = Transcript::from_parts(1, vec![entry(0, 0, 16)]);
        let bytes = encode(&t);
        assert_eq!(
            decode(&bytes, &bounds()),
            Err(UipirError::DeltaOutOfRange {
                record: 0,
                cell: 0,
                delta: 16
            })
        );
    }

    #[test]
    fn rejects_zero_delta() {
        // Craft a delta varint that zigzag-decodes to 0 directly (a
        // Transcript can never construct one, so build the bytes by
        // hand): magic, version=0, 1 group, record gap=0, cell_count=1,
        // cell gap=0, zigzag(0)=0.
        let bytes = vec![b'R', b'R', b'T', b'1', 0, 1, 0, 1, 0, 0];
        assert_eq!(
            decode(&bytes, &bounds()),
            Err(UipirError::ZeroDelta { record: 0, cell: 0 })
        );
    }

    #[test]
    fn rejects_non_canonical_varint() {
        // 0 encoded as two bytes (0x80, 0x00) instead of one (0x00): the
        // version field, right after the magic.
        let bytes = vec![b'R', b'R', b'T', b'1', 0x80, 0x00];
        assert_eq!(decode(&bytes, &bounds()), Err(UipirError::VarintTooLong));
    }

    #[test]
    fn rejects_varint_over_five_bytes() {
        let bytes = vec![b'R', b'R', b'T', b'1', 0x80, 0x80, 0x80, 0x80, 0x80, 0x01];
        assert_eq!(decode(&bytes, &bounds()), Err(UipirError::VarintTooLong));
    }

    /// Build a canonical `Transcript` from raw `(record, cell, delta)`
    /// triples: dedup by `(record, cell)` (last write wins), drop zeros,
    /// clamp deltas into `(−p,p)`, sort — the same shape
    /// `DBMutation`/`decode` always produce.
    fn canonicalize(
        raw: Vec<(u32, u32, i32)>,
        num_records: u32,
        record_cells: u32,
        plaintext_bits: u32,
    ) -> Transcript {
        let bound = 1i64 << u64::from(plaintext_bits);
        let mut map = std::collections::BTreeMap::new();
        for (r, c, d) in raw {
            let r = r % num_records.max(1);
            let c = c % record_cells.max(1);
            let d = (i64::from(d) % bound) as i32;
            if d != 0 {
                map.insert((r, c), d);
            } else {
                map.remove(&(r, c));
            }
        }
        let entries = map
            .into_iter()
            .map(|((record, cell), delta)| CellDelta {
                record,
                cell,
                delta,
            })
            .collect();
        Transcript::from_parts(3, entries)
    }

    proptest! {
        /// Every canonical transcript round-trips through `encode`/`decode`
        /// exactly, for varied shapes.
        #[test]
        fn round_trip(
            raw in prop::collection::vec((0u32..20, 0u32..10, -50i32..50), 0..40),
            num_records in 1u32..20,
            record_cells in 1u32..10,
            plaintext_bits in 1u32..6,
        ) {
            let t = canonicalize(raw, num_records, record_cells, plaintext_bits);
            let b = TranscriptBounds { num_records, record_cells, plaintext_bits };
            let bytes = encode(&t);
            let back = decode(&bytes, &b).expect("a canonical transcript must decode");
            prop_assert_eq!(back, t);
        }
    }
}
