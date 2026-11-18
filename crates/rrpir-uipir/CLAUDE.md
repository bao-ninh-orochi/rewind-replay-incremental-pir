# CLAUDE.md — rrpir-uipir

Purpose: the updatable index PIR layer (§3.2, §4) — transcripts + codec,
`DBMutation`, the staleness map `F`, `StalenessUpdate`, `Rewind` (Lemma 4.1),
`Replay` (Lemma 4.3), `Server`/`Client`, pin moves and policies (§8.2), row
growth hooks (Remark 5.3), and the `IndexReader` trait `rrpir-timetravel` is
generic over (Theorem 6.1). Built entirely on `rrpir-lwe`'s public API.

Status: implemented.

## File map

```
src/
  error.rs      UipirError (Display + Error, From<rrpir_lwe::LweError>)
  batch.rs      Update { index, value } -- the UIPIR mutation space
  transcript.rs Transcript (canonical, no public constructor), TranscriptBounds,
                entry_bits (Proposition 4.6's L), NetChangeTracker (pub(crate),
                DBMutation's net-change rule)
  codec.rs      the wire codec (docs/transcript-format.md): encode, decode(bounds)
  staleness.rs  Staleness (F): one HashMap<record, Vec<(cell, i32)>> (sorted by
                cell) per residue class (record mod l), support (|supp F|),
                apply/apply_observed(&Transcript, &bounds) (atomic), record(i),
                records(), records_with_residue(l, r), settle(&[CellId]) ->
                Vec<CellDelta>, to_cell_deltas(), clear(); CellId, Transition
  guard.rs      StorageGuard (cap on |supp F|, low-water mark), GuardCounts;
                enforced at the end of Client::apply_transcript (opt-in)
  settle.rs     SettleRule { theta, touch: TouchModel::{Full, Restricted} },
                FinishCounts, Finished, SettleTracker (pub(crate)): BE(theta)
                in the stale-until-settled model: an arrival-ordered queue +
                touch counter per group; a cell stays tracked through
                cancellation of its F entry, a due cell is settled (F nonzero)
                or retired for free (F zero)
  rewind.rs     rewind, rewind_restricted (both return the multiply-add count)
  replay.rs     replay
  server.rs     Server<S> (params, db, version, pins, optional hint service),
                ServerAnswer, SetupPublic<S>, GrowthEvent
  client.rs     Client<S> (params, matrix, hint, pin: Option<u32>, version,
                staleness, prepared queue, hint epoch, optional settle rule),
                settle_cells, move_pin_by_*, finish/finish_counted,
                read_current_lazy(_counted), HintEpoch, Pending (opaque:
                query() + index() only)
  policy.rs     PinPolicy, PolicyEvent, PublicStaleness, Decision; Never,
                BreakEven, EveryBatch, BeforeEachQuery, Periodic; OpCounts
  reader.rs     trait IndexReader (+ impl for Client<S>) -- rrpir-timetravel's
                generic surface (Theorem 6.1)
  lib.rs        crate docs (= README.md via include_str!) + re-exports
```

## Invariants to keep

