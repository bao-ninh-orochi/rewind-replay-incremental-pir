# CLAUDE.md — rewind-replay-incremental-pir

## Project overview

Research implementation for the CT-RSA 2027 paper "Rewind and Replay: Simple,
Practical Incremental PIR Enabling Time Travel". It builds an updatable index
PIR whose client hint stays fixed across server-side mutations (Rewind),
turns that into an incremental index PIR with growth and resizing, and turns
*that* into a time-travel index and keyword PIR that can answer queries as of
any past version. Two LWE backends (FrodoPIR, SimplePIR) instantiate one
generic engine, as in the reference implementation this workspace ports from
(IKPIR). All five protocol crates are implemented; see the root
[`README.md`](README.md) for the paper↔code map and status table.

## Workspace structure

```
crates/
  rrpir-lwe         §4.1   FrodoPIR + SimplePIR base schemes, one engine
                           parameterised by `LweScheme`; samplers, matvec,
                           parallel setup, query precomputation, entry-level
                           hint patch (the baseline), noise-budget selection.
  rrpir-uipir       §3.2,§4 transcripts + codec, DBMutation, Staleness F (over
                           Z), StalenessUpdate, Rewind, Replay, Server,
                           Client, pin moves, pin policies (§8.2), row growth
                           hooks (Remark 5.3), traits `IndexReader`/`IndexClient` (used by §6).
  rrpir-iipir       §5     incremental: slots, ⊥, valid batches (in order),
                           smallest-free allocation, resize by doubling
                           (Proposition 5.2), growth without a new hint.
  rrpir-timetravel  §6     server VersionArchive (retention), client
                           ArchiveIndex (running sums), TimeTravelClient:
                           as-of, history, retention, moved pins.
  rrpir-keyword     §7,§9  time-travel keyword PIR over a KV-SCF
                           (`segmented-cuckoo`, git dependency on
                           `orochi-network/IKPIR` at a pinned rev);
                           eth_getBalance workload.
  rrpir-bench       §8,§9  benchmark binaries (CSV), paper constants, report
                           generator — see its own CLAUDE.md/README.md.
```

Dependency direction (no cycles):

```
rrpir-lwe ← rrpir-uipir ← rrpir-iipir
                      ↖ rrpir-timetravel (depends on uipir; iipir as dev-dep)
rrpir-timetravel ← rrpir-keyword → segmented-cuckoo (git)
all ← rrpir-bench
```

### Per-crate file map

