# Time travel: the archive, the as-of query, and Theorem 6.1

Paper §6 ("Time-Travel Index PIR"), each claim stated exactly as in
`paper/main/main.tex`, with a proof sketch, what enforces it in
`rrpir-timetravel`, and the test that checks it. Notation follows
`docs/math.md`: `D_t` is the processed database after `t` batches, `t̄`
the pin, `F = D_cur − D_{t̄}` over `Z`. This file adds: `k` for the
current version (the paper's `cur`, spelled out because time travel talks
about several versions at once); `t` for an as-of query's target version;
`t̲` for a retention floor.

## The version archive and Eq. (4)

The archive after `k` batches is the list of transcripts
`trans_1,...,trans_k`, where `γ_{s,j,κ}` is the change of cell `κ` of
record `j` in batch `s` (`0` if unchanged). A client stores it as, per
cell, the running sums at the versions where the cell changed:

```text
P_{j,κ}(t) = Σ_{s≤t} γ_{s,j,κ}
```

and looks up the change of a record between any two versions as a
difference of two lookups (Eq. (4)):

```text
F_{t1→t2}[j][κ] = P_{j,κ}(t2) − P_{j,κ}(t1)
```

which is signed, so it serves `t1 < t2` and `t1 > t2` alike.

**Enforced by**: [`ArchiveIndex`](../crates/rrpir-timetravel/src/index.rs)
stores, per `(record, cell)`, the sorted `(version, P)` points where that
cell changed (`ingest`, the archive-side twin of `StalenessUpdate`), and
[`ArchiveIndex::suffix`] computes `P(latest()) − P(t)` per cell, nonzero
entries only.