- **The hint changes only through a settle or a pin move.** No method other
  than `Client::settle_cells` (also reached from `finish_counted`),
  `move_pin_by_patch` (= settle everything) and `move_pin_by_download`
  writes `Client`'s `hint` field (`enforce_storage_guard`, which
  `apply_transcript` calls only when an opt-in `StorageGuard` is set, goes
  through `settle_cells`' code); `apply_transcript` otherwise only touches
  `staleness`, `version` and the rule's bookkeeping. The invariant is `hint
  = A·(D_now − F)`, tested bit-exactly after random interleavings of
  batches, queries, partial and whole settles. This is the property the
  whole construction exists to provide.
- **`pin()` is an `Option`.** After a settle of a proper subset of `F` the
  hint is `A·D̄` for a `D̄` that is no version of the database: `pin()` is
  `None`, `batches_since_pin` counts from the last whole-state event (an
  `anchor` version), and `read_at_pin_rewound`/`finish_rewound` return
  `NoSingleVersionPin` (the server cannot know the client's per-cell `F`).
  `Server::answer_rewound` keeps its `pin: u32` argument; a partially
  settled client has none to give it.
- **A settle repairs everything tied to the old hint.** Queued prepared
  pairs are repaired (`repair_prepared`, `sA[row]` read directly), the
  epoch generation is bumped (in-flight prepared `Pending`s are rejected,
  fresh ones survive), and `finish_counted` additionally repairs the pair
  in hand (`repair_prepared_state`) and re-stamps it.
- **Rule state is client-local and never reaches a policy.** The per-cell
  rule's counters (`SettleTracker`) depend on queried indices in the
  restricted model; `public_staleness()` is unaffected by them.
- **`BE(θ)` counts in the stale-until-settled model.** A cell's count starts
  at its first change after its last settle or retirement and is *never*
  reset by its `F` entry cancelling to zero or re-entering (restarting there
  makes the cost unbounded against the offline optimum: test
  `cancellation.rs`). Touches count whether or not the entry is zero; rent is
  paid only for cells in `F`; a due cell is settled if nonzero, else
  *retired* for free (`FinishCounts::retired_cells`, no hint write, no epoch
  bump). `SettleTracker::observe(Left)` is therefore a no-op; only `forget`
  (settle/retire/pin move) ends a count. Tracker memory is `O(cells changed
  since their last settle/retirement)`, cancelled cells included. The storage
  guard reuses the tracker (`θ = ∞`, same order) and retires the cancelled
  cells it meets.
- **`Staleness` is indexed by `record mod l`** (`with_residue_classes`,
  which every `Client` uses) so `rewind_restricted` costs `O(|F ∩ cols(i)|)`;
  a `Staleness::new()` (one class) behaves identically, only slower.
- **A `Pending` is bound to the hint epoch it was issued under.**
  `Client` carries a `HintEpoch` (matrix seed + monotone `generation`),
  bumped by `settle_cells` (when it settled something),
  `move_pin_by_patch`/`move_pin_by_download` and continued by
  `Client::replace` (a whole-deployment replacement, e.g. `rrpir-iipir`'s
  rebuild resize); `grow_rows` and `apply_transcript` never touch it, as
  they never touch the hint. `check_pending` runs first in every finishing
  path (`read_at_pin`, `finish`, `finish_rewound`): a `Fresh` secret needs
  only the seed to match (its `Recover` reads the live hint, which a
  same-seed pin move keeps consistent with the answer's version), a
  `Prepared` one the whole epoch (its cached `c = s·H` is tied to one hint).
  Any new operation that rewrites `hint` or `params` must bump the epoch
  (or replace the client through `replace`) -- otherwise an in-flight query
  decodes a wrong record without an error whenever the lengths agree.
  Pure row growth is safe without a bump: the hint is unchanged and the
  old query's length no longer matches `ρ`, which `rewind_restricted`
  rejects (test: `row_growth_keeps_the_epoch_and_length_checks_reject_old_queries`).
  The server-rewound path has no client `Rewind` and hence no length check,
  and does not need one: it still decodes exactly across a growth (test:
  `server_rewound_answer_still_decodes_across_row_growth`).
- **`F = D_k − D_{t̄}` over `Z`, checked `i32`, never reduced mod `p`**
  (Remark 4.2). `Staleness::apply` validates every resulting sum stays in
  `(−p,p)` before writing any of them (atomic), and `support()` (the
  public `|supp F|`) is maintained incrementally, never recomputed.
- **Transcripts name records and cells `(j, κ, γ)`, never matrix positions**
  (layout-independent across `rrpir-iipir`'s resizes and `rrpir-lwe`'s
  `grow_rows`). Canonical order: sorted strictly by `(record, cell)`, one
  entry per pair, every `γ` nonzero and in `(−p, p)` — enforced by
  `Transcript::validate` and, independently, by construction in
  `NetChangeTracker` (server) and `codec::decode` (wire).
  `Transcript` has **no public constructor**; a value can only be built
  in-crate (`Server::apply_batch`) or via `codec::decode`.
- **`Rewind`'s signature takes no client secret** (`rewind`/
  `rewind_restricted` take the public `qu: &[u32]`, never a `QueryState`),
  so `Server::answer_rewound` can run it without any secret in scope.
  **The restricted variant's count never reaches a `PinPolicy`** — only
  `Staleness::support()` (public, index-independent) does, via
  `PublicStaleness`.
- **Trust boundary (ONR-005).** `Server::apply_batch` validates every
  operation in a batch (index, value width, cell range) before writing any
  of it. `Client::apply_transcript` requires `t.version() == version()+1`
  and delegates entry validation to `Staleness::apply`. `Client::finish`/
  `read_at_pin`/`finish_rewound`/`read_at_pin_rewound` check a
  `ServerAnswer`'s version, length and `rewound_to` before it ever reaches `rewind`/`recover` (both `ServerAnswer`'s
  fields are public, so a caller can hand in a mismatched one — this check
  is what turns that into a typed error instead of an out-of-bounds
  panic inside `rewind`). `codec::decode` checks every field as it parses
  (magic, canonical varints, record/cell/delta ranges, trailing bytes).
  Malformed input is always a typed `UipirError`, never a panic or partial
  state.
- **Where an answer was rewound is part of the answer.**
  `ServerAnswer::rewound_to` is `None` from `Server::answer` and
  `Some(pin)` from `Server::answer_rewound`. `finish`/`read_at_pin` require
  `None`, `finish_rewound`/`read_at_pin_rewound` require `Some(client pin)`
  (checked *after* the version/length checks), else
  `RewindPlacementMismatch`. Never add a finishing path that does not check
  it: a double or missing `Rewind` decodes a wrong record silently (audit C1
  5(b)). `IndexReader` has both `read_at_pin` and `read_at_pin_rewound` for
  the same reason.
- **Growth (Remark 5.3) takes the new total row count, never a delta**
  (`Server::grow_rows`, `Client::grow_rows`, `GrowthEvent.rows`). A queued
  `PreparedQuery`'s `b0`/`error` are sized to the old row count and
  `rrpir-lwe` exposes no way to extend them, so `Client::grow_rows`
  discards the prepared queue (same cost as a pin move by download,
  and only for queries not yet drawn).
- `Theorem 5.1` depends on `rrpir-iipir` reaching this crate only through
  its public API — never widen the surface it needs informally.
- No `unsafe`; measured code stays single-threaded, non-SIMD; every
  fallible entry point returns `Result<_, UipirError>`, never panics on
  caller input (the few internal `expect`/`debug_assert` calls are
  documented as internal-invariant checks, not caller-input boundaries).
