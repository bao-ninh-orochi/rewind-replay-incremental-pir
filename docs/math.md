# Math reference: identities and their tests

Every identity/claim below is paper §4 ("Rewind and Replay: An Updatable
Index PIR"), each stated exactly as in `paper/main/main.tex`, with a
one-line proof sketch and the test that checks it. This file starts with
§4 (`rrpir-uipir`, S2); later steps append their own sections rather than
duplicating this one.

Notation: `D_t` is the processed database after `t` batches (`D_0` from
`Setup`); `t̄` is the pin; `F = D_cur − D_{t̄}`, computed over `Z`; `qu` is a
query vector over `Z_q`; `p` the plaintext modulus, always a power of two
in this codebase.

## Lemma 4.1 (`Rewind`)

> For every `qu ∈ Z_q^ρ` and all `D, D' ∈ [0,p)^{ρ×ω}` with integer
> difference `F = D' − D`, `Rewind(qu, F, qu·D') = qu·D`.

**Proof.** `qu·D' − qu·F = qu·(D' − F) = qu·D` in `Z_q^ω`, by linearity of
matrix–vector multiplication over `Z_q`. `Rewind` computes exactly the
left-hand side, one `(row, col)` term at a time.

**Enforced by**: `rewind::rewind` (`crates/rrpir-uipir/src/rewind.rs`) —
subtracts `qu[row(j)]·F[j][κ]` from `ans[col(j,κ)]` for every nonzero
`F[j][κ]`, which is exactly `ans' − qu·F`.

**Tested by**: `tests/lemma_4_1.rs::rewind_identity_any_query` (proptest:
arbitrary `qu` — uniform over all of `u32`, not only what `Query` would
produce — arbitrary batches, both `ℓ=1` and `ℓ=3` with a partial last row,
checked against an independent reference matvec); `restricted_equals_full_on_record_cols`
(the client-side optimisation, restricting to `cols(i)`, agrees with the
full identity exactly on those columns).

## Remark 4.2 (why over `Z`)

> If the client kept `F mod p = F + pK` for a `0/1` matrix `K`, `Rewind`
> would return `qu·D_{t̄} − p·qu·K`, and decoding would pick up
> `p·sA·K`, which is pseudorandom wherever `K ≠ 0`.

**Enforced by**: `Staleness` never reduces a delta mod `p`
(`crates/rrpir-uipir/src/staleness.rs`); every accumulated value is checked
to stay in `(−p,p)` as a signed `i32`, exactly (Remark 4.2's invariant that
`F` always equals `D_cur − D_{t̄}` over `Z`).

**Tested by**: `tests/remark_4_2.rs::mod_p_staleness_breaks_decoding` — two
clients share one query/answer pair, one folding in the true transcript and
the other the same entries with every negative `γ` replaced by `γ+p` (`F
mod p`); the corrupted one demonstrably fails to decode the true current
record.

## Lemma 4.3 (`Replay`)

> For `F = D' − D` and every `v ∈ [0,p)^w`, `Replay(i,v,F) = D'[i]` if and
> only if `v = D[i]`.

**Proof.** `D'[i] = D[i] + F[i]` over `Z`, and `v ↦ v + F[i] mod p` is a
bijection of `[0,p)^w` (adding a fixed vector mod `p`, componentwise).

**Enforced by**: `replay::replay` (`crates/rrpir-uipir/src/replay.rs`) —
`v[κ] ↦ (v[κ] + F[i][κ]) mod p`, `p` a power of two, so the reduction is a
bit-mask.

**Tested by**: `tests/lemma_4_3.rs::replay_is_a_bijection` (exhaustive over
small `[0,p)^w`, confirms injectivity, hence bijectivity on a finite set of
equal domain/codomain size); `replay_recovers_new_record_iff_old_is_correct`
(the "iff" checked in both directions against arbitrary `D[i]`, `D'[i]`,
and a candidate `v`).

## Theorem 4.4 (correctness)

> If the base scheme is `δ`-correct on `N` records, the construction is a
> `δ`-correct UIPIR. More precisely, for every `DB_0`, sequence of
> batches, and index `i`, the online phase outputs `DB_k[i]` exactly when
> the base scheme, with the same randomness, would decode `i` correctly on
> `DB_0`.

**Proof.** `DBMutation` is deterministic, so `D_k` is fixed by `DB_0` and
the batches; the net changes over batches `1..k` telescope to
`F = D_k − D_0`. By Lemma 4.1, `Rewind` outputs `Answer(qu, D_0)`
regardless of `F` (hence regardless of the batches, even adversarial ones
computed from `qu`), so the base scheme's own noise term is exactly what
`Recover` sees; by Lemma 4.3, `Replay` then recovers `DB_k[i]` exactly when
that decode succeeded.

**Enforced by**: `Client::finish` = `rewind_restricted` (Lemma 4.1) then
`rrpir_lwe::recover` then `replay::replay` (Lemma 4.3), composed with no
extra randomness in between.

**Tested by**: `tests/theorem_4_4.rs::rewound_answer_equals_answer_at_pin_bit_for_bit`
(the rewound `Answer` equals a fresh `Answer(qu, D_0)` bit for bit, for the
exact query the server answered against the *mutated* database);
`decoding_fails_iff_base_fails_at_pin` (parameters forced into frequent
failure so the check is non-vacuous over 300 trials); `adversarial_mutations_after_seeing_the_query`
(a batch whose values are computed from `qu` itself still decodes exactly
like a mutation-free control run); `correct_after_many_batches_deployed_n`
(end-to-end, both schemes, deployed LWE dimension, 50 interleaved random
batches and queries, every answer equal to `DB_k[i]`).

## Theorem 4.5 (security)

> If the base scheme is `(T,ε)`-secure, the construction is
> `(T′, Qε/2)`-secure against `Q`-challenge-query adversaries.

**Proof.** The client's only message is `qu`, which depends on neither `D`
nor the mutations (§3.1's independence fact, extended: `Client::query`
reads only `params`/`matrix`); a reduction answers the mutation oracle
itself (it holds `D`) and hybridizes over the `Q` challenges.

This is a security reduction, not a computable identity — there is no unit
test for a cryptographic proof. What *is* tested is the structural
precondition the proof leans on: `tests/independence.rs::query_independent_of_mutations`
(byte-identical queries under the same randomness, regardless of mutation
history or pin state) and `tests/placement.rs::pin_leaks_only_via_server_side`
(the plain query path never carries the pin either).

## Proposition 4.6 (updatability)

> For a batch of `τ` operations, `DBMutation` takes `O(τw)`, `trans` has at
> most `τw` entries, `StalenessUpdate` takes `O(|trans|)`; `F` has at most
> `c` entries, `Rewind` costs at most `c` multiply-adds, `Replay` costs `w`
> additions; and, under a hint-size condition, the scheme stays
> non-trivial while `c` is a `1/poly(λ)` fraction of the cells.

**Enforced by**: `NetChangeTracker` (one `BTreeMap` entry per touched
cell); `Staleness`'s incrementally maintained `support()`; `rewind`/
`rewind_restricted`'s per-entry loop; `replay`'s fixed-length output.

**Tested by**: `tests/prop_4_6.rs::transcript_at_most_tau_w_entries`,
`staleness_at_most_c_entries`, `rewind_at_most_c_multiply_adds` (checked as
an exact equality, `ops == support()`, which implies the paper's "at
most"), `replay_touches_w_cells`.

## §8.2 (moving the pin): the break-even rule

Not a numbered theorem — a heuristic the paper states without a proven
competitive ratio in general, but with three specific bounds it does state
and this crate tests directly against `PinPolicy::BreakEven`:

- "never fires before `n` queries while no changed cell returns to its
  pinned value" — `tests/policy.rs::break_even_never_fires_before_n_queries_if_no_cell_returns`.
- "fires after about `2n` when one new cell changes per query" — exactly
  `2n−1`, `tests/policy.rs::break_even_fires_after_2n_minus_1_with_one_new_cell_per_query`.
- "for a single changed cell the rule is 2-competitive" —
  `tests/policy.rs::break_even_is_2_competitive_for_a_single_cell`.