A running sum looks like it could drift arbitrarily far from zero over
many oscillations of one cell. It cannot: for any transcript sequence that
is really `DBMutation`'s output applied to one evolving database, the sum
telescopes exactly to `D_t[κ] − D_base[κ]` — the difference of two values
that are themselves always in `[0,p)` (the same argument Remark 4.2 makes
for `F`, applied to the index's base version instead of a pin). So every
individual stored point is guaranteed to stay within `(−p,p)` — the same
bound `rrpir_uipir::Staleness::apply` enforces on `F`, not merely `i32`'s
much wider range — however many versions or oscillations separate it from
the base. [`ArchiveIndex::ingest`] enforces exactly that bound: two
individually canonical transcripts (each with `|delta| < p`, so each
alone passes `Transcript::validate`) can still combine into a running sum
that leaves `(−p,p)` while never approaching `i32`'s limits, and only a
transcript sequence that is *not* an honest history of one database can
produce that — exactly the untrusted input [`TimeTravelClient::join`]
accepts from a caller — so every accumulation is `checked_*`, rejecting
atomically and reporting `TtError::RunningSumOutOfRange` rather than
wrapping or panicking, even though the honest path never triggers it (see
`ArchiveIndex`'s module docs for the full argument).

**Tested by**: `tests/eq_4.rs::eq_4_running_sums_match_brute_force`
(proptest: random sequences of batches against a real `Server`; every
`suffix(record, t)` compared to the brute-force difference between two
directly-stored database snapshots, for every record and every retained
`t`); `index::tests::suffix_matches_hand_computed_eq_4` (a worked example
with two batches touching one cell in opposite directions);
`index::tests::ingest_rejects_a_running_sum_outside_the_plaintext_range_even_within_i32`
(two hand-built, individually canonical transcripts — `Transcript` has no
public constructor, so this test decodes them from raw bytes per
`docs/transcript-format.md` — whose combination leaves `(−p,p)` while
staying well within `i32`, rejected atomically).

## The as-of query (Fig. 5)

Steps 1-3 are an ordinary query (§3.2/§4, unchanged): `(qu,st) ← Query(i)`,
answered and `Rewind`ed to the pin, `v ← Recover(hint,st,ans) = D_{t̄}[i]`.
Step 4 is `Replay` with the change from the pin to the target version `t`
in place of the change to `cur`:

```text
D_t[i] = D_{t̄}[i] + F_{t̄→t}[i] mod p
```

Only step 4 ever names `t`.

**Enforced by**: [`TimeTravelClient::finish_as_of`] runs
`IndexReader::read_at_pin` (steps 1-3, identical to
`rrpir-uipir::Client::read_at_pin` for the plain construction) and then
combines `F_{t̄→t}[i]` with `rrpir_uipir::replay` — the very same `Replay`
the base construction uses for `cur`, just fed a different delta.

**As-of `Replay` without a value stored for the pin.** Taking `t1 = t̄` in
Eq. (4) directly would need the index to store `P(t̄)` for the pin
specifically. Instead, `finish_as_of` computes

```text
F_{t̄→t}[i] = F_{t̄→k}[i] − (P(k) − P(t))
```

where `F_{t̄→k}` is the inner client's own live staleness (already needed
for an ordinary query) and `P(k) − P(t)` is `ArchiveIndex::suffix(i, t)`.

*Why this is the same quantity.* `F_{t̄→k}[i] = D_k[i] − D_{t̄}[i]` (the
inner client's own invariant, Remark 4.2). `P(k) − P(t) = D_k[i] − D_t[i]`
(the telescoping argument above, applied to record `i`'s cells). Their
difference is `(D_k[i]−D_{t̄}[i]) − (D_k[i]−D_t[i]) = D_t[i] − D_{t̄}[i]`,
exactly `F_{t̄→t}[i]` — so the identity holds regardless of whether the
archive happens to reach back to `t̄` at all. This is the whole point:
the archive's index only ever needs to reach `t`, never `t̄`, which is
what makes retention (below) independent of the pin. At `t = t̄` both
sides of the subtraction cancel exactly, giving `Replay`'s ordinary
identity `D_{t̄}[i] + 0 = D_{t̄}[i]`.

**Tested by**: `tests/independence.rs::as_of_at_current_equals_finish` (at
`t = k`, `finish_as_of` equals `rrpir-uipir::Client::finish` bit for bit —
the two are not a divergent code path); `tests/independence.rs::query_independent_of_target_version`
(the query bytes sent to the server, under the same RNG, do not depend on
which `t` the caller will later ask for — `t` cannot leak into `qu`
because it is not chosen until after the server has already answered).

**Keeping the inner client and the archive index in lockstep.** The
identity above relies on `F_{t̄→k}` (from `inner`) and `P(k)` (from the
archive index) naming the *same* `k` — `TimeTravelClient` maintains
`index.latest() == inner.version()` as an invariant, advancing both
together only inside `apply_transcript`. `TimeTravelClient` therefore
offers no mutable access to the inner client (there is no `inner_mut()`;
`inner()` is read-only). The operations a caller needs on it — drawing
queries, moving the pin, and, for an incremental client, applying a
resize/growth event, none of which change `version()` — are the wrapper's
own methods (`query`, `prepare`, `settle_cells`, `move_pin_by_patch`,
`move_pin_by_download`, `apply_layout_event`), backed by the
`rrpir_uipir::IndexClient` trait whose contract is that none of them
changes `version()`. A hand-written `IndexClient` that broke that contract
is still caught: every reading method and `apply_transcript` check the
invariant and return `TtError::Desynchronized` rather than a wrong value
(test: `a_version_advance_behind_the_index_is_reported_by_every_method`).

`apply_transcript` is itself two-phase: the inner client bounds a running
sum relative to the *pin* and the archive index relative to the archive
*base*, and after a pin move a canonical transcript can pass one bound and
fail the other. It validates against the index (`ArchiveIndex::prepare`),
lets `inner` validate and apply atomically, and only then commits the
index, so a rejection from either side leaves both unchanged (test:
`tests/validation.rs`, `malformed_transcript_after_a_pin_move_is_a_typed_error_and_changes_nothing`).

## Theorem 6.1 (time travel)

> The construction of §4 (or the incremental one of §5 over it), with the
> full version archive and the as-of query of Fig. 5, is a time-travel
> index PIR (Definition 3.6): as-of correctness, index and version
> privacy, and efficiency equal to a query at `cur`, for every retained
> `t`.

**Proof (as-of correctness).** By Eq. (4) and Lemma 4.3's proof, step 4
uses the integer difference `F_{0→t}` (or, with a moved pin or a
retention floor, `F_{t̲→t}`/`F_{t̄→t}` — see below); by Lemma 4.1, `v` is
the decoding of `Answer(qu, D_{t̄})`, and by Lemma 4.3 the output is
`DB_t[i]` exactly when that decoding is correct. So the failure event is
the base scheme's at the pin, for every `t ≤ k` — unchanged by which `t`
is later chosen.

**Proof (index and version privacy).** The client sends only
`qu ← Query(i)` and nothing after the server replies; its downloads are
the public update stream. `t` enters only step 4, which runs entirely on
the client.

**Proof (efficiency).** The server runs one `Answer` at version `k` (plus,
under server-side `Rewind`, at most `c` multiply-adds) for every `t` — the
messages are one query and one answer regardless of the target. Beyond
its hint and `F`, the client stores the archive.

**Enforced by**: `TimeTravelClient<C: IndexReader>`, generic over the
small `IndexReader` trait so this applies uniformly to `rrpir-uipir`'s
construction (§4) and to `rrpir-iipir::IncClient` (§5) over it — never
special-cased to one concrete `C`.

**Tested by, clause by clause**:

- As-of correctness, every `t`: `tests/theorem_6_1.rs::theorem_6_1_as_of_correct_for_every_version`
  (a reference model storing every `DB_t` directly; every record, every
  `t ∈ [0,k]`, checked from one query per record) and its deployed-`n`
  twin, `theorem_6_1_as_of_correct_for_every_version_deployed_n`
  (`n = 1566`, Frodo), plus `theorem_6_1_as_of_correct_across_a_moved_pin`
  (the same check, split before/after a pin move — by patch and,
  separately, by download — so every `t` is re-verified under a *new*
  pin, including every `t` that now lies strictly before it). All three
  use a workload that changes every record on every round specifically so
  the check is non-vacuous: each asserts, by construction, that a large
  fraction of the checked `(record, t)` pairs actually differ from `cur`
  (a wrong sign in the as-of combination is invisible whenever they
  don't, since `suffix` is `0` exactly there) — confirmed by flipping
  `combine`'s subtraction locally and observing all three fail
  immediately, then reverting the flip.
- Index and version privacy (structural precondition): `tests/independence.rs::query_independent_of_target_version`.
- Efficiency (one query, one answer, for every retained version): `tests/history.rs::one_query_reads_every_version`.
- Over the IIPIR (§5), the same claim in full:
  `tests/over_iipir.rs::theorem_6_1_over_iipir_every_version` (`⊥`
  decoding at every version, inserts/deletes/re-inserts into freed slots,
  a reference model storing every version's full `Vec<Option<record>>`,
  both schemes, toy `n`, plus a deployed-`n` twin) and its two mid-window
  structural cases, `resize_inside_window` (Proposition 5.2: the pin
  becomes the resize's version, `Rewind` uses the new layout, `Replay`
  still uses the archive) and `growth_inside_window` (Remark 5.3: the
  hint and pin are untouched by the growth). See "Over the IIPIR" below.

## Over the IIPIR (§5)

Theorem 6.1 names the incremental construction explicitly ("the
construction of §4, or the IIPIR of §5 over it"), and nothing in this
crate is specialised to notice which one `C` is: `rrpir_iipir::IncClient<S>`
implements `IndexReader` with `Record = Option<Vec<u32>>`, decoding the
all-zero record to `⊥` exactly where `rrpir-uipir::Client` is the
identity (`crates/rrpir-iipir/src/lib.rs::decode_bottom`) — so
`finish_as_of`/`history` decode `⊥` correctly at every retained version,
not only at `cur`, with no code here aware that `⊥` exists. A `delete` is
just another `update` (to the all-zero record) as far as the archive is
concerned, so "what the server learns" below reads literally over the
IIPIR too: an as-of query from before a delete returns the value that was
really there, not an agreed sentinel.

A resize (Proposition 5.2) or an append-rows growth (Remark 5.3) inside
the window needs no support code here either, because of how
`IncClient::apply` handles each `StreamItem` (`docs/design.md`): a
`Resize`/`Grow` changes the inner client's layout (and, for a resize, its
hint and pin) but never its tracked `version()` — only the batch's own
`StreamItem::Batch` does that — so a caller folds a `Resize`/`Grow` in via
`TimeTravelClient::apply_layout_event` (`StreamItem::into_layout_event`
splits the two) and reserves `TimeTravelClient::apply_transcript` for the
`Batch` item alone (`crates/rrpir-timetravel/CLAUDE.md`). A resize
is thus exactly the "moved pin" case above (§6.3: "a resize is such a
scheduled move for every client"): `Rewind` starts using the new layout
immediately, while `Replay` keeps using the archive, which names records
rather than positions, so it does not need to know a resize happened at
all.

**Tested by**: `tests/over_iipir.rs` — see the Theorem 6.1 "Tested by"
list above for `theorem_6_1_over_iipir_every_version`,
`resize_inside_window`, and `growth_inside_window`; the History and "What
the server learns" sections below cite its remaining tests.

## History (the §6.1 footnote)

Once the client holds `D_{t̄}[i]`, it can compute `D_t[i]` for every
retained `t` without another query — so one query yields the whole
retained history of a record: its value at the reach's floor, and at
every version after it where one of its cells changed (constant in
between).

**Enforced by**: [`TimeTravelClient::history`] reads `D_{t̄}[i]` once,
then calls the same as-of combination step at the floor and at every
version [`ArchiveIndex::change_versions`] reports for that record
(deduplicated, restricted to strictly after the floor — the floor's own
value is always emitted separately, first).

**Tested by**: `tests/history.rs::history_matches_reference` (checked
against a reference database that also stores every version, including a
batch that rewrites a cell to the value it already had — which produces
no transcript entry at all, and so contributes no history entry either);
`tests/over_iipir.rs::history_over_iipir_includes_bottom_intervals` (the
same claim over the IIPIR: a slot's history includes `None` entries for
the retained versions where it was `⊥`, e.g. between a delete and the
re-insert that follows it).

## Retention and reach (§6.3)

If the server's archive keeps only the versions from a floor `t̲` to `k`,
Theorem 6.1 holds for `t̲ ≤ t ≤ k`. The paper's own construction needs the
client to additionally store the aggregate `F_{0→t̲}` to make this work
(unless the client moves its pin forward at least once per window); this
crate's as-of identity above needs no such aggregate at all, because it
never requires the archive to reach the pin — only the target `t`. So a
client's reach here is exactly `[archive's floor, inner client's version]`,
independent of where the pin sits, and independent of whether or how
often the pin has moved.

**Enforced by**: [`TimeTravelClient::reach`] returns
`archive_index.base() ..= inner.version()`;
[`TimeTravelClient::prune_before`]/[`ArchiveIndex::prune_before`] advance
the floor, collapsing each cell's points at or before it into one
carried-forward point *at* the new floor (not rebased to zero — see
`ArchiveIndex`'s module docs), so every `suffix` computed strictly after
the new floor is unaffected by pruning. Retention at the server
([`VersionArchive::prune_before`]) is independent of a client's own
retention: it only bounds what a *newly joining* client
([`TimeTravelClient::join`]) can still download via
[`VersionArchive::since`].

**Tested by**: `tests/retention.rs::retention_floor_shrinks_reach_and_keeps_values_correct_inside_it`,
`retention_floor_errors_below_floor` (a target below the floor is a typed
error, not silently wrong data), `retention_floor_is_monotonic_and_bounded_by_the_current_version`
(a backward `prune_before` is a no-op; one past the current version is
rejected), `retention_floor_bounds_a_joining_client` (a server-side
`VersionArchive::since` for an already-pruned version fails);
`tests/validation.rs::version_errors` (`t > k` and `t < t̲` both rejected
through the full query/answer/`finish_as_of` path, and the client remains
usable afterward).

## Joining clients (§6.3)

A client joining after `k0` batches have already happened does so in two
phases: at join time, a fresh hint pinned at `k0` plus the server's
archive transcripts for `t̲+1..k0`, ingested into the archive index only
(the hint already reflects them) — giving reach `[t̲, k0]`; from then on,
ordinary `apply_transcript` calls extend the reach to `[t̲, k]` exactly as
for a client that was there from the start.

**Enforced by**: [`TimeTravelClient::join`] takes the fresh `inner` and
an archive slice, and validates every transcript in it *itself* — against
`inner`'s declared shape (`num_records`/`record_cells`/`plaintext_bits`),
not by asking `inner` to decode anything, since a newly joining client
cannot yet trust that its own hint decoded correctly. It requires the
slice to reach exactly `inner.version()`, starting from the claimed
`base`.

**Tested by**: `tests/join.rs::join_with_archive` (a client joins at
`t̲ = 1` after the server has already reached `k0 = 3`, extends past the
join point, and answers as-of queries correctly throughout `[1, k]`, for
every record); `client::tests::join_rejects_an_archive_that_falls_short`
(an archive slice that does not reach `inner`'s version is rejected).

## Moved pins (§6.3)

A patched or downloaded hint equals `A·D_{t̄}` for the new pin `t̄`, so
Lemma 4.1/4.3 hold with `D_{t̄}` in place of `D_0`, and the as-of query
uses `F_{t̄→k}` for `Rewind` and `F_{t̄→t}` for `Replay` — unchanged from
the formula above, since it already treats `t̄` as a variable, not a
constant. For a target `t < t̄`, `Replay` moves the record *backward*.

**Enforced by**: nothing in `rrpir-timetravel` reads the pin except
through `IndexReader::staleness`/`read_at_pin`, both of which already
reflect wherever the pin currently is — a pin move, or a settle of any
subset of `F` (after which there may be no single-version pin at all), is
entirely the inner client's own affair
(`TimeTravelClient::{settle_cells, move_pin_by_patch, move_pin_by_download}`).

**Tested by**: `tests/pin_moves.rs::moved_pin_reads_backward` (both ways
of moving the pin — patch and download — then an as-of query for several
versions strictly before the new, moved-forward pin, each checked against
a reference database).

## Server-side `Rewind` and the as-of query (§4.5)

A client that sends its pin with the query (`Server::track_pin` +
`Server::answer_rewound`, or `IncServer`'s forwarding of both) gets back an
answer already rewound to the pin, so the time-travel layer must not
rewind it again. `TimeTravelClient` therefore has a second set of finishing
methods, `finish_current_rewound`, `finish_as_of_rewound` and
`history_rewound`, which run `Recover` then the same bounded `Replay`
(`IndexReader::read_at_pin_rewound` instead of `read_at_pin`); the target
version `t` is still named only there. The placements cannot be confused:
`ServerAnswer::rewound_to` records whether (and to which pin) the server
rewound, every finishing method requires the value its placement implies,
and a mismatch — a double `Rewind`, a missing one, or a server that
rewound to a different pin than the client's — is
`UipirError::RewindPlacementMismatch`, never a wrong record.

**Tested by**: `tests/server_rewind.rs` (every retained version, pin moved
and unmoved, agreement with the client-side path, every misuse),
`tests/over_iipir.rs::server_rewound_as_of_over_iipir_decodes_bottom_at_every_version`.

## What the server learns (§6.3)

The server sees each query, its time, the version it answered at, its own
mutations, and — under server-side `Rewind` or a hint download — the pin.
It never sees the record, the target version, whether the target lies
before or after the pin, or how many versions the client reads from one
query. A `delete` is public like any other mutation, and its transcript
entry carries the deleted value, so an as-of query before the deletion
still returns it — the construction offers no erasure.

**Tested by**: `tests/retention.rs::deleted_value_readable_inside_window`
("deleting" a record by overwriting it to a sentinel value; an as-of
query from before the delete still returns the prior value, while a query
at `cur` reads the sentinel);
`tests/over_iipir.rs::deleted_value_readable_before_its_deletion_over_iipir`
(the same claim over the IIPIR, where a query at `cur` decodes a real `⊥`
rather than an agreed sentinel) and `bottom_before_insert_value_after`
(the mirror image: `⊥` before an insert, the inserted value at and
after).

[`ArchiveIndex::suffix`]: ../crates/rrpir-timetravel/src/index.rs
[`ArchiveIndex::change_versions`]: ../crates/rrpir-timetravel/src/index.rs
[`ArchiveIndex::prune_before`]: ../crates/rrpir-timetravel/src/index.rs
[`VersionArchive::prune_before`]: ../crates/rrpir-timetravel/src/archive.rs
[`VersionArchive::since`]: ../crates/rrpir-timetravel/src/archive.rs
[`TimeTravelClient::finish_as_of`]: ../crates/rrpir-timetravel/src/client.rs
[`TimeTravelClient::history`]: ../crates/rrpir-timetravel/src/client.rs
[`TimeTravelClient::reach`]: ../crates/rrpir-timetravel/src/client.rs
[`TimeTravelClient::prune_before`]: ../crates/rrpir-timetravel/src/client.rs
[`TimeTravelClient::join`]: ../crates/rrpir-timetravel/src/client.rs
