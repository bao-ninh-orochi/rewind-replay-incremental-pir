# rrpir-timetravel

Time-travel index PIR (paper §6): a server-side archive of past
transcripts plus a client-side running-sum index, so a query answered
once, at the current version, can be *replayed* to any other retained
version — before or after the client's pin — without the target version
ever reaching the server. Built generically over any `IndexReader`: the
plain construction of §4 (`rrpir-uipir::Client`) and the incremental
construction of §5 over it (`rrpir-iipir::IncClient`, `⊥` decoding
included) go through the exact same code (Theorem 6.1) — see
`tests/over_iipir.rs`.

## The idea

Keeping one hint per version, or running one PIR over every version at
once, both defeat the point of PIR (§3.3). Instead: answer once, at
`cur`, and move the recovered record to the target version `t` on the
client, using the *public* changes in between — `Replay` with the change
from the pin to `t` in place of the change to `cur`:

```text
finish (rrpir-uipir):  D_t̄[i] + F_{t̄→cur}[i]  = D_cur[i]
finish_as_of (here):   D_t̄[i] + F_{t̄→t}[i]    = D_t[i]     (any retained t)
```

`F_{t̄→t}` needs no value stored specifically for `t̄` and `t`: it comes
from the client's own live `F_{t̄→cur}` (already needed for ordinary
queries) and one archive lookup, `suffix(i, t) = P(cur) − P(t)`, a
difference of two per-cell running sums (Eq. (4)):
`F_{t̄→t}[i] = F_{t̄→cur}[i] − suffix(i, t)`. This is what lets retention
(how far back the archive reaches) stay independent of the pin — see
`docs/time-travel.md` for the full equivalence argument.

## Syntax (Fig. 5, "As-of query")

| Step | Server | | Client |
|---|---|---|---|
| 1-3 | *(an ordinary query, §4 — unchanged)* | | `(qu,st) ← Query(i)`; `ans ← Rewind+Answer`; `v ← Recover(hint,st,ans)` |
| 4 | | | compute `F_{t̄→t}[i]` from the archive (Eq. (4)); `Replay(i,v,F_{t̄→t})` |

Only step 4 ever names `t` — it is a parameter of
[`TimeTravelClient::finish_as_of`] alone, run entirely on the client
after the server has already answered.

## Quick start

```rust
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, random_seed, setup};
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{Client, Server, Update};

// 4 records of 2 cells each, one record per row (Frodo: ℓ=1).
let layout = Layout::new(4, 2, 1).unwrap();
let config = LweConfig::new(64, 8).unwrap(); // n=64 (toy; deployed default is 1566), p=2^8
let db = Database::from_records(layout, &[10, 20, 30, 40, 50, 60, 70, 80], 8).unwrap();
let seed = random_seed(&mut rand::rng());
let setup = setup::<Frodo>(config, db, seed).unwrap();

let (mut server, public) = Server::new(setup, 0);
let client = Client::<Frodo>::new(&public, 0);
let mut tt = TimeTravelClient::new(client);

// The server updates record 2 in place; the archive remembers the old value.
let trans = server
    .apply_batch(&[Update {
        index: 2,
        value: vec![55, 66],
    }])
    .unwrap();
tt.apply_transcript(&trans).unwrap();

// One query, answered once at the current version...
let mut rng = rand::rng();
let pending = tt.query(2, &mut rng).unwrap();
let answer = server.answer(pending.query()).unwrap();

// ...finishes at the current version, exactly like an ordinary query...
let current = tt.finish_current(&pending, &answer).unwrap();
assert_eq!(current, vec![55, 66]);

// ...or at any other retained version, from that same one answer: the
// value before the update (version 0) or after it (version 1, the same
// record `finish_current` just returned).
let before = tt.finish_as_of(&pending, &answer, 0).unwrap();
let after = tt.finish_as_of(&pending, &answer, 1).unwrap();
assert_eq!(before, vec![50, 60]);
assert_eq!(after, vec![55, 66]);
```

## Module map

| Module | Contents |
|---|---|
| `error` | [`TtError`](crate::TtError) |
| `archive` | [`VersionArchive`](crate::VersionArchive) — the server's transcript log, with retention |
| `index` | [`ArchiveIndex`](crate::ArchiveIndex) — the client's running-sum index (Eq. (4)) |
| `client` | [`TimeTravelClient`](crate::TimeTravelClient)`<C: IndexReader>` — `finish_as_of`, `finish_current`, `history` (and `*_rewound` twins for answers the server already rewound), `join`, `prune_before`, `reach`; for `C: IndexClient` also `query`, `prepare`, `settle_cells`, `move_pin_by_patch`/`move_pin_by_download`, `apply_layout_event` (there is no `inner_mut`) |

## Status

Implemented, against both `IndexReader`s this repo has:
`rrpir-uipir::Client<S>` (§4) and `rrpir-iipir::IncClient<S>` (§5 —
`⊥` decoding at every version, a resize or an append-rows growth inside
the retention window; see `tests/over_iipir.rs`). Nothing here is
specialised against either one, since
`TimeTravelClient` is generic over `IndexReader` alone (Theorem 6.1).

See `docs/time-travel.md` for the archive and Eq. (4), the as-of formula
and its equivalence proof, Theorem 6.1 test by test (both index PIRs),
history, retention and reach, joining clients, moved pins, and what the
server learns (§6.3).
