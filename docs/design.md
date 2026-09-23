# Design

Architecture notes that span or sit above a single crate. This file starts
with `rrpir-uipir` (S2): the data flow of one batch and one query, where
`Rewind` runs, and the trust boundaries the crate enforces. Later steps
(`rrpir-iipir`, `rrpir-timetravel`, `rrpir-keyword`) append their own
sections.

## Data flow: one batch

```
application            Server                         Client
    |                     |                              |
    |--- Update batch --->|                              |
    |                     | validate every op            |
    |                     | (index, value width, cells)  |
    |                     |    -- all-or-nothing --       |
    |                     | apply in order (D changes)    |
    |                     | build canonical Transcript    |
    |                     |------------ trans ----------->|
    |                     | fold trans into every         | validate trans
    |                     | tracked pin's Staleness        | (Transcript::validate)
    |                     | (Server::apply_batch)          | fold into F
    |                     | patch the hint service, if any | (Staleness::apply)
    |                     |                                | version += 1
```

`Server::apply_batch` is `DBMutation` (paper §4): a first pass over the
batch validates every operation before a second pass writes any of them
(atomicity — ONR-005), using a `NetChangeTracker` that telescopes repeated
writes to one cell into their net change. The resulting `Transcript` is the
single source of truth every consumer — tracked pins, the optional hint
service, and (over the wire, via `codec::encode`/`decode`) every client —
folds in identically.

## Data flow: one query

```
Client                          Server                    Client
  |                                |                          |
  | Query(i): sample s,e; qu=sA+e+Δ·u_row(i)                  |
  |------------------- qu ------------------------------------|
  |                                | ans' = qu·D (current)     |
  |<--------------- ServerAnswer(ans', version) ---------------|
  | Rewind(qu, F, ans') = ans' - qu·F = qu·D_t̄  (client-side)  |
  | Recover(hint, st, ans) = v = D_t̄[i]                        |
  | Replay(i, v, F) = v + F[i] mod p = D_cur[i]                |
```

`Query` reads only the deployment's public params and matrix — never the
database, the staleness, the hint, or the pin (`tests/independence.rs`).
Everything that makes the answer correct as of *now* happens after the
answer comes back, entirely client-side by default.

## Where `Rewind` runs

`Rewind` needs `qu` (public), `F` (client-held), and the answer — no client
secret — so either side can run it (§4.5):

- **Client-side (default).** `Client::finish`/`read_at_pin` call
  `rewind::rewind_restricted`, limited to `cols(i)` (the only columns
  `Recover` reads). The server keeps no per-client state and learns
  nothing beyond the query and its timing.
