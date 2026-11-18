# CLAUDE.md — rrpir-keyword

Purpose: time-travel keyword PIR (§7) over the KV-SCF (`segmented-cuckoo`, a
pinned git dependency on `orochi-network/IKPIR` at the paper's baseline
commit): `KeywordServer<C, S>` runs `d` `rrpir-uipir` servers, one per
segment, sharing one authoritative key-value map; `KeywordClient<S>` wraps
`d` `rrpir-timetravel` clients sharing one version counter and one pin.
Plus the §9 `eth_getBalance` workload built on it.

Status: implemented.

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
    generator.rs  WorkloadGenerator, BlockCounts, BalanceModel
    mod.rs        parse_block_counts (reads a caller-supplied trace CSV by
                  column name; this crate carries no trace data of its own)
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
  irrelevant — the whole store is discarded and rebuilt fresh from the live
  map *as it would be after this entire block* (computed via a clone +
  replay, only on this rare path — the common, successful path commits the
  live map in place with no clone).
- **A rebuild is staged entirely in locals (`KeywordServer::attempt_rebuild`)
  and committed to `self` only on success**, retrying at the next doubling
  (up to `MAX_REBUILD_ATTEMPTS`, currently 4) on `TableFull` alone — every
  other failure (filter-term/noise budget/shape) poisons immediately,
  since no further doubling can fix it (see `config.rs`'s domination
  argument and `derive_pb`'s monotonicity). **Never mutate `self.config`/
  `self.store`/etc. before a rebuild attempt is known to fully succeed** —
  by the time a rebuild runs, pass 2 has already partially mutated the old
  store, so there is no clean pre-block state to fall back to if the
  rebuild itself fails; the only safe move on an unrecoverable failure is
  `self.poisoned = true`, never a partial/guessed recovery. Exhausting
  every attempt, or any non-`TableFull` error, poisons and returns; every
  later `apply_block`/`answer` call then returns
  `KeywordError::ServerPoisoned` (`check_poisoned` is the first line of
  both). Regression test: `tests/poisoned.rs`.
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
  and `KeywordClient::version`/`reach` read `segments[0]`, `pin` is
  `Some` only if every segment agrees (segments may be settled
  independently with `settle_cells(segment, cells)`) — or,
  for `apply_block`'s return, assert every transcript in one `Block`
  shares the same `version` field, checked by
  `segments_share_version_and_pin`).
- **A `KeywordPending` never outlives a rebuild.** `KeywordClient` tracks
  the rebuild `epoch` (`0` at `new`, a `Rebuild` item's `epoch` after it),
  stamps it into every `KeywordPending`, and `check_answer_arity` (the first
  line of every finishing method) rejects a mismatch with
  `KeywordError::StaleKeywordQuery`. Each segment's own `HintEpoch` check
  already rejects a pending from a different deployment, but cannot see a
  rebuild that reuses seeds and shape, while the pending's fingerprint and
  bucket choice come from the old geometry. Regression test:
  `tests/pending_epoch.rs`.
- **`KeywordClient::apply`'s `Block` case pre-checks every segment's
  expected next version before applying any of them**, using only
  `Transcript::version()`/`TimeTravelClient::inner().version()` (read-only)
  — a cheap, atomic rejection for the common out-of-order/duplicate case.
  `TtError::Desynchronized` (the archive-index/inner-version invariant)
  cannot arise from this client's own usage, since it never advances one
  segment's inner client without going through
  `TimeTravelClient::apply_transcript` for every segment. **That pre-check
  does not prove `apply_transcript` will succeed, though** — a
  version-correct transcript can still fail deeper down (e.g. a
  staleness/running-sum overflow inside `Client::apply_transcript`), so the
  loop that actually applies transcripts propagates that error (`?`, never
  `.expect()`). If it fails after an earlier segment in the same call
  already advanced, `self.desynchronized = true` and every later call
  (`query`/`finish_*`/`history`/a further `Block`) returns
  `KeywordError::ClientDesynchronized` via `check_desynchronized`
  (`check_answer_arity` calls it first, so the finishing methods inherit
  it); only a `Rebuild` is still accepted, since it replaces the client
  outright and clears the flag. Regression test: `tests/desync.rs`.
- **`KeywordClient::history` calls each segment's own `history` exactly
  once** and reuses its step-function result (binary search, via
  `partition_point`) for every version in the union, rather than calling
  `finish_as_of` once per version — the latter would repeat each segment's
  expensive `Rewind`+`Recover` once per version instead of once per
  segment, which the paper's Theorem 6.1 remark ("one query yields the
  whole retained history") explicitly rules out. Regression test:
  `tests/history.rs::history_matches_reference_at_scale`.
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
- **This crate ships no trace data of its own** — `parse_block_counts`
  reads a caller-supplied CSV's `inserts`/`updates`/`deletes` columns by
  name (so it accepts a minimal 4-column file or a richer one, e.g. the
  workspace's own canonical `crates/rrpir-bench/data/cans2026-mainnet-window.csv`,
  in any column order) rather than embedding a copy of that file here.
  Never re-add a `data/` directory or an `include_str!`ed trace to this
  crate — that duplicates the canonical copy and drifts from it.
- `WorkloadGenerator` mints synthetic addresses and clamps `updates`/
  `deletes` to the current live population when a block's requested count
  exceeds it (documented, not silent) — a small synthetic run starts from
  an empty universe, unlike a real deployment's own pre-existing accounts.
- **Balances follow `BalanceModel`, not a uniform draw.** A fresh insert
  balance is log-uniform over a wide magnitude range; an update moves the
  *existing* balance by a small, log-uniform-magnitude signed delta
  (flipping sign rather than leaving the valid range `0 < balance <
  2^96`) instead of replacing it with an unrelated fresh number — a real
  balance change (a transfer or a gas fee) is small relative to the
  account's total. `WorkloadGenerator` therefore tracks each live
  address's *current* balance, not just the address (needed to compute
  the next delta from). `BalanceModel::default`'s exponents are calibrated
  empirically against `rrpir-bench`'s `t6_eth` at the default scaled store
  over the full mainnet window, so measured entries/bytes per block land
  within the CANS 2026 deployment's own +/-5% band (`BalanceModel`'s own
  rustdoc has the model and the achieved ratios);
  `tests::balance_model_changes_few_cells_per_update` pins the per-update
  shape so a future re-calibration is a deliberate, checked change.
