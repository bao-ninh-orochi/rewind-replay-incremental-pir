# rrpir-iipir

The incremental index PIR (IIPIR) of paper §5: a growable database over a
`rrpir-uipir` instance, reached only through its public API (Theorem 5.1: "the
reduction uses only the interface of a UIPIR").

## The idea

An IIPIR reserves `N̂` slots and stores an empty one as the all-zero record,
which the client decodes back to `⊥`. An `insert` is then an `update` of an
empty slot from `⊥` to a value, and a `delete` an `update` back to `⊥` — no
new algorithm is needed beyond a UIPIR's own `DBMutation`/`Answer`. A batch is
valid only if, applied **in order**, it inserts into empty slots and updates or
deletes only filled ones, and no insert or update writes the all-zero record.
When an insert finds no free slot, the deployment grows (Proposition 5.2:
resize by doubling; Remark 5.3: grow rows with no new hint).

## Quick start

```rust
use rrpir_iipir::{IncClient, IncOp, IncServer, ResizeMode};
use rrpir_lwe::{Frodo, LweConfig};

let config = LweConfig::new(64, 8).unwrap(); // n=64 (toy; deployed default is 1566), p=2^8
let initial = vec![Some(vec![10, 20]), None, Some(vec![30, 40]), None]; // 4 slots, 2 live
let mut rng = rand::rng();
let (mut server, public) = IncServer::<Frodo>::setup(
    config, 4, 2, &initial, ResizeMode::Rebuild, None, &mut rng,
).unwrap();
let mut client = IncClient::<Frodo>::new(&public, 0);

// Insert allocates the smallest free slot (here, 1) and reports it.
let outcome = server.apply(&[IncOp::Insert { value: vec![50, 60] }], &mut rng).unwrap();
for item in &outcome.items {
    client.apply(item).unwrap();
}
assert_eq!(outcome.assigned, vec![1]);

// Query the newly filled slot and the still-empty one.
let pending = client.query(1, &mut rng).unwrap();
let answer = server.answer(pending.query()).unwrap();
assert_eq!(client.finish(&pending, &answer).unwrap(), Some(vec![50, 60]));

let pending = client.query(3, &mut rng).unwrap();
let answer = server.answer(pending.query()).unwrap();
assert_eq!(client.finish(&pending, &answer).unwrap(), None); // bottom
```

## Resizing (Proposition 5.2) and growth (Remark 5.3)

When a batch has more inserts than there are free slots, `IncServer::apply`
grows capacity by at least doubling — the least `m ≥ 1` with `2^m·N̂ ≥ R`,
`R` the capacity the batch actually needs — before applying the (translated)
batch, and reports what happened as a [`StreamItem`](crate::StreamItem) every
client must fold in, in order:

- **`ResizeMode::Rebuild`** (the default): a fresh `Setup` on the current live
  records at the new capacity, with a fresh seed — every client rebuilds its
  `Client` from the new `SetupPublic`, pinned at the resize's version (a
  scheduled pin move, paper §6.3). All resizes together cost `O(nw)` server
  work per insert (Proposition 5.2's proof).
- **`ResizeMode::AppendRows`**: append zero-filled rows instead, up to a fixed
  `max_rows` — the hint and the pin never change (Remark 5.3), only
  `Client::grow_rows` runs. This suits FrodoPIR (rows are records); SimplePIR
  grows taller this way and still needs occasional `Rebuild`s to stay near
  square.

Both modes re-check a configured noise budget (`rrpir_lwe::meets_budget`)
against the *same*, fixed `plaintext_bits` at the new geometry — the noise
margin a `plaintext_bits` choice affords is non-increasing as the row count
grows, so `IipirError::CapacityExceedsParameters` is the designed limit of how
far a deployment can grow, not a bug (`docs/math.md`).

## Module map

| Module | Contents |
|---|---|
| `error` | [`IipirError`](crate::IipirError) |
| `op` | [`IncOp`](crate::IncOp) — the IIPIR mutation space |
| `server` | [`IncServer`](crate::IncServer), [`ResizeMode`](crate::ResizeMode), [`StreamItem`](crate::StreamItem), [`MutationOutcome`](crate::MutationOutcome) |
| `client` | [`IncClient`](crate::IncClient) (also implements `rrpir_uipir::IndexReader`, `Record = Option<Vec<u32>>`, and `IndexClient` with `LayoutEvent` for resize/growth) |

## Status

Implemented, on top of `rrpir-uipir`. Out of scope here: version
archives and as-of queries over an IIPIR (`rrpir-timetravel`).