```
rrpir-lwe/src/
  error.rs      LweError (Display + Error)
  arith.rs      lift_p_to_q / round_q_to_p, the Δ-scaling (pub(crate))
  layout.rs     Layout: the ρ×ω shape, row(i)/col(i,κ)/record_range(i)
  scheme.rs     trait LweScheme; Frodo (ℓ=1, ternary); Simple (ℓ=reshape k,
                uniform s, discrete Gaussian e, σ=6.4)
  sampler.rs    public-matrix expansion (ChaCha20, seekable) + secret/error
                samplers (pub(crate))
  matvec.rs     blocked kernel (Answer's row-major D) + column-dot
                accumulate (Recover, Prepare's column-major H) (pub(crate))
  parallel.rs   scoped-thread fan-out behind *_parallel (pub(crate))
  noise.rs      log2 tail bounds (Bernstein for Frodo, sub-Gaussian for
                Simple), max_plaintext_bits, index_pir_params
  pir.rs        LweConfig, Seed, PublicParams<S>, PublicMatrix, Database,
                Hint, Query, QueryState, Answer, Setup<S>; setup(_parallel),
                compute_hint(_parallel), expand_public_matrix(_parallel),
                query, answer, recover, recover_lazy (secret-side correction;
                QueryState keeps sA)
  prepared.rs   PreparedQuery/PreparedState (both keep sA); prepare,
                query_prepared, recover_prepared, recover_prepared_lazy,
                repair_prepared, repair_prepared_state (FrodoPIR Fig. 1)
  patch.rs      CellDelta; patch_hint (entry-level hint patch, Eq. (2))
  size.rs       byte sizes of hint/query/answer/public-params

rrpir-uipir/src/
  error.rs      UipirError (Display + Error, From<rrpir_lwe::LweError>)
  batch.rs      Update { index, value } -- the UIPIR mutation space
  transcript.rs Transcript (canonical, no public constructor), TranscriptBounds,
                entry_bits (Proposition 4.6's L), NetChangeTracker (pub(crate),
                DBMutation's net-change rule)
  codec.rs      the wire codec (docs/transcript-format.md): encode, decode(bounds)
  staleness.rs  Staleness (F, indexed by residue class record mod l): support
                (|supp F|), apply/apply_observed(&Transcript, &bounds) (atomic),
                record(i), records(), records_with_residue, settle(cells),
                to_cell_deltas(), clear(); CellId, Transition
  guard.rs      StorageGuard (cap on |supp F|), GuardCounts (opt-in, applied
                at the end of apply_transcript)
  settle.rs     SettleRule/TouchModel (BE(theta) in the stale-until-settled
                model, N1 R2: counts survive F-entry cancellation, a due
                cancelled cell is retired for free), FinishCounts,
                Finished, SettleTracker (pub(crate))
  rewind.rs     rewind, rewind_restricted (both return the multiply-add count)
  replay.rs     replay
  server.rs     Server<S> (params, db, version, pins, optional hint service),
                ServerAnswer, SetupPublic<S>, GrowthEvent
  client.rs     Client<S> (params, matrix, hint, pin: Option, version,
                staleness, prepared queue, hint epoch, optional settle rule),
                settle_cells, finish_counted, read_current_lazy, HintEpoch,
                Pending (opaque: query() + index() only)
  policy.rs     PinPolicy, PolicyEvent, PublicStaleness, Decision; Never,
                BreakEven, EveryBatch, BeforeEachQuery, Periodic; OpCounts
  reader.rs     trait IndexReader (+ impl for Client<S>) -- rrpir-timetravel's
                generic surface (Theorem 6.1)
  lib.rs        crate docs (= README.md via include_str!) + re-exports

rrpir-iipir/src/
  error.rs   IipirError (Display + Error, From<UipirError>, From<LweError>)
  op.rs      IncOp { Insert{value}, InsertAt{slot,value}, Update{slot,value}, Delete{slot} }
  server.rs  ResizeMode, StreamItem<S> (Resize/Grow/Batch), MutationOutcome<S>,
             IncServer<S> (inner: rrpir_uipir::Server<S>, free: BTreeSet<u32>,
             mode, budget) -- setup, apply (dry run + resize + translate +
             apply), answer, capacity/live/version/params, rebuild/append_rows
             (private), least_doubling, check_budget (free functions)
  client.rs  IncClient<S> (inner: rrpir_uipir::Client<S>) -- new, apply
             (StreamItem), apply_layout (LayoutEvent), query, finish (decodes
             bottom), inner/inner_mut; impl IndexReader (Record =
             Option<Vec<u32>>) and IndexClient
  lib.rs     crate docs (= README.md via include_str!) + re-exports;
             is_all_zero/decode_bottom (pub(crate), shared by server+client)

rrpir-timetravel/src/
  error.rs   TtError (Display + Error, From<rrpir_uipir::UipirError>)
  archive.rs VersionArchive -- server-side transcript log: push, retention
             floor (prune_before), since (bounds a joining client's
             download), encoded_bytes
  index.rs   ArchiveIndex -- client-side running sums P_{j,κ}(t): ingest
             (StalenessUpdate's archive-side twin), suffix (Eq. (4)),
             change_versions, prune_before, points/memory_bytes
  client.rs  TimeTravelClient<C: IndexReader> -- new, join, apply_transcript,
             finish_current, finish_as_of, history, prune_before, reach;
             for C: IndexClient also query, prepare, move_pin_by_*,
             apply_layout_event (no inner_mut: the version must only move
             through apply_transcript)
  lib.rs     crate docs (= README.md via include_str!) + re-exports

rrpir-keyword/src/
  error.rs   KeywordError (Display + Error, wraps CuckooError/UipirError/
             TtError/LweError via From)
  op.rs      KeywordOp -- Insert/Update/Delete
  scheme.rs  KeywordScheme -- bridges segmented-cuckoo's three per-arity
             CuckooKVStore constructors, the only per-arity code in the crate
  config.rs  KeywordConfig::validate (Theorem 7.1's filter-term budget,
             taking the absent-key term as the config-only worst case);
             filter_term_absent/filter_term_present
  wire.rs    KeywordPublic<S>, KeywordItem<S> (Block/Rebuild), KeywordQuery,
             KeywordAnswer, KeywordPending, KeywordValue, HistoryEntry
  server.rs  derive_pb (plaintext-width/Layout selection),
             KeywordServer<C: KeywordScheme, S: LweScheme> -- new,
             apply_block (two-pass validate-then-apply, TableFull -> rebuild),
             answer
  client.rs  KeywordClient<S: LweScheme> -- new, apply, query, finish_current,
             finish_as_of, history, scan
  workload/
    value.rs      balance (96 bits) || checksum (16 bits) = 112-bit codec
    generator.rs  WorkloadGenerator, BlockCounts
    mod.rs        parse_block_counts (reads a caller-supplied trace CSV by
                  column name; this crate carries no trace data of its own)
  lib.rs     crate docs (= README.md via include_str!) + re-exports
```

