# Rewind and Replay: incremental and time-travel PIR

Rust implementation of the CT-RSA 2027 paper "Rewind and Replay: Simple,
Practical Incremental PIR Enabling Time Travel".

## What the paper does

A preprocessing index PIR such as FrodoPIR or SimplePIR compresses a
database `D` into a public *hint* `H = A·D`, downloaded once; from then on
a query costs one round trip and the server never learns which record was
read. The catch: the hint describes one fixed state of `D`, and an answer
computed on a *different* state no longer decodes with it. Prior work keeps
the hint in step with the database by *patching* it after every batch of
changes, at `n` multiply-adds (the LWE dimension) per changed cell, whether
or not a client ever queries again.

This codebase keeps the hint fixed instead, and corrects each answer
online with two small operations:

- **Rewind** subtracts the query's own share of everything that changed
  since the hint's version (its *pin*) from the server's raw answer —
  `ans - qu·F`, one multiply-add per cell changed since the pin, where `F`
  is the integer difference between the current and the pinned database.
  This is an identity, not an approximation: the result is *exactly* the
  answer the server would have produced back when the hint was taken.
- **Recover** decodes that rewound answer with the same, unchanged hint —
  so a decode fails exactly when it would have failed at the pin, however
  far the database has moved since.
- **Replay** then adds the record's own accumulated change, `F[i]`, to the
  decoded value, moving it from the pin's version to whichever version the
  caller actually wants. Because `F[i]` is signed and comes from a
  transcript archive rather than the live staleness alone, Replay can stop
  at *any* retained version, not only the current one — this is what makes
  the same two operations give **time travel**: the server always answers
  at its current state and never learns which version, or which record, a
  client actually reads.

Composed with an incremental keyword PIR (a segmented cuckoo key-value
filter, one updatable index PIR per segment), the same construction yields
a **time-travel keyword PIR**, and, with a synthetic-but-trace-driven
`eth_getBalance` workload, a private Ethereum balance lookup that hides
both the address and the block.

## Status

| Component | Crate | Paper | Status |
|---|---|---|---|
| FrodoPIR + SimplePIR base schemes, entry-level hint patch | [`rrpir-lwe`](crates/rrpir-lwe) | §4.1 | Shipped |
| Updatable index PIR: transcripts, `F`, Rewind, Replay, pin moves, policies | [`rrpir-uipir`](crates/rrpir-uipir) | §3.2, §4, §8 | Shipped |
| Incremental index PIR: `⊥` slots, valid batches, resizing, growth | [`rrpir-iipir`](crates/rrpir-iipir) | §3.2, §5 | Shipped |
| Time-travel index PIR: version archive, as-of queries, history, retention | [`rrpir-timetravel`](crates/rrpir-timetravel) | §6 | Shipped |
| Time-travel keyword PIR over a segmented cuckoo filter, `eth_getBalance` | [`rrpir-keyword`](crates/rrpir-keyword) | §7, §9 | Shipped |
| Benchmarks, paper constants, report generation | [`rrpir-bench`](crates/rrpir-bench) | §8, §9 | See [`docs/paper-numbers.md`](docs/paper-numbers.md) |

