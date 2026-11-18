# CLAUDE.md — rrpir-iipir

Purpose: the incremental index PIR layer (§5) — slots, the all-zero `⊥` value,
valid batches applied in order, smallest-free-slot allocation, resize by
doubling (Prop 5.2), and growth without a new hint (Rem 5.3). Reaches
`rrpir-uipir` **only** through its public API (Theorem 5.1).

Status: implemented.

## File map

```
src/
  error.rs   IipirError (Display + Error, From<UipirError>, From<LweError>)
  op.rs      IncOp { Insert{value}, InsertAt{slot,value}, Update{slot,value}, Delete{slot} }
  server.rs  ResizeMode, StreamItem<S> (Resize/Grow/Batch), LayoutEvent<S>
             (Resize/Grow: the non-batch items), MutationOutcome<S>,
             IncServer<S> (inner: rrpir_uipir::Server<S>, free: BTreeSet<u32>,
             mode, budget) -- setup, apply (dry run + resize + translate +
             apply), answer, track_pin/untrack_pin/answer_rewound (forward;
             a Rebuild drops tracked pins), capacity/live/version/params, rebuild/append_rows
             (private), least_doubling, check_budget (free functions)
  client.rs  IncClient<S> (inner: rrpir_uipir::Client<S>) -- new, apply
             (StreamItem), apply_layout (LayoutEvent), query, finish (decodes
             bottom), inner/inner_mut; impl IndexReader (Record =
             Option<Vec<u32>>) and IndexClient
  lib.rs     crate docs (= README.md via include_str!) + re-exports;
             is_all_zero/decode_bottom (pub(crate), shared by server+client)
```

## Invariants to keep

- **Reach `rrpir-uipir` only through its public API.** This is what makes
  Theorem 5.1 hold structurally rather than by convention — never import
  anything `pub(crate)` from `rrpir_uipir`, and never reach past `IncServer`'s
  `inner: Server<S>`/`IncClient`'s `inner: Client<S>` from outside this crate
  (both are private fields; `inner()`/`inner_mut()` are the only doors, and
  they hand back `rrpir_uipir` types, not internals). `inner_mut()` is for
  direct drivers only: `rrpir-timetravel` takes ownership of the client and
  reaches it through `IndexClient` (which `IncClient` implements, with
  `LayoutEvent<S>` for resize/growth), never through `&mut`.
- **No stored capacity or record width.** `IncServer::capacity()` always
  reads `inner.params().layout().num_records()`, `record_cells()` always reads
  `inner.params().layout().record_cells()`. Both resize modes can change the
  inner layout in ways this crate does not otherwise track (`Rebuild`'s new
  capacity is exactly `N̂'`; `AppendRows`'s is `rows·ℓ`, which can exceed `N̂'`
  by rounding) — a cached copy would drift.
- **`free: BTreeSet<u32>` is always `< capacity()`.** `IncServer::apply`'s dry
  run never mutates `self.free` directly — it clones it into an overlay, plus
  a `frontier` counter for the unbounded run `N̂, N̂+1, …`, and only commits the
  overlay's *effects* (not the overlay itself) to `self.free` once the whole
  batch — including any resize — has succeeded. An error must leave `self`
  completely untouched (ONR-005); every early `return Err(...)` in `apply`
  before the commit loop upholds this by construction.
- **`frontier` at the end of the dry run *is* `R`** (Proposition 5.2's
  required capacity): don't reintroduce separate "max assigned slot"
  bookkeeping — it would be redundant and could drift from `frontier`.
- **`InsertAt`'s bound is the batch's *starting* capacity, never a
  same-batch resize's.** Checked as `slot >= capacity` (captured once, before
  the loop), not against `frontier`.
- **Resizing keeps every existing slot's index and value** (Prop 5.2): a
  `Rebuild`'s new records are read from `inner.db().cells()[..old_capacity*w]`
  (the flat-window identity — see `rrpir_lwe::layout`'s module docs for why
  this slice *is* the record-major array for every layout, both schemes), not
  reconstructed record-by-record.
- **The post-dry-run `apply_batch`/`grow_rows` call cannot fail** — every
  assigned slot is `<` the (possibly resized) capacity and every value was
  already shape-checked, so it is `.expect(...)`'d, matching
  `rrpir-uipir::Server::apply_batch`'s own house style for such calls. If a
  future change to the dry run's validation ever makes this reachable, that
  is a bug in the dry run, not something to silently swallow.
- **`budget` is a per-deployment setting, checked at `setup` and at every
  resize/growth**, always against the *same* `plaintext_bits` (fixed at
  `setup`, never renegotiated) and the *new* geometry
  (`rrpir_lwe::meets_budget`). `None` exists only for toy-dimension tests.
- **Settles are in slot coordinates.** `IncClient::settle_cells`/
  `finish_lazy` forward to the inner UIPIR client, whose records are slots;
  a partially settled client has no single-version pin (`pin()` is `None`),
  and a resize (below) replaces it outright.
- **A resize is a scheduled pin move (paper §6.3), not a patch.**
  `IncClient::apply` on `StreamItem::Resize` calls `Client::replace` (the
  state `Client::new` builds, but the inner client's `HintEpoch` keeps
  counting), never `move_pin_by_patch`/`move_pin_by_download` — every client
  ends up at exactly the same fresh state regardless of what it held before.
  Never `self.inner = Client::new(..)`: a restarted epoch would let a query
  issued before the resize decode silently wrong when the new deployment has
  the same shape (test: `tests/in_flight_resize.rs`).
- No `unsafe`; measured code stays single-threaded, non-SIMD; every fallible
  entry point returns `Result<_, IipirError>`, never panics on caller input.
