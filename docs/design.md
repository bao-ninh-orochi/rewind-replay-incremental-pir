# Design

Architecture notes that span or sit above a single crate. This file builds
up the stack one crate at a time: `rrpir-uipir` first (the data flow of one
batch and one query, where `Rewind` runs, and the trust boundaries the
crate enforces), then `rrpir-iipir`, `rrpir-timetravel`, and `rrpir-keyword`
each in their own section, and closes with two cross-cutting views: the
update stream every layer publishes, and what the server learns end to
end.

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
  `Recover`+`Replay` (and `Client::read_at_pin_rewound` / `IndexReader::read_at_pin_rewound`
  stop at `Recover`, for the time-travel layer). The answer carries
  `ServerAnswer::rewound_to`, and every finishing method requires the
  marker its placement implies (`UipirError::RewindPlacementMismatch`
  otherwise), so a server-rewound answer can never be rewound a second time
  or read as if it were at `cur`. Both paths are proved to agree
  (`tests/placement.rs::server_side_rewind_equals_client_side`), and the
  plain query path structurally never carries the pin
  (`pin_leaks_only_via_server_side`).

## The hint never changes

Every method in `Client` except the settle and pin-move methods
(`settle_cells`, `finish_counted` under a `SettleRule`, `move_pin_by_patch`,
`move_pin_by_download`) leaves `hint` untouched. The invariant they keep is
`hint = A·(D_now − F)`; settling a proper subset of `F` leaves a hint that is
no version of the database (`pin()` is `None`).
`apply_transcript` (`StalenessUpdate`) only ever writes `staleness`,
`version` and the settle rule's client-local bookkeeping. This is checkable structurally (grep the one crate for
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
| A `ServerAnswer` | `Client::finish`/`read_at_pin`/`finish_rewound`/`read_at_pin_rewound` check version, length and `rewound_to` before `rewind`/`recover` run | `rewind` indexing into a wrong-length answer would panic instead of erroring |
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

### Data flow: one as-of query

```
Client                          Server                    Client (local)
  |                                |                          |
  | Query(i): sample s,e; qu=sA+e+Δ·u_row(i)                  |
  |------------------- qu ------------------------------------|
  |                                | ans' = qu·D (current, k)  |
  |<--------------- ServerAnswer(ans', k) -----------------------|
  | Rewind(qu, F_t̄→k, ans') = qu·D_t̄  (steps 1-3: identical to |
  | Recover(hint, st, ans) = v = D_t̄[i]  an ordinary query)     |
  |                                                              |
  | finish_current: Replay(i, v, F_t̄→k)      = D_k[i]  (step 4, |
  | finish_as_of(t): F_t̄→t[i] = F_t̄→k[i] - suffix(i, t);        |  "now")
  |                  Replay(i, v, F_t̄→t)     = D_t[i]  (any t)  |
```

Steps 1-3 are byte-for-byte the ordinary query above; only step 4 differs,
and it runs entirely on the client, after the server has already answered
(`tests/independence.rs::query_independent_of_target_version` — the target
version cannot leak into `qu`, since it is not chosen until after `qu` was
sent). `finish_current` and `finish_as_of` both call the same
`rrpir_uipir::replay` on the same decoded `v`, just with a different delta;
`suffix(i, t)` is one lookup into the client's `ArchiveIndex`. See
`docs/time-travel.md` for the archive, Eq. (4), and the proof that this
equals `Replay(i, v, F_{t̄→t})` without ever storing a value specifically
for the pin.

Running the time-travel layer over `rrpir-iipir::IncClient` interacts
with resizing in one way worth stating precisely: `IncClient::apply` on a
`StreamItem::Resize`/`Grow` changes the inner client's layout (and, for a
resize, its hint and pin) but never advances its tracked `version()` —
only the batch's own `StreamItem::Batch` does that — so a caller folds a
`Resize`/`Grow` in via `apply_layout_event` and reserves
`TimeTravelClient::apply_transcript` for the `Batch` item alone. This is
exactly the "resize is a scheduled pin move" fact from the section above
(§6.3): the archive index needs no code aware that a resize happened,
since it names records rather than positions, and a resize changes no
record's value.

