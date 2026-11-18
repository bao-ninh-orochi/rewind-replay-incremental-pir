# rrpir-uipir

The updatable index PIR (UIPIR) of paper §3.2/§4: `DBMutation`, the integer
staleness `F`, `Rewind`, `Replay`, and the `Server`/`Client` pair whose hint
never changes after `Setup` — built on `rrpir-lwe` (`Frodo`/`Simple`).

## The idea

Prior updatable schemes patch the client's hint after every batch. Instead,
this crate keeps the hint fixed at its *pin* `t̄` (the version it describes)
and corrects each answer online with two identities (§4):

```text
Rewind:  ans' - qu·F = qu·D_t̄          (moves the answer back to the pin)
Replay:  D_t̄[i] + F[i] = D_cur[i]      (moves the record forward to now)
```

where `F = D_cur - D_t̄`, the integer (never reduced mod `p`) change since
the pin. `Rewind` costs one multiply-add per cell changed since the pin and
uses no client secret, so either the client or the server can run it
(`Server::answer_rewound`); `Replay` costs `w` additions and adds no noise.

## Syntax (Fig. 1(b))

| Phase | Server | | Client |
|---|---|---|---|
| Offline | `(D,hint) = Setup(DB)` | `hint →` | `F ← ∅` |
| Mutation | `(D,trans) = DBMutation(D,B)` | `trans →` | `F = StalenessUpdate(F,trans)` |
| Online | | `← qu` | `(qu,st) = Query(i)` |
| | `ans' = Answer(qu,D)` | `ans' →` | |
| | `ans = Rewind(qu,F,ans')` (either side) | | |
| | | | `v = Recover(hint,st,ans)` |
| | | | `v' = Replay(i,v,F)` |

`Setup`/`Query`/`Answer`/`Recover` are `rrpir-lwe`'s; the other four are this
crate's, and none of them ever touches the hint.

## Quick start

```rust
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, random_seed, setup};
use rrpir_uipir::{Client, Server, Update};

// 4 records of 2 cells each, one record per row (Frodo: ℓ=1).
let layout = Layout::new(4, 2, 1).unwrap();
let config = LweConfig::new(64, 8).unwrap(); // n=64 (toy; deployed default is 1566), p=2^8
let db = Database::from_records(layout, &[10, 20, 30, 40, 50, 60, 70, 80], 8).unwrap();
let seed = random_seed(&mut rand::rng());
let setup = setup::<Frodo>(config, db, seed).unwrap();

let (mut server, public) = Server::new(setup, 0);
let mut client = Client::<Frodo>::new(&public, 0);

// The server updates record 2 in place; the client's hint never changes.
let trans = server
    .apply_batch(&[Update {
        index: 2,
        value: vec![55, 66],
    }])
    .unwrap();
client.apply_transcript(&trans).unwrap();

// Query record 2: Rewind (client-side) + Recover + Replay all run inside `finish`.
let mut rng = rand::rng();
let pending = client.query(2, &mut rng).unwrap();
let answer = server.answer(pending.query()).unwrap();
let record = client.finish(&pending, &answer).unwrap();
assert_eq!(record, vec![55, 66]);
```

## Where `Rewind` runs

By default the client runs `Rewind` itself (`Client::finish`): the server
keeps no per-client state and learns nothing beyond the query and its
timing. A client can instead send its pin with the query
(`Server::track_pin` + `Server::answer_rewound`); the server then runs
`Rewind` and returns the answer already at the pin
(`Client::finish_rewound`, or `Client::read_at_pin_rewound` to stop at
`D_{t̄}[i]` for time travel), which saves the client's multiply-adds but
makes the server learn — and keep per pin — the client's staleness (§4.5).
The answer is marked (`ServerAnswer::rewound_to`) and every finishing
method requires the marker its placement implies, so an answer is never
rewound twice or not at all by mistake
(`UipirError::RewindPlacementMismatch`).

## Moving the pin

`F` grows every batch; once it costs more to keep than a fresh hint would,
move the pin (§8.2): `Client::move_pin_by_patch` folds `F` into the hint
locally (`H ← H + A·F`, no message sent, and repairs any queued precomputed
query); `Client::move_pin_by_download` adopts a hint downloaded from a
server running `Server::enable_hint_service`. A client may also settle
*some* cells of `F` (`Client::settle_cells`), keeping the invariant `hint =
A·(D_now − F)`; it then has no single-version pin (`Client::pin` is `None`).
The [`policy`](crate::policy) module implements the break-even (ski-rental)
rule that decides when to move the whole pin; the [`settle`](crate::settle)
module implements its per-cell form `BE(θ)` (`SettleRule`,
`Client::finish_counted`), which also returns exact operation counts. `BE(θ)`
counts in the *stale-until-settled* model: a cell's count runs from its first
change after its last settle, through any cancellation of its `F` entry; a cell
due while cancelled is *retired* for free, and the client never pays more than
the model does. `Client::read_current_lazy` is the second, secret-side form of
the correction.

## Module map

| Module | Contents |
|---|---|
| `error` | [`UipirError`](crate::UipirError) |
| `batch` | [`Update`](crate::Update) — the UIPIR mutation space |
| `transcript` | [`Transcript`](crate::Transcript), [`TranscriptBounds`](crate::TranscriptBounds), [`entry_bits`](crate::entry_bits) (Proposition 4.6's `L`) |
| `codec` | the wire codec, [`encode`](crate::encode)/[`decode`](crate::decode) (`docs/transcript-format.md`) |
| `staleness` | [`Staleness`](crate::Staleness) — the integer matrix `F`, indexed by residue class; `settle` removes cells |
| `settle` | [`SettleRule`](crate::SettleRule), [`TouchModel`](crate::TouchModel), [`FinishCounts`](crate::FinishCounts) — the per-cell break-even rule `BE(θ)` |
| `rewind` | [`rewind`](crate::rewind::rewind)/[`rewind_restricted`](crate::rewind::rewind_restricted) (Lemma 4.1) |
| `replay` | [`replay`](crate::replay::replay) (Lemma 4.3) |
| `server` | [`Server`](crate::Server), [`ServerAnswer`](crate::ServerAnswer), [`SetupPublic`](crate::SetupPublic), [`GrowthEvent`](crate::GrowthEvent) |
| `client` | [`Client`](crate::Client), [`Pending`](crate::Pending) |
| `policy` | [`PinPolicy`](crate::PinPolicy) and its implementations (§8.2) |
| `reader` | [`IndexReader`](crate::IndexReader) (for `rrpir-timetravel`, Theorem 6.1) |

## Status

Implemented, on top of `rrpir-lwe`. Out of scope here: `⊥`/insert/delete
and resizing (`rrpir-iipir`), version archives and as-of queries
(`rrpir-timetravel`).
