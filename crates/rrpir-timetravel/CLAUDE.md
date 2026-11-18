# CLAUDE.md — rrpir-timetravel

Purpose: the time-travel layer (§6) — server `VersionArchive` (retention),
client `ArchiveIndex` (running sums `P_{j,κ}(t)`, Eq. (4)), and
`TimeTravelClient` (as-of query, history, retention, joining, moved
pins), generic over the small `IndexReader` trait so Theorem 6.1 applies
uniformly to §4's construction and to `rrpir-iipir` (§5) over it.

Status: implemented, against both `IndexReader`s this repo
has: `rrpir-uipir::Client<S>` (§4) and `rrpir-iipir::IncClient<S>` (§5).
`tests/over_iipir.rs` exercises the latter — `⊥` decoding at every
version, and a resize or an append-rows growth mid-window — through the
exact same `TimeTravelClient` code as §4, never a special case.

## File map

```
src/
  error.rs   TtError (Display + Error, From<rrpir_uipir::UipirError>)
  archive.rs VersionArchive -- server-side transcript log: push, retention
             floor (prune_before), since (bounds a joining client's
             download), encoded_bytes
  index.rs   ArchiveIndex -- client-side running sums P_{j,κ}(t): ingest
             (StalenessUpdate's archive-side twin), suffix (Eq. (4)),
             change_versions, prune_before, points/memory_bytes
  client.rs  TimeTravelClient<C: IndexReader> -- new, join, apply_transcript,
             finish_current, finish_as_of, history (+ _rewound twins for
             server-rewound answers), prune_before, reach;
             for C: IndexClient also query, prepare, move_pin_by_*,
             apply_layout_event
  lib.rs     crate docs (= README.md via include_str!) + re-exports
```

## Invariants to keep

- **`TimeTravelClient<C: IndexReader>` must stay generic over the reader
  trait** — never special-cased to one concrete index type. This is what
  makes Theorem 6.1 apply to both §4 and §5; every method in `client.rs`
  is written only against `IndexReader`'s surface (`version`, `pin`,
  `staleness`, `plaintext_bits`, `record_cells`, `num_records`,
  `apply_transcript`, `read_at_pin`, `decode`) plus, for the mutating
  methods, `IndexClient`'s — never against
  `rrpir_uipir::Client` directly.
- **As-of Replay uses the client's live `F` plus one archive lookup**
  (`F_{t̄→t}[i] = F_{t̄→k}[i] − (P(k) − P(t))`, a form of the paper's
  Eq. (4) derived in `client.rs`'s module docs), never a stored `P(t̄)`.
  This is what makes retention independent of the pin:
  `ArchiveIndex::suffix(record, t)` only ever requires `base() <= t <=
  latest()`, with no constraint relating `t` to the pin `t̄` at all.
- **A settle (any subset) changes no as-of value.** `D_t[i] = D̄[i] + F[i] −
  F_{t→k}[i]`: `D̄` is whatever the hint describes (no single version after a
  partial settle, `IndexReader::pin()` is `None`), `F` is the live staleness
  the settle shrinks in step with `D̄`, and the archive is not touched by
  settles. The numeric pin is never read here (tests:
  `tests/partial_settle.rs`, over the plain and incremental constructions,
  at every version of the window).
- **`index.latest() == inner.version()` always**, outside the one method
  that changes either (`TimeTravelClient::apply_transcript`). Both
  `TimeTravelClient::new` and `::join` establish this at construction, and
  no path changes `inner`'s version or the index's `latest` any other way:
  **there is no `inner_mut()`**. `inner()` is read-only, and the
  operations a caller needs on the wrapped client are `TimeTravelClient`'s
  own methods (`query`, `prepare`, `settle_cells`, `move_pin_by_patch`,
  `move_pin_by_download`, `apply_layout_event`), each backed by the
  `rrpir_uipir::IndexClient` trait, whose contract is that none of them
  changes `version()`. Handing out `&mut C` is what let a caller call the
  inner `apply_transcript` and read silently wrong as-of values until the
  next transcript (audit C1 5(c)); do not reintroduce it. As defence in
  depth against a third-party `IndexClient` that breaks its contract,
  `apply_transcript`, `finish_*`, `history`, `replay_to` and the pin/layout
  methods check `index.latest() == inner.version()` and return
  `TtError::Desynchronized` rather than assuming it (test:
  `a_version_advance_behind_the_index_is_reported_by_every_method`), and
  `reach()` reports the index's range, not `inner`'s version.
  **`apply_transcript` is two-phase and never `.expect`s.** `inner` bounds
  a running sum relative to its *pin* (`Staleness::apply`), the index
  relative to the archive *base*, and the two differ after a pin move, so
  a canonical transcript can pass one and fail the other. It therefore runs
  `ArchiveIndex::prepare` (pure validation), then `inner.apply_transcript`
  (atomic), then `ArchiveIndex::commit`; whichever side rejects, neither
  has changed (test: `tests/validation.rs`,
  `malformed_transcript_after_a_pin_move_is_a_typed_error_and_changes_nothing`).
  Any new method that must advance both sides has to follow the same
  order.
- **An IIPIR resize or growth never advances `inner.version()`.**
  `rrpir_iipir::IncClient::apply` on a `StreamItem::Resize`/`Grow` changes
  only the inner client's layout (and, for a resize, its hint and pin),
  never its tracked version — only the batch's own `StreamItem::Batch`
  does that — which is exactly why the two go through
  `TimeTravelClient::apply_layout_event` (an `rrpir_iipir::LayoutEvent`, from
  `StreamItem::into_layout_event`) rather than through `apply_transcript`
  (see the invariant above): routing a `Resize`/`Grow` through `apply_transcript` instead
  would trip the `Desynchronized` check on the *next* real transcript, not
  fail cleanly at the resize itself. A resize is the §6.3 "moved pin" case
  (`docs/time-travel.md`): the archive index needs no special handling for
  it at all, since it names records, not positions, and a resize changes
  no record's value (tests: `tests/over_iipir.rs::resize_inside_window`,
  `growth_inside_window`).