Every one of the five protocol crates implements its section of the paper
end to end, for both LWE backends, with a test for every lemma, theorem,
proposition, and remark (below). `rrpir-bench` and the reproduction scripts
turn the paper's asymptotic claims into measurements; see
[Benchmarks and reproducibility](#benchmarks-and-reproducibility).

## Repository tour

```
rewind-replay-incremental-pir/
  Cargo.toml Cargo.lock rust-toolchain.toml (1.98.1) rustfmt.toml deny.toml
  LICENSE (Apache-2.0)  NOTICE  README.md  CLAUDE.md  CONTRIBUTING.md  SECURITY.md
  REPRODUCIBILITY.md  .gitignore  .github/workflows/ci.yml
  crates/
    rrpir-lwe          §4.1    base LWE schemes: Setup/Query/Answer/Recover, the
                                entry-level hint patch, noise-budget selection
    rrpir-uipir        §3.2,§4 transcripts + codec, DBMutation, F, Rewind, Replay,
                                Server/Client, pin moves, pin policies (§8.2)
    rrpir-iipir        §5      ⊥ slots, valid batches, resizing, growth
    rrpir-timetravel   §6      version archive, as-of queries, history, retention
    rrpir-keyword      §7,§9   time-travel keyword PIR over a segmented cuckoo
                                filter; the eth_getBalance workload
    rrpir-bench        §8,§9   benchmark binaries (CSV), paper constants, reports
  docs/
    design.md            architecture, data flow, trust boundaries, what the
                          server learns
    math.md               every identity/lemma/theorem/proposition/remark of
                          §3-§5, its proof sketch, and the test that checks it
    time-travel.md        the same, for §6 (the archive, Eq. (4), Theorem 6.1)
    keyword.md             the same, for §7/§9 (Theorem 7.1, eth_getBalance)
    parameters.md          LWE parameters, the noise-budget derivation, paper configs
    transcript-format.md   the wire codec's normative specification
    paper-numbers.md       every number the paper needs, its ID, and its script
    bench-machine.md       the machine the dev-scale benchmark numbers were run on
  scripts/    lib.sh smoke.sh bench.sh n0-constants.sh t1-costs.sh f1-epoch.sh
              f2-staleness.sh t3-timetravel.sh t4-incremental.sh t5-pin-policy.sh
              t6-eth.sh t7-trace.sh build-variants.sh report.sh reproduce-all.sh machine-info.sh
  results/    (git-ignored benchmark output)
```

Every crate has its own `README.md` (what it implements, a quick start, a
module map) and `CLAUDE.md` (file map, invariants, for anyone — human or
agent — changing the code). `docs/design.md`/`math.md` start with
`rrpir-uipir` and each later crate appends its own section, so the three
math/design/`time-travel.md`/`keyword.md` documents read as one connected
set rather than four independent write-ups.

## Paper ↔ code map

Notation is binding throughout the codebase (paper §3, restated in
`docs/math.md`): the difference matrix is `F`, never `ΔD`; `n` is the LWE
dimension; the pin is `t̄` (`pin` in code); `p` is the plaintext modulus;
`Δ = ⌊q/p⌋`. Code identifiers reuse the paper's own names in comments
(`qu`, `ans`, `st`, `trans`, `F`, `ρ`, `ω`, `ℓ`, `w`, `κ`, `γ`).

### Algorithms and symbols

| Paper | Code |
|---|---|
| `DB`, `N` records of `w` cells in `[0,p)` | `rrpir_lwe::{Layout, Database}` |
| `D ∈ [0,p)^{ρ×ω}`, `ℓ` records/row, `row(i)`, `col(i,κ)` | `rrpir_lwe::Layout` |
| `A ∈ Z_q^{n×ρ}` from a seed, expanded column by column | `rrpir_lwe::PublicMatrix` (stored transposed, `ρ×n`) |
| hint `H = A·D` | `rrpir_lwe::Hint` |
| `Setup`/`Query`/`Answer`/`Recover` | `rrpir_lwe::{setup, query, answer, recover}` (+ `prepare`/`query_prepared`/`recover_prepared`, FrodoPIR-style precomputation) |
| patch, Eq. (2): `H[:,x] += γ·A[:,r]` | `rrpir_lwe::patch_hint` |
| batch `B`, mutation space `M` | `rrpir_uipir::Update` (UIPIR); `rrpir_iipir::IncOp` (IIPIR: `Insert`/`InsertAt`/`Update`/`Delete`) |
| `trans`, entries `(j,κ,γ)`; `DBMutation` | `rrpir_uipir::Transcript` + `codec::{encode, decode}`; `Server::apply_batch` |
| `stale = F` over `Z`; `StalenessUpdate` | `rrpir_uipir::Staleness`; `Client::apply_transcript` |
| pin `t̄`; moving the pin (§8.2) | `Client::pin` (`Option`), `Client::{move_pin_by_patch, move_pin_by_download}` |
| settling some cells of `F`; per-cell break-even `BE(θ)`; lazy correction (N1) | `Client::{settle_cells, finish_counted, read_current_lazy}`, `rrpir_uipir::settle::{SettleRule, TouchModel, FinishCounts}`, `rrpir_lwe::recover_lazy` |
| the break-even (ski-rental) rule and comparison strategies (§8.2) | `rrpir_uipir::policy::{PinPolicy, BreakEven, Never, EveryBatch, BeforeEachQuery, Periodic}` — exactly these five |
| IIPIR: `⊥` = all-zero record, valid batches | `rrpir_iipir::{IncServer, IncClient}` |
| resizing, growth without a new hint | `IncServer::apply` (`ResizeMode::{Rebuild, AppendRows}`) |
| version archive, running sums `P_{j,κ}(t)`, Eq. (4) | `rrpir_timetravel::{VersionArchive, ArchiveIndex}` |
| as-of query (Fig. 5), history, retention | `TimeTravelClient::{finish_as_of, finish_current, history, prune_before}` |
| time-travel keyword PIR, `eth_getBalance` | `rrpir_keyword::{KeywordServer, KeywordClient}`, `rrpir_keyword::workload` |

### Claims: lemma/theorem/proposition/remark → test

Full statements, proof sketches, and complete test lists live in
[`docs/math.md`](docs/math.md) (§3-§5), [`docs/time-travel.md`](docs/time-travel.md)
(§6), and [`docs/keyword.md`](docs/keyword.md) (§7, §9); this table gives one
representative test per claim.

| Claim | Representative test |
|---|---|
| Lemma 4.1 (`Rewind`) | `rrpir-uipir/tests/lemma_4_1.rs::rewind_identity_any_query` |
| Remark 4.2 (`F` must stay over `Z`, never mod `p`) | `rrpir-uipir/tests/remark_4_2.rs::mod_p_staleness_breaks_decoding` |
| Lemma 4.3 (`Replay`) | `rrpir-uipir/tests/lemma_4_3.rs::replay_is_a_bijection` |
| Theorem 4.4 (correctness) | `rrpir-uipir/tests/theorem_4_4.rs::rewound_answer_equals_answer_at_pin_bit_for_bit` |
| Theorem 4.5 (security; a reduction, tests check its structural precondition) | `rrpir-uipir/tests/independence.rs::query_independent_of_mutations` |
| Proposition 4.6 (updatability costs) | `rrpir-uipir/tests/prop_4_6.rs::rewind_at_most_c_multiply_adds` |
| §8.2 break-even pin policy (heuristic, not a numbered claim) | `rrpir-uipir/tests/policy.rs::break_even_is_2_competitive_for_a_single_cell` |
| §3.2/§5 IIPIR batch validity (`⊥`, in-order application) | `rrpir-iipir/tests/batch_validity.rs::batch_validity_is_checked_in_order` |
| Theorem 5.1 (incremental from updatable) | `rrpir-iipir/tests/theorem_5_1.rs::theorem_5_1_matches_reference_model` |
| Proposition 5.2 (resizing) | `rrpir-iipir/tests/prop_5_2.rs::prop_5_2_least_m_and_slots_kept` |
| Remark 5.3 (growth without a new hint) | `rrpir-iipir/tests/remark_5_3.rs::remark_5_3_append_rows_keeps_hint_and_pin` |
| Eq. (4) (archive running-sum lookups) | `rrpir-timetravel/tests/eq_4.rs::eq_4_running_sums_match_brute_force` |
| As-of query (Fig. 5) | `rrpir-timetravel/tests/independence.rs::as_of_at_current_equals_finish` |
| Theorem 6.1 (time travel) | `rrpir-timetravel/tests/theorem_6_1.rs::theorem_6_1_as_of_correct_for_every_version` (over the IIPIR: `tests/over_iipir.rs::theorem_6_1_over_iipir_every_version`) |
| History (§6.1 footnote: one query, whole retained history) | `rrpir-timetravel/tests/history.rs::one_query_reads_every_version` |
| Retention (§6.3) | `rrpir-timetravel/tests/retention.rs::retention_floor_shrinks_reach_and_keeps_values_correct_inside_it` |
| Moved pins (§6.3) | `rrpir-timetravel/tests/pin_moves.rs::moved_pin_reads_backward` |
| Theorem 7.1 (time-travel keyword PIR) | `rrpir-keyword/tests/theorem_7_1.rs::theorem_7_1_as_of_matches_reference_every_version` |
| `eth_getBalance` (§9) | `rrpir-keyword/examples/eth_getbalance.rs` (runnable end-to-end demo, not a test) |
| Noise margins at every deployed operating point | `rrpir-lwe/tests/noise_margin.rs::noise_margin_validates_selected_operating_points` (`#[ignore]`, release-only — see [Tests](#tests)) |

## Quick start

The full setup → batch → query → finish → as-of walkthrough is a doctest
in [`crates/rrpir-timetravel/README.md`](crates/rrpir-timetravel/README.md)
(run by `cargo test -p rrpir-timetravel --doc`, since every crate's
`lib.rs` includes its `README.md` as its own rustdoc). Reproduced here:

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
// value before the update (version 0) or after it (version 1).
let before = tt.finish_as_of(&pending, &answer, 0).unwrap();
let after = tt.finish_as_of(&pending, &answer, 1).unwrap();
assert_eq!(before, vec![50, 60]);
assert_eq!(after, vec![55, 66]);
```

For the lower layers on their own (no time travel), see
[`crates/rrpir-lwe/README.md`](crates/rrpir-lwe/README.md) (base scheme
only) and [`crates/rrpir-uipir/README.md`](crates/rrpir-uipir/README.md)
(Rewind/Replay without an archive). For the incremental layer (`⊥`,
insert/delete, resizing), see
[`crates/rrpir-iipir/README.md`](crates/rrpir-iipir/README.md). For the
keyword layer and `eth_getBalance`, see
[`crates/rrpir-keyword/README.md`](crates/rrpir-keyword/README.md) and its
`examples/eth_getbalance.rs`.

## Tests

```console
$ cargo test --workspace --all-features                    # everything, fast tier
$ cargo test --release --workspace -- --ignored             # paper-scale noise-margin probes
```

The fast tier runs at the *deployed* LWE dimension wherever affordable —
not only at a toy `n` — for base correctness, and at a toy `n` for
property tests (`proptest`) over many random instances; each such test's
own doc comment says which it is. The `--ignored` tier
(`rrpir-lwe/tests/noise_margin.rs`) validates the selected `plaintext_bits`
at every paper operating point against tens of millions of simulated
decodes; it needs `--release` and is not run by CI by default (it is a
correctness-margin *probe*, not a regression gate — the analytic bound it
checks is already proved in `docs/parameters.md`).

Other verification commands (also CI's `check` job):

```console
$ cargo fmt --all -- --check
$ cargo clippy --workspace --all-targets --all-features -- -D warnings
$ cargo bench --workspace --no-run --all-features
$ RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
$ cargo deny check
```

## Benchmarks and reproducibility

`rrpir-bench` implements the benchmark binaries and `scripts/*.sh` drives
them; `scripts/smoke.sh` runs every bench at a tiny configuration in
minutes, for a fast end-to-end sanity check that is not itself a
correctness test. Every number the paper needs, its stable ID, and the
script that produces it are listed in
[`docs/paper-numbers.md`](docs/paper-numbers.md).
`scripts/reproduce-all.sh` runs every ID's script at paper scale, then
`scripts/report.sh` turns every resulting CSV into
`results/report/{summary.md,tables.tex}`; see
[`REPRODUCIBILITY.md`](REPRODUCIBILITY.md) for the exact command, CSV, and
columns behind each ID, the measured wall-clock of the one full run this
repository's history records, and what is scaled down from the deployment
(T6's store) and why.

## License

Licensed under the Apache License, Version 2.0 (see [`LICENSE`](LICENSE)).
See [`NOTICE`](NOTICE) for third-party attributions (this workspace's LWE
layer ports parts of IKPIR, `orochi-network/IKPIR`).