- **Server-side (opt-in).** A client calls `Server::track_pin(pin)` once
  (only legal at the moment `pin` is the server's current version) and
  from then on sends its pin with the query; `Server::answer_rewound` runs
  the *full* `rewind::rewind` (it does not know which record the client
  will decode) using the `Staleness` it has tracked for that pin since.
  This moves the multiply-adds to the server but the server now learns —
  and stores — the pin. `Client::finish_rewound` then only needs
  `Recover`+`Replay`. Both paths are proved to agree
  (`tests/placement.rs::server_side_rewind_equals_client_side`), and the
  plain query path structurally never carries the pin
  (`pin_leaks_only_via_server_side`).

## The hint never changes

Every method in `Client` except the two pin-move methods
(`move_pin_by_patch`, `move_pin_by_download`) leaves `hint` untouched.
`apply_transcript` (`StalenessUpdate`) only ever writes `staleness` and
`version`. This is checkable structurally (grep the one crate for
assignments to the `hint` field) and is exactly what §4 buys over prior
work's patch-every-batch schemes: the hint — and any FrodoPIR-style
precomputed query pair derived from it — survives arbitrarily many batches
with no maintenance beyond folding transcripts into `F`.

## Trust boundaries (ONR-005)

| Boundary | Enforced in | Failure mode without it |
|---|---|---|
| A batch from an application | `Server::apply_batch` (validate-then-apply, atomic) | An out-of-range index or cell value could corrupt `D` or panic mid-batch |
| A transcript over the wire | `codec::decode` (magic, canonical varints, range checks, trailing bytes) | A malformed byte stream could desync a client's `F` from reality |
| A transcript handed in directly | `Transcript::validate` (same rules as `decode`, stated once) | A hand-built `Transcript` bypassing the wire could violate canonicity |
| A transcript applied out of order | `Client::apply_transcript`'s version check | `F` could silently skip a batch |
| A `ServerAnswer` | `Client::finish`/`read_at_pin`/`finish_rewound` check version and length before `rewind`/`recover` run | `rewind` indexing into a wrong-length answer would panic instead of erroring |
| A query's length at the server | delegated to `rrpir_lwe::answer`'s own check | — |
| Growth to fewer rows | `Server`/`Client::grow_rows` reject a shrink | `rrpir_lwe::Layout`'s row/col formulas would silently address the wrong cells |

Every violation above surfaces as a typed `UipirError`; none of them can
panic or leave a partially applied batch or transcript in place.

## rrpir-iipir (§5): the mutation stream and resizing

`rrpir-iipir` wraps a `rrpir-uipir` `Server`/`Client` pair with slots, `⊥`, and
resizing (paper §3.2/§5), reaching the inner pair only through its public API
(Theorem 5.1). It never sees `D` or a transcript's bytes directly — every
IIPIR batch is a dry run over slot occupancy, translated into an ordinary
UIPIR batch and handed to the unchanged `Server::apply_batch`.

### Data flow: one incremental batch

```
application                 IncServer                          IncClient
    |                          |                                    |
    |---- IncOp batch -------->|                                    |
    |                          | dry run, in order, over a cloned   |
    |                          | overlay of free/frontier:          |
    |                          |  Insert    -> smallest free slot   |
    |                          |  InsertAt  -> must be < start      |
    |                          |              capacity and free     |
    |                          |  Update    -> must be occupied     |
    |                          |  Delete    -> must be occupied     |
    |                          |    -- all-or-nothing, no resize --  |
    |                          |    -- or real state touched yet -- |
    |                          | R = final frontier                 |
    |                          | R > capacity? resize (Prop 5.2 /   |
    |                          |   Remark 5.3, below) --------------|--> Resize{version,public}
    |                          |                                    |    or Grow(event)
    |                          | translate: Insert*/Update ->       |
    |                          |   Update{slot,value}; Delete ->    |
    |                          |   Update{slot,0^w}                 |
    |                          | apply through the inner            |
    |                          | (unchanged) Server::apply_batch    |
    |                          |------------- Batch(trans) -------->| apply_transcript
    |                          | commit occupancy (free set) for    |
    |                          | real, only now                     |
```

The dry run computes both the batch's validity *and* the capacity `R` it
needs in one pass: `frontier` starts at the batch's starting capacity and
only grows when an `Insert` finds the free overlay empty, so its final value
already *is* `R` (Proposition 5.2) — no separate "largest slot touched"
bookkeeping. Nothing in `IncServer` changes — not even the free set — until
every op, and any resize, has succeeded; an invalid batch (or a resize the
noise budget can't support) leaves capacity, occupancy, and the inner
server's version exactly as they were.

### A resize is a scheduled pin move

Proposition 5.2's resize and Remark 5.3's growth each produce one
`StreamItem` — `Resize { version, public }` or `Grow(event)` — *before* the
triggering batch's own `Batch(trans)` item. Paper §6.3 identifies a resize as
"a scheduled move for every client": `IncClient::apply` on `Resize` does not
patch or download a hint into the client's existing state, it rebuilds the
inner `Client` from scratch via `Client::new(public, version)`, exactly as a
brand-new client at that version would. Every client that has faithfully
applied every earlier `StreamItem` ends up in *identical* state after a
resize, regardless of what its `F` held the instant before — there is no
per-client migration logic to get right. `Grow` is gentler still: `Client::grow_rows`
touches only the layout, leaving the hint, the pin, and `F` untouched
(Remark 5.3), because appending all-zero rows to `D` leaves `A·D` unchanged.

### The noise budget bounds unbounded resizing

`Setup`'s correctness depends on a noise-tail bound that gets harder to meet
as the row count grows (more rows sum more noise into each decode), for a
`plaintext_bits` fixed once at the start of a deployment's life — fixed
because changing it would change the cell decomposition `w` and break
transcripts that name cells by index. So a deployment cannot, in general,
resize forever at a fixed `plaintext_bits`: `IncServer` accepts an optional
budget `κ` at `setup` and re-checks the *same* `plaintext_bits` against the
*new* geometry (`rrpir_lwe::meets_budget`) on every `Rebuild`/`AppendRows`,
rejecting with `CapacityExceedsParameters` rather than silently building a
deployment whose correctness probability no longer meets its target. This is
a documented limit a deployment is provisioned against (pick `plaintext_bits`
for the largest row count ever expected — `rrpir_lwe::index_pir_params`/
`ResizeMode::AppendRows`'s `max_rows`), not a bug the code should paper over.

### Trust boundaries (ONR-005), IIPIR-specific

| Boundary | Enforced in | Failure mode without it |
|---|---|---|
| An `IncOp` batch from an application | `IncServer::apply`'s dry run (validate-in-order-then-apply, atomic) | Writing past capacity, double-allocating a slot, or reviving `⊥` as live data |
| A resize whose noise budget is unmet | `check_budget` before any resize mutates `self` | A deployment could silently decode incorrectly more often than its target `κ` allows |
| `ResizeMode::AppendRows` past `max_rows` | `append_rows`'s row-count check | Growing past the row count `plaintext_bits` was chosen for |
| A `StreamItem::Resize` at the wrong version | `IncClient::apply`'s version check | A client could adopt a `SetupPublic` describing a different database state than the one its `F` is relative to |

Every violation above surfaces as a typed `IipirError`; the inner UIPIR's own
boundaries (table above) still apply unchanged to every translated batch and
transcript.

## rrpir-timetravel (§6): time travel over either index PIR

`rrpir-timetravel` sits *above* `rrpir-uipir`/`rrpir-iipir` rather than
beside them: `TimeTravelClient<C: IndexReader>`'s own `src/` never
imports `rrpir-iipir` at all (only as a dev-dependency, for its tests) —
whatever `C` implements `IndexReader`, `finish_as_of`/`history`/`join`
work unchanged (Theorem 6.1). Server-side there is no wrapper either: a
`VersionArchive` just collects whichever `Transcript`s
`Server::apply_batch`/`IncServer::apply`'s `StreamItem::Batch` already
produced.

Running the time-travel layer over `rrpir-iipir::IncClient` interacts
with resizing in one way worth stating precisely: `IncClient::apply` on a
`StreamItem::Resize`/`Grow` changes the inner client's layout (and, for a
resize, its hint and pin) but never advances its tracked `version()` —
only the batch's own `StreamItem::Batch` does that — so a caller folds a
`Resize`/`Grow` in via `inner_mut()` directly and reserves
`TimeTravelClient::apply_transcript` for the `Batch` item alone. This is
exactly the "resize is a scheduled pin move" fact from the section above
(§6.3): the archive index needs no code aware that a resize happened,
since it names records rather than positions, and a resize changes no
record's value.

See `docs/time-travel.md` for the archive, the as-of identity, and
Theorem 6.1 in full; see `tests/over_iipir.rs` for the concrete
resize/growth-mid-window tests.