- **`ArchiveIndex::prune_before` never rebases a stored value, only drops
  points strictly before the new floor.** The single collapsed point left
  at `floor` keeps exactly the numeric value the last surviving point
  held, so any `suffix` computed entirely after the new floor is
  bit-for-bit unaffected by pruning (test:
  `prune_before_preserves_suffixes_after_the_new_floor`).
- **Running sums cannot leave `(−p,p)` for an honest transcript
  history** — see `index.rs`'s module docs for the argument (`P(t)`
  telescopes exactly to `D_t[κ] − D_base[κ]`, always in `(−p,p)`,
  however many versions or oscillations separate `base` and `t`).
  [`ArchiveIndex::ingest`] enforces exactly that bound — the same one
  `rrpir_uipir::Staleness::apply` enforces on `F` — not merely `i32`
  overflow: two individually canonical transcripts can still combine
  into a running sum that leaves `(−p,p)` while staying well within
  `i32` (test:
  `ingest_rejects_a_running_sum_outside_the_plaintext_range_even_within_i32`).
  Every accumulation is `checked_*` with a typed
  `TtError::RunningSumOutOfRange`, because
  [`TimeTravelClient::join`] accepts an archive slice directly from the
  caller: untrusted input this crate did not itself produce (ONR-005).
- **`join` validates independently of `inner`.** It builds
  `TranscriptBounds` from `inner`'s own declared shape
  (`num_records`/`record_cells`/`plaintext_bits`, read fresh on every
  call, never cached — `num_records` in particular can grow via row
  growth), and ingests each transcript through `ArchiveIndex::ingest`'s
  own validation. It never asks `inner` to decode anything to check the
  archive — a newly joining client cannot yet trust that.
- **Server-rewound answers have their own finishing methods.**
  `finish_current`/`finish_as_of`/`history` take a plain answer the client
  rewinds (`IndexReader::read_at_pin`); `finish_current_rewound`/
  `finish_as_of_rewound`/`history_rewound` take one the server already
  rewound (`IndexReader::read_at_pin_rewound`, `Recover` only). Both halves
  share `value_at` for the bounded `Replay`; `ServerAnswer::rewound_to` makes
  using the wrong one a typed error (tests: `tests/server_rewind.rs`).
- **The target version `t` is a parameter only of `finish_as_of`** (and,
  through it, `finish_current`/`history`) — never of `query`/`read_at_pin`,
  which run to completion before `t` is ever named (test:
  `query_independent_of_target_version`).
- **`tests/theorem_6_1.rs`'s workload must stay non-vacuous.** It changes
  every record on every round precisely so that most `(record, t)` pairs
  checked have `D_t[i] != D_cur[i]` — a sign error in `combine` (`F[i] -
  suffix(i,t)`) is invisible whenever the two happen to be equal, since
  `suffix` is `0` exactly there. Each test asserts the "differs from
  cur" fraction directly (`assert_non_vacuous`); do not weaken the
  workload back to a sparse one without keeping that assertion honest —
  confirmed by re-running a local `combine` sign flip (`checked_sub` →
  `checked_add`) and seeing all three tests fail immediately.
  `tests/over_iipir.rs::theorem_6_1_over_iipir_every_version` carries the
  same idea over the IIPIR, plus two *directional* non-vacuity counters a
  fraction alone cannot see: some checked `(slot, t)` pairs must be `⊥` at
  `t` but live at `cur`, and some the reverse — guaranteed deterministically
  by two reserved slots with a one-shot die/born transition each, not left
  to chance (a generic allocating `Insert` can resurrect any freed slot
  given enough rounds, which is what a first draft without the reservation
  found the hard way).
- No `unsafe`; no panics on caller input (typed `TtError`); measured code
  stays single-threaded, non-SIMD.
