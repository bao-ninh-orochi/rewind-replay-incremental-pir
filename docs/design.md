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