See `docs/time-travel.md` for the archive, the as-of identity, and
Theorem 6.1 in full; see `tests/over_iipir.rs` for the concrete
resize/growth-mid-window tests.

## rrpir-keyword (§7, §9): one keyword block, and the as-of keyword query

`rrpir-keyword` runs `d` independent `rrpir-timetravel` instances side by
side — one per KV-SCF segment, each a `TimeTravelClient<rrpir_uipir::Client<S>>`
over that segment's buckets as records — sharing one version counter and
one pin across all `d`. It never touches a segment's LWE internals
directly: every segment answers, mutates, and archives exactly as
`rrpir-uipir`/`rrpir-timetravel` already do. This crate adds the key→bucket
mapping, the live key-value map that is the sole source of truth for key
membership (the KV-SCF store itself holds only fingerprints and packed
values), and the whole-block choreography that keeps `d` version counters
in lockstep.

### Data flow: one keyword block

```
application              KeywordServer                      KeywordClient
    |                        |                                    |
    |--- KeywordOp batch --->|                                    |
    |                        | pass 1: validate every op against  |
    |                        | the live key-value map (liveness,  |
    |                        | value length) -- all-or-nothing     |
    |                        | pass 2: apply to the map and the    |
    |                        | KV-SCF store (insert/update/delete, |
    |                        | possibly relocating along a cuckoo  |
    |                        | path)                               |
    |                        | group touched buckets by segment;   |
    |                        | one whole-record Update per touched |
    |                        | bucket -> that segment's            |
    |                        | Server::apply_batch (every segment, |
    |                        | even with an empty Vec<Update>, so  |
    |                        | the d version counters never drift) |
    |                        |----- KeywordItem::Block ----------->| pre-check every segment's
    |                        |     { version, transcripts }        | expected next version, then
    |                        |                                      | apply(&item) per segment
    |                        | (TableFull on an insert: rebuild --  |  (Client::apply_transcript)
    |                        |  see below -- ships Rebuild instead) |
```

Every op's precondition (`Insert` iff the key is absent, `Update`/`Delete`
iff present) is checked in pass 1 against the live map, never against the
store's own `contain`/`get` — a fingerprint collision must never be
mistaken for "key present". `KeywordClient::apply`'s pre-check is a cheap,
read-only rejection of the common out-of-order/duplicate case; it does not
guarantee the deeper `apply_transcript` calls that follow will all succeed
(one can still fail, e.g. on a staleness/running-sum overflow), so a
failure there marks the client desynchronized rather than leaving it
half-advanced (`KeywordError::ClientDesynchronized`, `tests/desync.rs`).

**Rebuilds poison rather than guess.** When an insert overflows the table,
`KeywordServer` stages a full rebuild — at twice the buckets, re-hashing
every live key — entirely in local variables, retrying at the next
doubling on `TableFull` alone (`MAX_REBUILD_ATTEMPTS = 4`). Any other
failure, or exhausting every attempt, cannot be fixed by more doubling (the
noise budget only gets harder as the table grows), so the server commits
nothing and instead poisons itself (`KeywordError::ServerPoisoned` on every
later call) rather than serve from a store pass 2 already partially
mutated. See `docs/keyword.md` for the domination argument that makes the
filter-term budget check config-only, and `tests/poisoned.rs`/`tests/rebuild.rs`.

### The as-of keyword query

