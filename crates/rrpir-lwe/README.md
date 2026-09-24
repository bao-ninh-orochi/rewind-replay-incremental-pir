# rrpir-lwe

FrodoPIR and SimplePIR, the two base LWE index-PIR schemes this paper builds
on, as one engine generic over the scheme.

Paper section: §4.1 (`Setup`, `Query`, `Answer`, `Recover` — Fig. 3; the
entry-level hint patch, Eq. (2), is the incremental baseline `rrpir-uipir`'s
Rewind is measured against). Ported from IKPIR (`orochi-network/IKPIR`,
commit `fcfb2b5`), de-duplicated: IKPIR's two backends
(`backend/frodo`, `backend/simple`) become one implementation parameterised
by [`LweScheme`](crate::LweScheme).

## Orientation

Both schemes are written in FrodoPIR's orientation (§4.1 footnote): the
public matrix `A ∈ Z_q^{n×ρ}` is expanded column by column from a 32-byte
seed and stored transposed as [`PublicMatrix`](crate::PublicMatrix) (row
`r` = column `r` of `A`), so extending `ρ` (more database rows) never
invalidates rows already expanded (Remark 5.3). The database `D ∈
[0,p)^{ρ×ω}` is [`Database`](crate::Database), flat row-major, with `ℓ`
records packed per row (`ℓ=1` for `Frodo`; `ℓ=max(1,round(√(N̂/w)))` for
`Simple`, keeping `D` near square) — see [`Layout`](crate::Layout). The
hint `H = A·D ∈ Z_q^{n×ω}` is [`Hint`](crate::Hint), stored the other way:
**column-major**, `ω` columns of `n` entries each. The entry-level patch
(Eq. (2)) writes one column per changed cell and `Recover` reads `w`
columns per query — neither ever touches a *row* of `H` — so column-major
is the layout that keeps both contiguous.

## Module map

| Module | Contents |
|---|---|
| `error` | [`LweError`](crate::LweError) |
| `layout` | [`Layout`](crate::Layout) — the `ρ×ω` shape |
| `scheme` | [`LweScheme`](crate::LweScheme) trait, `Frodo`, `Simple` |
| `sampler` (internal) | public-matrix expansion, secret/error samplers |
| `matvec` (internal) | blocked accumulate (row-major `D`) and column-dot accumulate (column-major `H`) |
| `parallel` (internal) | scoped-thread fan-out for `*_parallel` |
| `noise` | noise-budget parameter selection |
| `pir` | `LweConfig`, `PublicParams`, `Database`, `Hint`, `Query`, `Answer`, `setup`/`query`/`answer`/`recover` |
| `prepared` | FrodoPIR Fig. 1 query precomputation |
| `patch` | the entry-level hint patch, Eq. (2) |
| `size` | wire-size accounting |

## Quick start

```rust
use rrpir_lwe::{answer, query, random_seed, recover, setup, Database, Frodo, Layout, LweConfig};

// 4 records of 2 cells each, one record per row (Frodo: ℓ=1).
let layout = Layout::new(4, 2, 1).unwrap();
let config = LweConfig::new(64, 8).unwrap(); // n=64 (toy; deployed default is 1566), p=2^8
let db = Database::from_records(layout, &[10, 20, 30, 40, 50, 60, 70, 80], 8).unwrap();

// Setup: expand the public matrix, compute the hint H = A·D.
let seed = random_seed(&mut rand::rng());
let deployment = setup::<Frodo>(config, db, seed).unwrap();

// Query record 2, answer it, and recover the record — all with no further
// setup, and Answer never needs to know which record was asked for.
let (q, state) = query(&deployment.params, &deployment.matrix, 2, &mut rand::rng()).unwrap();
let ans = answer(&deployment.db, &q).unwrap();
let record = recover(&deployment.params, &deployment.hint, &state, &ans).unwrap();
assert_eq!(record, vec![50, 60]);
```

Query precomputation ([`prepare`](crate::prepare)/[`query_prepared`](crate::query_prepared)/
[`recover_prepared`](crate::recover_prepared), FrodoPIR Fig. 1) and the
entry-level hint patch ([`patch_hint`](crate::patch_hint), Eq. (2)) follow
the same `setup`/`query`/`answer`/`recover` shapes; see their rustdoc.

## Status

Implemented. Out of scope here: versions, transcripts, `F`, Rewind,
Replay — those are `rrpir-uipir`.
