# CLAUDE.md — rrpir-keyword

Purpose: time-travel keyword PIR (§7) over the KV-SCF (`segmented-cuckoo`, a
pinned git dependency on `orochi-network/IKPIR` at the paper's baseline
commit): `KeywordServer<C, S>` runs `d` `rrpir-uipir` servers, one per
segment, sharing one authoritative key-value map; `KeywordClient<S>` wraps
`d` `rrpir-timetravel` clients sharing one version counter and one pin.
Plus the §9 `eth_getBalance` workload built on it.

Status: implemented (S5).

## File map

```
src/
  error.rs   KeywordError (Display + Error, wraps CuckooError/UipirError/
             TtError/LweError via From)
  op.rs      KeywordOp -- Insert/Update/Delete
  scheme.rs  KeywordScheme -- bridges segmented-cuckoo's three per-arity
             CuckooKVStore constructors (arity/new_store), the only
             per-arity code in the crate
  config.rs  KeywordConfig::validate (Theorem 7.1's filter-term budget,
             taking the absent-key term as the config-only worst case);
             filter_term_absent/filter_term_present (both formulas, pub
             for a bench consumer)
  wire.rs    KeywordPublic<S>, KeywordItem<S> (Block/Rebuild),
             KeywordQuery, KeywordAnswer, KeywordPending, KeywordValue,
             HistoryEntry
  server.rs  derive_pb (plaintext-width/Layout selection),
             KeywordServer<C: KeywordScheme, S: LweScheme> -- new,
             apply_block (two-pass validate-then-apply, TableFull ->
             rebuild), answer
  client.rs  KeywordClient<S: LweScheme> -- new, apply, query,
             finish_current, finish_as_of, history, scan
  workload/
    value.rs      balance (96 bits) || checksum (16 bits) = 112-bit codec
    generator.rs  WorkloadGenerator, BlockCounts
    mod.rs        mainnet_959() trace loader
  data/
    eth_getbalance_blocks.csv  committed 959-block trace, provenance in
                               its own header comment
lib.rs       crate docs (= README.md via include_str!) + re-exports
```

## Invariants to keep

- **`KeywordClient<S>` carries a plain `CuckooParams`, no `C: IndexScheme`
  type parameter.** `candidate_buckets`/`slot_cell_range`/
  `pack_slot_cells`/`unpack_slot_cells` are all inherent on `CuckooParams`
  itself or free functions taking one — confirmed against the pinned
  `segmented-cuckoo` rev before writing any client code. Only
  `KeywordServer` needs the concrete scheme type (to hold a live
  `CuckooKVStore<C>`).
- **The live key-value map is the sole source of truth for key
  membership.** The KV-SCF store holds only fingerprints and packed values;
  a fingerprint collision could otherwise be mistaken for "key present".
  `KeywordServer::apply_block`'s pass 1 validates every op's precondition
  (`Insert` iff absent, `Update`/`Delete` iff present) against the live
  map — never against `store.contain`/`get`.
- **`apply_block` is two-pass and atomic** (ONR-005): pass 1 validates the
  whole batch (liveness + value length) against an overlay of the live
  map, touching nothing; pass 2 applies to the store. A `NotFound`/
  `InvalidParams` from pass 2 is `unreachable!()` — pass 1 already proved
  it can't happen (same pattern as `rrpir_uipir::Server::apply_batch`'s own
  `.expect()`s). Only `TableFull` is a real runtime branch (rebuild).
- **`TableFull` rebuilds from the post-block live map, not the pre-block
  one.** Pass 2's partial store mutations before the failing op are
  irrelevant — the whole store is discarded and rebuilt fresh at twice the
  buckets from the live map *as it would be after this entire block*
  (computed via a clone + replay, only on this rare path — the common,
  successful path commits the live map in place with no clone). A second
  `TableFull` during the rebuild's own repopulation is
  `KeywordError::RebuildStillFull`, not a retry loop (the plan prescribes
  doubling once).
- **One whole-record `Update` per touched bucket per segment, not
  per-cell deltas.** After pass 2 succeeds, `drain_mutations()` is grouped
  by `(bucket/segment_size, bucket%segment_size)` into touched local
  indices per segment; each touched bucket's *current* `w` cells are
  re-read from `store.as_cells()` (post-block) and handed to
  `Server::apply_batch` as one `Update` — its own `NetChangeTracker`
  computes the net transcript, so this crate never reasons about how many
  times a bucket was touched within one block.
- **Every segment's `apply_batch` runs every block, including an
  all-empty one** — this is what keeps `d` segments' version counters in
  lockstep by construction; neither `KeywordServer` nor `KeywordClient`
  tracks a version independently of the segments (`KeywordServer::version`
  and `KeywordClient::version`/`pin`/`reach` all read `segments[0]` — or,
  for `apply_block`'s return, assert every transcript in one `Block`
  shares the same `version` field, checked by
  `segments_share_version_and_pin`).
- **`KeywordClient::apply`'s `Block` case pre-checks every segment's
  expected next version before applying any of them**, using only
  `Transcript::version()`/`TimeTravelClient::inner().version()` (read-only).
  This is the one failure mode reachable from a malformed or out-of-order
  `KeywordItem` — `TtError::Desynchronized` cannot otherwise arise, since
  this client never advances one segment's inner client without going
  through `TimeTravelClient::apply_transcript` for every segment (it never
  exposes a raw per-segment `inner_mut()` to its own caller). The second
  pass (the actual `apply_transcript` calls) therefore `.expect()`s.
- **The filter term's budget check uses only the absent-key formula**
  (`log2(d·z) - f`), proven in `config.rs`'s module docs to dominate the
  present-key formula (`log2(|X_t|/N) - f`) at every load up to the
  filter's total slot capacity. Do not add a runtime `expected_keys`
  parameter to `KeywordConfig::validate` on the assumption the present-key
  term might bind tighter — it structurally cannot, given `|X_t| <=`
  capacity always.
- **`segmented_cuckoo::CuckooKVStore::insert`'s kicking loop uses
  `rand::rng()` internally** — not a caller-supplied seed. Whether some
  insert in a fixed key sequence needs a kick at all is deterministic
  (depends only on which buckets the keys hash to); only the *resolution
  path* is random. Tests that need a relocation (`relocation.rs`) either
  force one by construction (a table so overloaded a kick is mathematically
  required, e.g. `rebuild.rs`'s degenerate 2-slot table) or pick a load and
  shape with enough slack elsewhere that any kick needed is reliably
  resolvable (`relocation.rs`'s 100-into-128 run) — never "hope a random
  seed produces one".
- No `unsafe`; no panic reachable from caller-supplied `KeywordOp`/
  query/answer/transcript input (typed `KeywordError`); measured code
  stays single-threaded, non-SIMD.

## Workload notes

- The value codec's checksum (`workload::value`) is a plain
  non-cryptographic integrity fold (FNV-1a, truncated to 16 bits) — **not**
  a security mechanism; Theorem 7.1's guarantees come entirely from the
  fingerprint width `f = 64`. Its only job is making a corrupted value
  observably fail to decode.
- `data/eth_getbalance_blocks.csv` carries only `(block, inserts, updates,
  deletes)` counts from the CANS 2026 deployment's own measurement
  campaign — no real addresses or balances. `WorkloadGenerator` mints
  synthetic ones and clamps `updates`/`deletes` to the current live
  population when a block's requested count exceeds it (documented, not
  silent) — a small synthetic run starts from an empty universe, unlike
  the real deployment's own ~204.7M pre-existing accounts.
