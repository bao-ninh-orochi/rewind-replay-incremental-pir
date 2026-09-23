# Contributing

This document covers the mechanics of getting a change accepted; the
architecture itself is documented in the root [`CLAUDE.md`](CLAUDE.md) and
the per-crate `CLAUDE.md`/`README.md` files.

## Toolchain

The workspace pins Rust **1.98.1** via
[`rust-toolchain.toml`](rust-toolchain.toml) (rustup selects it
automatically). 1.98 is also the declared MSRV (`rust-version` in the root
manifest). Bump the pin deliberately and in its own PR — the paper's
benchmark numbers are measured on the pinned channel.

## Local gates

Every PR must pass all of the following (all enforced by CI):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo bench --workspace --no-run --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
cargo deny check
```

## Workspace conventions

- Crates live under `crates/`; version, edition, MSRV, license, lints, and
  `publish = false` are inherited from the root manifest — new crates opt in
  with `.workspace = true` keys and `[lints] workspace = true`.
- Add new dependencies to `[workspace.dependencies]` in the root manifest
  first, then reference them with `{ workspace = true }`.
- **Dependency policy**: resolve the latest stable version of a registry
  crate on the registry at the time you add it (never from memory), confirm
  it is the real crate (repository link, publisher, active maintenance), and
  commit the updated `Cargo.lock`. Keep the external dependency set lean;
  hand-rolled error types are house style (no `thiserror`/`anyhow`). Every
  dependency's license must be on `deny.toml`'s permissive allow-list —
  copyleft (GPL, AGPL, LGPL, MPL, SSPL) fails the `deny` CI job by design.
- Avoid dynamic dispatch on hot paths; the PIR backend/scheme is selected at
  a type parameter.
- Measured code (anything a bench times) stays single-threaded and
  non-SIMD; a `*_parallel` twin exists only for setup preambles and must be
  bit-identical to its reference implementation.

## Branches, commits, PRs

- Branch from an up-to-date `main`: `feat/…`, `fix/…`, `chore/…`, `ci/…`,
  `docs/…`. Never commit directly to `main`.
- Commit style: `type(scope): summary` (lowercase summary), one logical
  change per commit. Every commit is **SSH-signed**.
- Open the PR as a **draft** while work is in progress; mark it ready only
  once every local gate and both CI jobs are green. PR bodies state what
  changed, why, and how it was verified, followed on their own lines by:
  - `Independent` (no other open PR conflicts with or is required by this
    one), or `Depends on #<n>` for a stacked PR;
  - `Touches: <top-level paths the diff changes>`.
- **No AI attribution anywhere**: no `Co-Authored-By` trailer, no "Generated
  with Claude Code" (or similar) footer, in any commit, PR title, PR body,
  or comment.
- The project lead reviews and squash-merges once CI is green; PR authors do
  not merge their own PRs.

## Licensing

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work, as defined in the Apache-2.0 license,
shall be licensed as in [README § License](README.md#license) —
Apache-2.0 — without any additional terms or conditions (inbound = outbound).
