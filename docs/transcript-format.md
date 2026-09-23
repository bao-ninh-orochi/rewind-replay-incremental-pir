# Transcript wire format

Normative specification of the byte encoding of a `rrpir_uipir::Transcript`
— the record of one batch's changed cells that `DBMutation` publishes (paper
§4, Fig. 3) and a client folds into its staleness `F` via `StalenessUpdate`.
`crates/rrpir-uipir/src/codec.rs` implements it (`encode`, `decode`); its
unit tests enforce it. Where this document and the code disagree, this
document is the specification and the code is wrong.

## 1. Why this format

A transcript's entries are already canonical (`Transcript::validate`):
sorted strictly by `(record, cell)`, one entry per pair, every signed delta
`γ` nonzero and in `(−p, p)`. Records and cells are therefore stored as
**gaps** from the previous one rather than as raw indices — a batch that
touches nearby records compresses well, and the gap encoding makes an
out-of-order or duplicate entry structurally unrepresentable rather than
merely disallowed. `γ` is stored zigzag-encoded so that small magnitudes
(the common case: most cells change by a small amount relative to `p`) use
few bytes regardless of sign.

This is a specification of what is sent, not a compression scheme; no
attempt is made to reach the fixed-width bound `L` (§4 below) — the codec is
usually smaller than `L` bits per entry, never required to match it.

## 2. Grammar

```
transcript := magic version group_count group*
magic      := "RRT1"                          (4 bytes, literal)
version    := varint                          (the version this batch produced)
group_count:= varint                          (number of touched records)
group      := record_gap cell_count cell+
record_gap := varint    -- first group: the record index itself;
                           later groups: record − previous_record − 1
cell_count := varint    -- >= 1 (a group always has at least one cell)
cell       := cell_gap delta
cell_gap   := varint    -- same gap rule as record_gap, within one group
delta      := zigzag_varint(γ)
```

`varint` is unsigned LEB128 (7 bits per byte, high bit = continuation),
**canonical**: the fewest bytes that represent the value, at most 5 for a
`u32` (`⌈32/7⌉`). `zigzag_varint(γ)` maps `γ` to `u = 2γ` for `γ ≥ 0` and
`u = −2γ−1` for `γ < 0` (so `0, −1, 1, −2, 2, … ↦ 0, 1, 2, 3, 4, …`), then
writes `u` as a `varint`.

**The empty transcript is valid and required**: `group_count = 0` encodes
as just `magic, varint(version), varint(0)` — 6 bytes minimum (fewer only
if `version` needs no continuation byte, which is always true for
`version < 128`). An empty batch is still a version (paper §4: "each batch
makes a new version"), and every batch the incremental keyword layer's
untouched segments emit at a block boundary is empty, so this case is
exercised routinely, not a corner case.

## 3. Canonical form and rejection

Every encoder emits, and every decoder accepts only, the form above with:

- groups in strictly increasing `record` order, cells within a group in
  strictly increasing `cell` order (both enforced structurally by the gap
  rule: a gap is a `u32`, so a record/cell index can never repeat or go
  backward);
- every `cell_count ≥ 1` (a group with zero cells is not canonical — the
  empty transcript has zero *groups*, never a group with zero cells);
- every `varint` in its canonical (minimal-length) LEB128 form;
- every decoded `γ ≠ 0` and `|γ| < p` (`p = 2^plaintext_bits`, from the
  `TranscriptBounds` the decoder is called with);
- every decoded `record < N̂` and `cell < w` (also from `TranscriptBounds`);
- no bytes left over after the last field.

`decode` rejects any violation with a typed `UipirError`, checked as each
field is parsed (so a pathological gap is caught immediately via `u64`
arithmetic, before it could overflow a `u32` index): a missing/mismatched
magic, a truncated stream, an over-long or non-canonical varint, a zero
`cell_count`, an out-of-range record/cell, and a `γ` that is zero or
`|γ| ≥ p`. It never panics and never returns a partially built `Transcript`.

## 4. Worked example

`N̂ = 8`, `w = 4`, `plaintext_bits = 4` (`p = 16`). Transcript at version 5
with entries `(record=1, cell=2, γ=+3)`, `(record=1, cell=3, γ=−1)`,
`(record=4, cell=0, γ=+7)`:

| field | value | varint bytes |
|---|---|---|
| magic | `"RRT1"` | `52 52 54 31` |
| version | 5 | `05` |
| group_count | 2 | `02` |
| group 1: record_gap | 1 (first group ⇒ record = 1) | `01` |
| group 1: cell_count | 2 | `02` |
| cell (1,2,+3): cell_gap | 2 (first in group ⇒ cell = 2) | `02` |
| cell (1,2,+3): delta | zigzag(3) = 6 | `06` |
| cell (1,3,−1): cell_gap | 3 − 2 − 1 = 0 | `00` |
| cell (1,3,−1): delta | zigzag(−1) = 1 | `01` |
| group 2: record_gap | 4 − 1 − 1 = 2 | `02` |
| group 2: cell_count | 1 | `01` |
| cell (4,0,+7): cell_gap | 0 (first in group ⇒ cell = 0) | `00` |
| cell (4,0,+7): delta | zigzag(7) = 14 | `0E` |

Full encoding (16 bytes):
`52 52 54 31 05 02 01 02 02 06 00 01 02 01 00 0E`.

Pinned by `codec::worked_example_bytes`.

## 5. Fixed-width accounting (`L`, Proposition 4.6)

Independent of the codec above, the paper bounds the size of a transcript
entry by a fixed-width encoding: `L = ⌈log2(N̂w)⌉ + ⌈log2(2p−1)⌉` bits — a
record/cell pair folded into one index in `[0, N̂w)`, plus a signed delta in
`(−p,p)` (`2p−1` possible values). `entry_bits(N̂, w, plaintext_bits)`
computes it exactly (no floating-point rounding: `⌈log2 x⌉` is computed via
`x.next_power_of_two()`'s bit length), and
`Transcript::fixed_width_bits(bounds) = |entries|·L`. At the paper's
illustrative shape `N̂w = 2^30`, `p = 2^8`: `L = 30 + ⌈log2 511⌉ = 30 + 9 =
39`, matching the paper's own worked value (pinned by
`transcript::entry_bits_matches_formula`). This quantity is an accounting
bound for Table 1 / Proposition 4.6, not what the codec above actually
sends — the codec's gap/zigzag encoding is usually smaller.
