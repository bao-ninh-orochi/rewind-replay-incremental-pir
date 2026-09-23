# Time-travel keyword PIR: the KV-SCF composition, Theorem 7.1, and `eth_getBalance`

Paper §7 ("Time-Travel Keyword PIR") and §9 ("Application: Private
`eth_getBalance` across History"), each claim stated as in
`paper/main/main.tex`, with a proof sketch, what enforces it in
`rrpir-keyword`, and the test that checks it. Notation follows
`docs/math.md`/`docs/time-travel.md`: `d` is the KV-SCF's arity, `z` its
bucket size, `f` its fingerprint width, `k` the current version, `t` an
as-of query's target version. This file adds `N` for one segment's bucket
count (`segment_size`; the construction's own "d segments of N buckets") and
`X_t` for the set of keys the filter holds at version `t`.

## Segments as index PIRs over buckets, one version counter and pin

The KV-SCF spreads key-value pairs over `d` segments of `N` buckets each,
`z` slots per bucket. Key `x` has one fixed candidate bucket per segment,
`i_σ(x) ∈ [σN, (σ+1)N)`; a keyword query is `d` index queries, one per
segment, and the client scans the `dz` recovered slots for `x`'s
fingerprint. This crate runs, in every segment, the updatable index PIR of
§4 with the version archive and as-of query of §6 (`rrpir-timetravel` over
`rrpir-uipir`) — record `j` of segment `σ`'s index PIR *is* bucket `σN+j`,
`w = z·`cells-per-slot cells copied verbatim from the KV-SCF's own packed
representation. A keyword mutation (`insert`/`update`/`delete`) rewrites
`O(1)` buckets — at most `MaxKicks+1` for an insert that relocates entries
along its cuckoo path — and every segment folds its own transcript (empty
if untouched) into its own `F_σ`; all segments share one version counter
and one pin.

**Enforced by**: [`KeywordServer::apply_block`](../crates/rrpir-keyword/src/server.rs)
validates a block of [`KeywordOp`](../crates/rrpir-keyword/src/op.rs)s
against the live key-value map (the source of truth — the KV-SCF store
holds only fingerprints and packed values), applies them to the store,
groups `drain_mutations()`'s touched buckets by
`(bucket/segment_size, bucket%segment_size)`, and issues one whole-record
`Update` per touched bucket to that segment's `rrpir_uipir::Server` —
*every* segment calls `apply_batch` every block, even with an empty
`Vec<Update>`, so the `d` version counters can never drift apart.
[`KeywordClient::apply`](../crates/rrpir-keyword/src/client.rs) pre-checks
every segment's expected next version before applying any of them, but a
version-correct transcript can still be rejected deeper down (e.g. a
staleness/running-sum overflow); if that happens after another segment in
the same call already advanced, the client marks itself desynchronized
(`KeywordError::ClientDesynchronized` on every later call except a
`Rebuild`, which always recovers it) rather than risk answering from
segments that no longer share one version.

**Tested by**: `tests/shared_state.rs::empty_block_advances_every_segment`
(a block with no ops still produces one empty transcript per segment and
advances the version by one); `tests/shared_state.rs::segments_share_version_and_pin`
(a mix of single-segment and empty blocks; every transcript in one `Block`
carries the same version, and `KeywordClient::apply` — which would report
`Desynchronized`/`VersionMismatch` the moment two segments disagreed —
never errors across the run); `tests/desync.rs` (a transcript that passes
the version pre-check but fails a deeper shape check, fed to one of two
segments after the other already advanced, desynchronizes the client and
every later call reports it, until a `Rebuild` recovers it).

## The as-of keyword query

Steps 1-3 of the index PIR's as-of query (Fig. 5, `docs/time-travel.md`)
run in each segment unchanged, recovering the candidate bucket at the
pin; step 4 moves each bucket to version `t`. The client then scans the
`d` recovered buckets' `dz` slots for `x`'s fingerprint, exactly as the
KV-SCF's own (non-time-travel) scan does at whichever version they were
moved to.

*Why a relocation cannot break this.* A cuckoo relocation moves an entry
only between the candidate buckets of its own key — fixed for the
filter's lifetime — and is an ordinary bucket rewrite in the transcript.
So at every version `t` since the last rebuild, `x` (if present) lies in
one of the `d` buckets the client already recovered and moved to `t`;
there is no other bucket it could be hiding in.

**Enforced by**: [`KeywordClient::query`](../crates/rrpir-keyword/src/client.rs)
computes `x`'s candidate buckets once, via `CuckooParams::candidate_buckets`
(the same pure function the KV-SCF's own `insert`/`get` use — this crate
never re-derives its own notion of "which buckets"); `finish_as_of`/
`finish_current` run `TimeTravelClient::finish_as_of`/`finish_current` per
segment and then `scan` every slot of every recovered bucket via
`unpack_slot_cells`, returning the first fingerprint match's value or
`None`.

**Tested by**: `tests/theorem_7_1.rs::theorem_7_1_as_of_matches_reference_every_version_*`
(random keyword op sequences on a small, high-load table — so relocations
happen — checked against a plain per-version reference map, every key
present or absent, at every version since the last rebuild; both backends
at a toy `n`, plus one run at a deployed `n`; non-vacuity asserted: at
least one present `(key, version)` pair and more than one distinct value
observed); `tests/relocation.rs::relocation_stays_in_candidate_buckets`
(a forced or highly-loaded KV-SCF run, independent of this crate's own
client/server, confirming every relocated entry's fingerprint is still
found within its own candidate buckets); `tests/presence.rs::absent_keys_return_bottom`
(a key never inserted, and a key inserted then deleted, both decode to
`None`); `tests/theorem_7_1.rs::query_independent_of_target_version` (the
keyword query sent to the server does not depend on which `t` the caller
will later ask for — mirrors `rrpir-timetravel`'s own test of the same
name, one layer up); `tests/history.rs::history_matches_reference` (one
query's `history()` — the union of every segment's own change versions,
paired with the value at each — matches a step-by-step reference, and is
constant between change versions), and `::history_matches_reference_at_scale`
(the same property over many more change points, some spanning
multi-version gaps); `tests/validity.rs::invalid_block_is_rejected_atomically`.

`history` costs one `Rewind`+`Recover` per segment (`d` total, each
segment's own `TimeTravelClient::history` call) plus cheap, LWE-free
lookups for every version in the union — never one `Recover` per version.
Each segment's own `history` already returns a step function (its bucket's
value at every version it changed, constant in between); this crate's
`history` binary-searches that step function (`partition_point`) for each
version in the `d`-way union instead of re-querying a segment per version,
matching Theorem 6.1's remark that one query yields a record's whole
retained history.

## Theorem 7.1's two failure terms and the κ split

For a key present at `t`: wrong value with probability at most `dδ +
|X_t|·2^-f/N`. For a key absent: a value at all with probability at most
`dδ + dz·2^-f`. The first summand in both is the index PIR's own decode
failure, union-bounded over the `d` segments; the second is the KV-SCF's
fingerprint-collision term.

This crate splits the `κ`-bit combined budget in half, `κ+1` each, and
checks the filter term is config-only (no need to know `|X_t|` at
deployment time): since a filter can never hold more than `dNz` keys
(its own total slot count), `|X_t| ≤ dNz` always, so `|X_t|/N ≤ dz`
always — the present-key term is dominated by the absent-key term at
every load up to capacity. So [`KeywordConfig::validate`](../crates/rrpir-keyword/src/config.rs)
gates on `filter_term_absent = log2(dz) - f ≤ -(κ+1)` alone; the index
term gets the rest via [`derive_pb`](../crates/rrpir-keyword/src/server.rs),
`max_plaintext_bits::<S>(κ+1, |pb| { w = z·⌈(f+v)/pb⌉;
Geometry{ rows: Layout::for_scheme::<S>(N, w).rows(), cells_decoded: d·w } })`
— `cells_decoded = d·w` because one keyword query decodes `d` records
total (one per segment), the same union bound the `dδ` term needs.

**Enforced by**: `KeywordConfig::validate`, `derive_pb` (both above).

**Tested by**: `config::tests::config_refuses_filter_term_above_budget` (a
tiny `f` is refused at both tested arities, `d=2` and `d=4`);
`config::tests::present_key_term_never_exceeds_absent_key_term_within_capacity`
(the domination argument, checked numerically over a spread of loads);
`config::tests::t6_geometry_achieves_kappa_40` (the `eth_getBalance`
geometry — `f=64`, a 112-bit value, `pb` selected `=8` ⇒ 22 cells/slot,
matching the CANS deployment's own slot width — meets both `κ+1` budgets,
hence the combined `κ=40`).

## Rebuilds

When an insert overflows the filter, it is rebuilt at twice the buckets
with fresh hashing, re-hashing every key into new buckets. Transcripts
name buckets, so they cannot carry one across a rebuild: time travel
reaches only the versions since the last rebuild.

**Enforced by**: [`KeywordServer::apply_block`](../crates/rrpir-keyword/src/server.rs)
catches `CuckooError::TableFull` from the store and computes the
**post-block** live key-value map (the block's ops replayed onto a clone
of the pre-block map — this already includes the insert that overflowed
the old, too-small store, since the *map* has no capacity limit, only the
*filter* does). `KeywordServer::rebuild` then tries doubling `num_buckets`
in a bounded loop (`MAX_REBUILD_ATTEMPTS`, currently 4): each attempt
re-derives `plaintext_bits`/`Layout`, builds a fresh store, and inserts
every live key into it, entirely in local variables — `self` is touched
only once, on success, with the new store, segments (`Setup` fresh at
version `k+1`, new seeds), live map, and bumped epoch. `TableFull` during
an attempt retries at the next doubling; any other failure — or exhausting
every attempt — cannot be fixed by more doubling (the filter term does not
depend on `num_buckets`, and the noise budget only ever gets *harder* as
`N` grows), so the server is left poisoned instead
(`KeywordError::ServerPoisoned` on every later `apply_block`/`answer`):
pass 2 already partially mutated the pre-rebuild store, so there is no
clean state left to serve from otherwise.

**Tested by**: `tests/rebuild.rs::rebuild_resets_reach` (a degenerate
2-bucket, 1-slot table where a 3rd distinct key deterministically cannot
be placed or kicked anywhere; as-of before the rebuild's version errors,
at or after it works and returns the correct, rebuilt value, including for
the very key that triggered the rebuild); `tests/poisoned.rs` (a post-block
live map more than four doublings of a 2-slot table could ever hold, by
pigeonhole rather than chance, exhausts every attempt; the server reports
`RebuildStillFull`, then `ServerPoisoned` on every later call).

## The `eth_getBalance` geometry

The CANS 2026 deployment answers `eth_getBalance` at the current block
only: a `(d,z)=(2,4)` KV-SCF, keyed by address, SimplePIR per segment, a
32-bit fingerprint plus a verified 32-bit key tag inside a 144-bit value.
Composed with time travel (§7), each finalized block is one batch, and
`eth_getBalance(a,t)` becomes the as-of keyword query of `(a,t)`, `⊥` read
as a zero balance.

This crate takes the equivalent, simpler route Theorem 7.1 speaks about
directly: a wider `f=64` fingerprint in place of the in-value key tag, and
a 112-bit value (balance 96 bits ‖ a plain 16-bit integrity checksum — see
`crates/rrpir-keyword/CLAUDE.md` for why the checksum is not a security
mechanism). At `pb=8` this is exactly the deployment's own slot geometry
(`⌈(64+112)/8⌉ = 22` cells/slot, same as `⌈(32+144)/8⌉`), the same `2^-64`
per-slot collision probability, and the same transcripts (an update
rewrites the balance and checksum cells only; fingerprints never change on
update).

This crate carries no trace data of its own: it replays whichever
per-block insert/update/delete counts a caller supplies, over synthetic
addresses and balances
([`WorkloadGenerator`](../crates/rrpir-keyword/src/workload/generator.rs)).
[`parse_block_counts`](../crates/rrpir-keyword/src/workload/mod.rs) reads
those three columns, by name, from any trace CSV a caller loads — in
particular this workspace's own canonical
`crates/rrpir-bench/data/cans2026-mainnet-window.csv` (per-block mutation
counts measured from the CANS 2026 deployment's 959-block mainnet
measurement window; provenance in that file's own `PROVENANCE.md`) —
without this crate duplicating that file or depending on `rrpir-bench`.

Synthetic addresses are minted sequentially and never collide; synthetic
balances follow `BalanceModel`
([`workload::generator`](../crates/rrpir-keyword/src/workload/generator.rs)):
a fresh insert balance is log-uniform over a wide magnitude range, and an
update moves the *existing* balance by a small, log-uniform-magnitude
signed delta rather than replacing it with an unrelated fresh number — a
real balance change (a transfer or a gas fee) is small relative to the
account's total, which a uniform fresh draw is not. `BalanceModel::default`'s
exponents are calibrated empirically against `rrpir-bench`'s `t6_eth`, run
at the default scaled store over the full 959-block mainnet window, so the
measured mean entries/bytes per block land within the CANS 2026
deployment's own +/-5% band of its reported `touched_cells`/`delta_bytes`
(`BalanceModel`'s own rustdoc has the full model, the calibration run, and
the achieved ratios — kept there rather than duplicated here, so a
re-calibration only needs updating in one place).

**Tested by**: `workload::value::tests::workload_value_codec_round_trip`
(balance ‖ checksum round-trips; a corrupted checksum or balance byte
decodes as `ChecksumMismatch`, never as a — silently wrong — balance);
`workload::generator::tests::workload_block_counts_are_honoured`;
`workload::generator::tests::balance_model_changes_few_cells_per_update`
(the calibrated model changes only a modest share of the value bytes per
update, nowhere near "every byte, every time"); `workload::generator::tests::generated_balances_always_encode`;
`workload::tests::parse_block_counts_reads_the_canonical_header_shape`
(an inline sample in the canonical file's own 8-column header shape).
`examples/eth_getbalance.rs` runs a small end-to-end deployment against a
short inline sample of the canonical trace's first few rows and prints one
address's whole historical balance from one query.