Each crate's own `CLAUDE.md` expands this into invariants and rationale
specific to it; this file states only what holds across the whole
workspace.

## Notation (binding)

Code identifiers follow the paper's names in comments (`qu`, `ans`, `st`,
`trans`, `F`, `ρ`, `ω`, `ℓ`, `w`, `κ`, `γ`). In particular: the difference
matrix is **`F`**, never `ΔD`; **`n`** is the LWE dimension; the pin is
**`t̄`** (`pin` in code), never `p`; **`p`** is the plaintext modulus;
**`Δ = ⌊q/p⌋`**. Do not repurpose these names for anything else.

## Invariants that must never break

- **The client's hint is `A·(D_now − F)`.** `F = D_cur − D̄` where `D̄` is the
  pinned database the hint describes: one version `D_t̄` while only
  whole-state moves have happened, otherwise each cell at the version of its
  own last settle (N1 R1). Batches change `F` and `D_now` together, a settle
  moves cells from `F` into the hint. Tested bit-exactly against
  `compute_hint(D_now − F)` (`rrpir-uipir/tests/settle.rs`).
- **`F` is always the exact integer difference, over `Z`.** `F = D_cur −
  D̄` (or, in an archive, a running sum with the same telescoping
  property), never reduced mod `p` (Remark 4.2: reducing it would leak
  `p·s·A·K` into the decode as pseudorandom noise). Enforced by
  `Staleness::apply` (`rrpir-uipir`) and `ArchiveIndex::ingest`
  (`rrpir-timetravel`), both `checked_*` and rejecting atomically rather
  than wrapping or silently reducing.
- **The hint changes only by a settle or a pin move.** Only
  `Client::settle_cells` (and `finish_counted`, which calls the same code
  for the cells a `SettleRule` selects), `Client::move_pin_by_patch` (which
  settles everything)/`move_pin_by_download`, or a resize/rebuild's fresh
  `Client::new`/`KeywordClient::new`, ever write a client's `hint`. No
  query, no `apply_batch`, no as-of read, and no `apply_transcript` (except
  through the opt-in storage guard, `rrpir-uipir/src/guard.rs`, which settles
  the oldest stale cells when `|supp F|` exceeds its cap) touches it.
  This is the property the whole construction exists to provide (§4).
  Every such rewrite also advances the client's `HintEpoch`, which every
  in-flight precomputed `Pending` is checked against (`PreparedQueryStale`/
  `HintEpochChanged`; a fresh `Pending` survives a same-seed rewrite); a
  replacement must therefore go through `Client::replace` (iipir resize) or
  carry its own epoch (keyword `Rebuild`), never silently swap state.
- **`pin()` is `Option<u32>`.** `Some(t̄)` iff the hint is `A·D_t̄` for one
  version. A settle of a proper subset of `F` leaves `None` until a
  whole-state move (or a settle that empties `F`). Server-side `Rewind`
  (`answer_rewound`, `track_pin`) needs a version the server can rebuild and
  cannot know a client's per-cell `F`, so the `*_rewound` finishing paths
  refuse such a client (`UipirError::NoSingleVersionPin`). Time travel
  never reads the pin value, only `F` and the archive suffix.
