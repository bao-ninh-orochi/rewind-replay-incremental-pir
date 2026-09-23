# CLAUDE.md — rrpir-timetravel

Purpose: the time-travel layer (§6) — server `VersionArchive` (retention),
client `ArchiveIndex` (running sums `P_{j,κ}(t)`, Eq. (4)), and
`TimeTravelClient` (as-of query, history, retention, joining, moved
pins), generic over the small `IndexReader` trait so Theorem 6.1 applies
uniformly to §4's construction and to `rrpir-iipir` (§5) over it.

Status: implemented (S4), against `rrpir-uipir`'s `Client<S>` only.
`rrpir-iipir`'s `IncClient<S>` is a dev-dependency of this crate but
unused so far — a follow-up adds the tests that exercise it, still
through `IndexReader` alone, once that crate implements the trait.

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
             finish_current, finish_as_of, history, prune_before, reach
  lib.rs     crate docs (= README.md via include_str!) + re-exports
```

## Invariants to keep

- **`TimeTravelClient<C: IndexReader>` must stay generic over the reader
  trait** — never special-cased to one concrete index type. This is what
  makes Theorem 6.1 apply to both §4 and §5; every method in `client.rs`
  is written only against `IndexReader`'s surface (`version`, `pin`,
  `staleness`, `plaintext_bits`, `record_cells`, `num_records`,
  `apply_transcript`, `read_at_pin`, `decode`) — never against
  `rrpir_uipir::Client` directly.
- **As-of Replay uses the client's live `F` plus one archive lookup**
  (`F_{t̄→t}[i] = F_{t̄→k}[i] − (P(k) − P(t))`, a form of the paper's
  Eq. (4) derived in `client.rs`'s module docs), never a stored `P(t̄)`.
  This is what makes retention independent of the pin:
  `ArchiveIndex::suffix(record, t)` only ever requires `base() <= t <=
  latest()`, with no constraint relating `t` to the pin `t̄` at all.
- **`index.latest() == inner.version()` always**, outside the one method
  that changes either (`TimeTravelClient::apply_transcript`). Both
  `TimeTravelClient::new` and `::join` establish this at construction, and
  no other method touches `inner`'s version or the index's `latest`. This
  is the invariant that lets `apply_transcript`'s second step
  (`index.ingest`) `.expect()` rather than propagate an error — see that
  method's doc comment for why the second call cannot fail once the
  first (`inner.apply_transcript`) has already succeeded.
- **`ArchiveIndex::prune_before` never rebases a stored value, only drops
  points strictly before the new floor.** The single collapsed point left
  at `floor` keeps exactly the numeric value the last surviving point
  held, so any `suffix` computed entirely after the new floor is
  bit-for-bit unaffected by pruning (test:
  `prune_before_preserves_suffixes_after_the_new_floor`).
- **Running sums cannot overflow for an honest transcript history** — see
  `index.rs`'s module docs for the argument (`P(t)` telescopes exactly to
  `D_t[κ] − D_base[κ]`, always in `(−p,p)`, however many versions or
  oscillations separate `base` and `t`) — but every accumulation is still
  `checked_*` with a typed `TtError::RunningSumOverflow`, because
  [`TimeTravelClient::join`] accepts an archive slice directly from the
  caller: untrusted input this crate did not itself produce (ONR-005).
- **`join` validates independently of `inner`.** It builds
  `TranscriptBounds` from `inner`'s own declared shape
  (`num_records`/`record_cells`/`plaintext_bits`, read fresh on every
  call, never cached — `num_records` in particular can grow via row
  growth), and ingests each transcript through `ArchiveIndex::ingest`'s
  own validation. It never asks `inner` to decode anything to check the
  archive — a newly joining client cannot yet trust that.
- **The target version `t` is a parameter only of `finish_as_of`** (and,
  through it, `finish_current`/`history`) — never of `query`/`read_at_pin`,
  which run to completion before `t` is ever named (test:
  `query_independent_of_target_version`).
- No `unsafe`; no panics on caller input (typed `TtError`); measured code
  stays single-threaded, non-SIMD.
