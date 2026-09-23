# rrpir-keyword

Time-travel keyword PIR (paper §7): run the updatable index PIR of §4, with
the version archive and as-of query of §6, in every segment of a
Segmented Cuckoo key-value filter (KV-SCF, `segmented-cuckoo`, the author's
CANS 2026 keyword PIR at a pinned git rev). A keyword query for key `x` is
`d` index queries — one per segment, at `x`'s fixed candidate bucket there
— and recovery scans the `d·z` recovered slots for `x`'s fingerprint. All
segments share one version counter and one pin, so one keyword query
yields a key's whole retained history since the filter's last rebuild.
Plus the §9 `eth_getBalance` workload built on top of it.

## The idea

A cuckoo relocation only ever moves an entry between its own key's
candidate buckets, and it is an ordinary bucket rewrite as far as the
index PIR underneath is concerned. So composing time travel with the
KV-SCF needs no new machinery: each segment is exactly the construction of
`rrpir-timetravel`, and a keyword mutation is `O(1)` whole-bucket
`Update`s to whichever segments it touches.

```text
segment σ ∈ [d]:  a TimeTravelClient<rrpir_uipir::Client<S>>
                  over a KV-SCF segment's `s` buckets as `s` records

keyword query(x): d index queries, i_σ(x) in segment σ, σ ∈ [d]
recovery:         scan the d·z recovered slots for fingerprint(x)
as-of query(x,t): steps 1-3 (query, Rewind, Recover) per segment;
                  step 4 (Replay to t) per segment; then scan
```

A filter rebuild (an insert that overflows the table) re-hashes every key
into new buckets at twice the capacity, so a transcript naming a bucket
cannot cross it: time travel reaches only the versions since the last
rebuild.

## Quick start

```rust
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordConfig, KeywordOp, KeywordServer};
use rrpir_lwe::Frodo;
use segmented_cuckoo::Segmented2aryScheme;

let mut rng = ChaCha20Rng::from_seed([7u8; 32]);
let config = KeywordConfig {
    num_buckets: 8,   // 2 segments of 4 buckets each
    bucket_size: 4,   // z
    fingerprint_bits: 32,
    value_bits: 32,
    lwe_dim: 64,      // toy n for this example; deployed default is 1566/1275
    kappa: 20,
};

let (mut server, public) =
    KeywordServer::<Segmented2aryScheme, Frodo>::new(config, Vec::new(), &mut rng).unwrap();
let mut client = KeywordClient::<Frodo>::new(&public);

let item = server
    .apply_block(
        &[KeywordOp::Insert {
            key: b"alice".to_vec(),
            value: vec![42; 4],
        }],
        &mut rng,
    )
    .unwrap();
client.apply(&item).unwrap();

let pending = client.query(b"alice", &mut rng).unwrap();
let answer = server.answer(&pending.to_query()).unwrap();
assert_eq!(
    client.finish_current(&pending, &answer).unwrap(),
    Some(vec![42; 4])
);

// A key that was never inserted decodes to bottom, not an error.
let missing = client.query(b"bob", &mut rng).unwrap();
let missing_answer = server.answer(&missing.to_query()).unwrap();
assert_eq!(
    client.finish_current(&missing, &missing_answer).unwrap(),
    None
);
```

## Module map

| Module | Contents |
|---|---|
| `error` | [`KeywordError`](crate::KeywordError) |
| `op` | [`KeywordOp`](crate::KeywordOp) — `Insert`/`Update`/`Delete` |
| `config` | [`KeywordConfig`](crate::KeywordConfig)`::validate` (Theorem 7.1's filter-term budget) |
| `scheme` | [`KeywordScheme`](crate::KeywordScheme) — the per-arity KV-SCF construction bridge |
| `wire` | [`KeywordPublic`](crate::KeywordPublic), [`KeywordItem`](crate::KeywordItem), [`KeywordQuery`](crate::KeywordQuery), [`KeywordAnswer`](crate::KeywordAnswer), [`KeywordPending`](crate::KeywordPending) |
| `server` | [`KeywordServer`](crate::KeywordServer)`<C, S>` — `new`, `apply_block`, `answer` |
| `client` | [`KeywordClient`](crate::KeywordClient)`<S>` — `new`, `apply`, `query`, `finish_current`, `finish_as_of`, `history` |
| `workload` | the §9 `eth_getBalance` value codec and trace-driven per-block op generator, with [`BalanceModel`](crate::workload::BalanceModel) calibrated against the CANS 2026 deployment's own measured transcript size |

## Status

Implemented, over `Segmented2aryScheme`/`Segmented3aryScheme`/
`Segmented4aryScheme` and both LWE backends. See `docs/keyword.md` for
Theorem 7.1's two failure terms and the κ split, the relocation invariant,
rebuilds, and the `eth_getBalance` geometry (`f = 64`, a 112-bit value —
why that matches the CANS deployment's own slot width).