- **Transcripts are canonical.** Sorted strictly by `(record, cell)`, one
  entry per pair, every `γ` nonzero and in `(−p, p)` — enforced twice,
  independently: by construction (`NetChangeTracker`, server-side) and by
  validation (`Transcript::validate`, `codec::decode`). `Transcript` has no
  public constructor; a value only ever comes from `Server::apply_batch` or
  `codec::decode`.
- **Index-dependent counters are client-local.** The restricted-Rewind
  count and the per-residue-class touch counters of the per-cell rule
  (`SettleRule`, `TouchModel::Restricted`) depend on which indices were
  queried. They are never sent and never reach a `PinPolicy`: a policy
  observes only `PublicStaleness` (`|supp F|`, `n`, batches since the last
  whole-state event), which a rule's settles do not change. A client whose
  latency a server can observe should use `TouchModel::Full`, whose cost
  depends only on the public `|supp F|` and the client's own query count.
- **The target version is a parameter only of the finishing step.** `t`
  appears only in `finish_as_of` (and, through it, `history`) — never in
  `query`/`read_at_pin`, both of which run to completion, and are sent to
  the server, before `t` is ever named. Tested by
  `query_independent_of_target_version` in both `rrpir-timetravel` and
  `rrpir-keyword`.
- **Measured code stays single-threaded and non-SIMD.** A `*_parallel`
  twin of a setup routine exists only for bench preambles and must be
  bit-identical to its reference implementation, tested explicitly
  (e.g. `rrpir-lwe`'s `setup_parallel_bit_identical_to_setup`) —
  parallelism is never a flag on a timed path.

Also unchanged throughout: no `unsafe` anywhere (`unsafe_code = "forbid"`,
workspace-wide); no panics on caller-supplied input — every fallible entry
point returns a typed, per-crate error.

## Engineering conventions

- Workspace-inherited package keys, `[lints] workspace = true`,
  `#![warn(missing_docs)]` per library, `publish = false`, edition 2024,
  toolchain pinned to the latest stable (currently 1.98.1).
- Dependencies only in `[workspace.dependencies]`, latest stable verified on
  the registry at the time of adding (ONR-039), lockfile committed:
  `rand`, `rand_chacha`, `clap`, `proptest`, `segmented-cuckoo` (git,
  `orochi-network/IKPIR`, pinned `rev` — the same commit `NOTICE`'s
  `PORTED-FROM` headers cite). Nothing else without a recorded reason.
- Files ported from IKPIR carry a `PORTED-FROM: IKPIR <path> @ fcfb2b5`
  header; `NOTICE` lists every one.
- Module doc header: purpose, the paper's statement (§/Eq./Lemma), design,
  complexity.
- **Measured code stays single-threaded and non-SIMD.** A `*_parallel` twin
  of a setup routine must be bit-identical to its reference implementation,
  tested explicitly — parallelism is never a flag on a timed path.

## Git workflow (PGR shape)

- Branch off a synced `main`; **never commit to `main` directly**.
- One logical change per branch/PR; conventional commits (`type(scope):
  summary`); every commit **SSH-signed** via the agent key.
- Open the PR as a **draft** while work is in progress; body states what/why/
  how-verified plus the ONR-043 lines (`Independent` or `Depends on #n`,
  `Touches: …`). Mark ready only once local gates and CI are both green.
- The lead (not the PR's author) squash-merges once CI is green.
- **No AI attribution anywhere on GitHub**: no `Co-Authored-By` trailer, no
  "Generated with Claude Code" (or similar) footer, in any commit, PR title,
  PR body, or comment.

## Local gates (run before every push)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo bench --workspace --no-run --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
cargo deny check
```

CI mirrors this: job `check` (fmt → clippy → test → bench --no-run → doc) and
job `deny`, both `ubuntu-latest`, `concurrency: cancel-in-progress`,
`Swatinem/rust-cache`.