Steps 1-3 of the index-PIR as-of query (above) run once per segment,
recovering each candidate bucket at the pin; step 4 moves each bucket to
the target version `t`. The client then scans the `d` recovered buckets'
`d·z` slots for the key's fingerprint, exactly as an ordinary (non-time-
travel) keyword scan does at whichever version they were moved to. A
cuckoo relocation cannot break this: it only ever moves an entry between
its own key's candidate buckets — fixed for the filter's lifetime — and is
an ordinary bucket rewrite in the transcript, so at every version since the
last rebuild the key (if present) is in one of the buckets already
recovered. A rebuild itself is not a version an as-of query can reach past
(`KeywordItem::Rebuild`'s buckets are freshly re-hashed): time travel at
this layer reaches only the versions since the filter's last rebuild
(paper §7, "Rebuilds"; `docs/keyword.md`).

## The update stream, across layers

Every layer publishes its mutations as an ordered stream a client folds in
one item at a time, in order, never skipping one:

| Layer | Stream item | Variants | Folded in by |
|---|---|---|---|
| `rrpir-uipir` | `Transcript` | (every batch is a mutation; no variants) | `Client::apply_transcript` |
| `rrpir-uipir` (row growth) | `GrowthEvent { rows }` | — | `Client::grow_rows` |
| `rrpir-iipir` | `StreamItem<S>` | `Resize { version, public }`, `Grow(GrowthEvent)`, `Batch(Transcript)` | `IncClient::apply` |
| `rrpir-keyword` | `KeywordItem<S>` | `Rebuild { version, epoch, public }`, `Block { version, transcripts }` | `KeywordClient::apply` |

`rrpir-timetravel` adds no stream item of its own: `TimeTravelClient::apply_transcript`
takes the same `Transcript` as `rrpir-uipir`, and an IIPIR `StreamItem::Resize`/`Grow`
is folded through `TimeTravelClient::apply_layout_event` (an
`rrpir_iipir::LayoutEvent`, from `StreamItem::into_layout_event`) rather
than through `apply_transcript`, because neither ever advances the inner client's
tracked `version()` (only `StreamItem::Batch` does) — routing them through
`apply_transcript` would trip its version-desync check instead of applying
cleanly (`docs/time-travel.md`'s "Over the IIPIR" section).

Every `Resize`/`Rebuild` variant is itself a scheduled pin move (paper
§6.3): every client that faithfully applies it ends up in identical state
regardless of what it held the instant before — there is no per-client
migration logic to get right, but also no "catch up gradually" path. A
plain `Grow`/row-growth event is gentler: it changes only the layout,
leaving the hint, the pin, and `F` untouched (Remark 5.3), because
appending all-zero rows leaves `A·D` unchanged.

## What the server learns, end to end

Restating the paper's own §6.3/§9 leakage statements once, so a reader
does not have to reassemble them from three files:

- **Base index PIR (`rrpir-lwe`).** The query hides the index under LWE;
  the server learns nothing about which record a query reads (§3.1's
  security definition).
- **Updatable/incremental (`rrpir-uipir`/`rrpir-iipir`).** The server also
  sees every batch it applies and, only under server-side `Rewind` or a
  hint download, the client's pin (§4.5) — never which record a query
  targets.
- **Time travel (`rrpir-timetravel`).** Additionally, the server sees the
  time of each query and the version it answered at (always `cur`) —
  never the target version `t`, whether `t` lies before or after the pin,
  or how many versions one `history()` call reads (§6.3). A `delete` is a
  public mutation like any other, so the value stays readable from before
  its deletion, inside the retention window: the construction offers no
  erasure.
- **Keyword layer (`rrpir-keyword`).** The server additionally sees which
  buckets one block touches (never which key) and, on overflow, that a
  rebuild happened; a keyword query never reveals which key, or which
  segment's bucket, satisfied it (§7; `docs/keyword.md`).
- **`eth_getBalance` (§9, `rrpir-keyword::workload`).** The server sees
  when a client queries (bounding the block it reads from above) and,
  only under server-side `Rewind` or a hint download, the client's pin —
  never the address or the block a query reads.
