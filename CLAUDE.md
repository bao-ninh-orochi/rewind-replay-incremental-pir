# CLAUDE.md — rewind-replay-incremental-pir

## Project overview

Research implementation for the CT-RSA 2027 paper "Rewind and Replay: Simple,
Practical Incremental PIR Enabling Time Travel". It builds an updatable index
PIR whose client hint stays fixed across server-side mutations (Rewind),
turns that into an incremental index PIR with growth and resizing, and turns
*that* into a time-travel index and keyword PIR that can answer queries as of
any past version. Two LWE backends (FrodoPIR, SimplePIR) instantiate one
generic engine, as in the reference implementation this workspace ports from
(IKPIR).

## Planned workspace structure

```
crates/
  rrpir-lwe         §4.1   FrodoPIR + SimplePIR base schemes, one engine
                           parameterised by `LweScheme`; samplers, matvec,
                           parallel setup, query precomputation, entry-level
                           hint patch (the baseline), noise-budget selection.
  rrpir-uipir       §3.2,§4 transcripts + codec, DBMutation, Staleness F (over
                           Z), StalenessUpdate, Rewind, Replay, Server,
                           Client, pin moves, pin policies (§8.2), row growth
                           hooks (Rem 5.3), trait `IndexReader` (used by §6).
  rrpir-iipir       §5     incremental: slots, ⊥, valid batches (in order),
                           smallest-free allocation, resize by doubling
                           (Prop 5.2), growth without a new hint.
  rrpir-timetravel  §6     server VersionArchive (retention), client
                           ArchiveIndex (running sums), TimeTravelClient:
                           as-of, history, retention, moved pins.
  rrpir-keyword     §7,§9  time-travel keyword PIR over KV-SCF
                           (`segmented-cuckoo`, git dependency on IKPIR at a
                           pinned rev); eth_getBalance workload.
  rrpir-bench       §8,§9  benchmark binaries (CSV), paper constants, report
                           generator.
```

Dependency direction (no cycles):

```
rrpir-lwe ← rrpir-uipir ← rrpir-iipir
                      ↖ rrpir-timetravel (depends on uipir; iipir as dev-dep)
rrpir-timetravel ← rrpir-keyword → segmented-cuckoo (git)
all ← rrpir-bench
```

## Notation (binding)

Code identifiers follow the paper's names in comments (`qu`, `ans`, `st`,
`trans`, `F`, `ρ`, `ω`, `ℓ`, `w`, `κ`, `γ`). In particular: the difference
matrix is **`F`**, never `ΔD`; **`n`** is the LWE dimension; the pin is
**`t̄`** (`pin` in code), never `p`; **`p`** is the plaintext modulus;
**`Δ = ⌊q/p⌋`**. Do not repurpose these names for anything else.

## Engineering conventions

- Workspace-inherited package keys, `[lints] workspace = true`,
  `#![warn(missing_docs)]` per library, `publish = false`, edition 2024,
  toolchain pinned to the latest stable (currently 1.98.1).
- Dependencies only in `[workspace.dependencies]`, latest stable verified on
  the registry at the time of adding (ONR-039), lockfile committed. Planned
  set: `rand`, `rand_chacha`, `clap`, `proptest`, `segmented-cuckoo` (git,
  `orochi-network/IKPIR`, pinned `rev`). Nothing else without a recorded
  reason.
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
