# Math reference: identities and their tests

Every identity/claim below is paper §4 ("Rewind and Replay: An Updatable
Index PIR"), each stated exactly as in `paper/main/main.tex`, with a
one-line proof sketch and the test that checks it. This file starts with
§4 (`rrpir-uipir`); later sections append their own material rather than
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

### The per-cell rule `BE(θ)` (N1 R2): the stale-until-settled model

Each stale cell is rented (one multiply-add per `Rewind` that touches it) `θ − 1`
times, then settled (`n` multiply-adds, or price `θ` in units of rent) on the `θ`-th
touch; its cost is at most `2 − 1/θ` times the best offline schedule, per cell and
hence in total. The theorem is proved in the *stale-until-settled* model: a cell is
stale from its first change after its last settle until it is settled, whatever its
net change, and every query that would touch it if it were stale (every query, or
every query of its residue class) is a touch. The client keeps this model's
counters (`rrpir-uipir/src/settle.rs`) while `F` still drops cancelled entries: a
count is not reset when the entry cancels or returns, rent is paid only for cells in
`F`, and a cell due at zero is *retired* for free (nothing to patch). The real
client's rent-plus-settle cost is therefore at most the model's on the same
sequence. A rule that restarted the count on cancellation would be unbounded against
the optimum (a cell that keeps leaving and re-entering `F` would be rented for ever).

**Tested by**: `tests/cancellation.rs` (the leaving/re-entering family: settled by the
`θ`-th touch, `≤ θ − 1` rents per count),
`tests/break_even.rs::be_agrees_with_the_reference_simulator` (explicit per-cell
counters, with cancellations), `real_cost_is_dominated_by_the_model_and_the_model_is_competitive`,
`a_cancelled_cell_is_retired_for_free_and_restarts_after`.

## §3.2/§5 (incremental index PIR, `rrpir-iipir`)

Paper §3.2 states the IIPIR syntax; §5 states what the reduction from a UIPIR
preserves and costs. Notation continues from §4 above: `N̂` is the IIPIR's slot
count, `w` cells per record, `p` the plaintext modulus, `n` the LWE dimension.

### Batch validity and `⊥` (§3.2)

> An IIPIR has `N̂ ≥ N` slots, and an empty slot holds `⊥`, which `Setup`
> stores as the all-zero record and the client decodes back to `⊥`. An
> `insert` is then an `update` of an empty slot from `⊥` to a value, and a
> `delete` an `update` back to `⊥`, so an IIPIR needs no further algorithm.
> ... A batch of an IIPIR is valid if, applied in order, it inserts only into
> empty slots and updates or deletes only filled ones, and if no insert or
> update writes the all-zero record, which stands for `⊥`.

**Enforced by**: `IncServer::apply`'s single in-order dry run
(`crates/rrpir-iipir/src/server.rs`) over a cloned overlay of the free set
(`free_overlay: BTreeSet<u32>`) plus a `frontier` counter standing for the
unbounded run `N̂, N̂+1, …`: `Insert` allocates the overlay's minimum (or
extends `frontier`), `InsertAt` requires the slot below the batch's *starting*
capacity and present in the overlay, `Update`/`Delete` require it occupied
(`< frontier` and absent from the overlay); every insert/update value is
checked against `is_all_zero` (`crates/rrpir-iipir/src/lib.rs`).
Nothing in `self` changes until the whole batch — including any resize — has
been validated this way (ONR-005). `IncServer::setup` runs the same all-zero
check on every live initial record.

**Tested by**: `tests/batch_validity.rs::batch_validity_is_checked_in_order`
(insert→delete the same slot valid; delete→insert valid; update/delete of an
empty slot invalid; `InsertAt` into a filled slot invalid; a zero value
invalid; `InsertAt` beyond the starting capacity invalid),
`invalid_batch_changes_nothing`, `setup_rejects_all_zero_live_record`,
`decode_all_zero_as_bottom`.

### Theorem 5.1 (incremental from updatable)

> If `Π` is a `δ`-correct, `(T,ε)`-secure, and updatable UIPIR on `N̂` records,
> the reduction yields a `δ`-correct, `(T−O(M),ε)`-secure, and incremental
> IIPIR with `N̂` slots, where `M` is the work of checking and translating the
> adversary's batches.

**Proof.** By induction over the batches, the database of `Π` is always the
encoded database of the IIPIR, in which no live record is `0`. Correctness:
`Π`'s online phase returns the encoded record except with probability `δ`,
and decoding is the identity on live records and maps `0` to `⊥`. Security:
an adversary against the IIPIR becomes one against `Π` that encodes its
database, translates its batches, and forwards its challenges, in an
identical game. Incrementality: translating a batch of `τ` operations costs
`O(τw)`, and every other cost is `Π`'s.

**Enforced by**: the reduction reaches `rrpir-uipir` only through its public
API — `IncServer`/`IncClient` hold a *private* `inner: Server<S>`/`Client<S>`
and expose it only via `inner()`/`inner_mut()` (the latter for
direct drivers only; `TimeTravelClient` never exposes a mutable inner),
never reimplementing or
reaching past it — so "uses only the interface of a UIPIR" holds
structurally, not by convention (`crates/rrpir-iipir/CLAUDE.md`). Translation
is `IncServer::apply`'s dry run building one `rrpir_uipir::Update` per op
(`O(w)` each, so `O(τw)` total), applied through the *unchanged*
`Server::apply_batch`; decoding is `decode_bottom` (`crates/rrpir-iipir/src/lib.rs`,
identity except mapping the all-zero record to `None`).

**Tested by**: `tests/theorem_5_1.rs::theorem_5_1_matches_reference_model`
(proptest: random sequences of `Insert`/`InsertAt`/`Update`/`Delete`,
including re-inserts into slots freed earlier in the same run, both schemes,
toy `n`, checked against a plain-Rust reference model with no crypto) and
`theorem_5_1_matches_reference_model_deployed_n` (a fixed sequence at each
scheme's deployed LWE dimension, since correctness established only at a toy
dimension would leave `n`-dependent bugs unfound).

### Proposition 5.2 (resizing)

> Suppose inserts fill free slots in increasing order and that, when a batch
> has more inserts than there are empty slots, the server first runs `Setup`
> at capacity `2^m N̂` for the least `m ≥ 1` at which the batch is valid, with
> a fresh seed and every slot index kept, and every client downloads the new
> hint and moves its pin there. Then all resizes together cost `O(nw)` server
> work per insert, plus about one `Setup` on the initial database, and each
> client downloads one hint per resize.

**Proof.** A resize to capacity `N̂'` costs one `Setup`, `O(nN̂'w)` server
work. Capacities at least double, so all resizes together cost
`O(nN̂_last w)` for the last capacity `N̂_last`. By the choice of the least
`m`, more than `N̂_last/2` slots are live after the last resize, and they
number at most the initial live count plus the number of inserts.
"Capacity never shrinks: a client names a record by its slot, so slots cannot
move, and freed slots are reused."

**Enforced by**: `IncServer::apply`'s `least_doubling` computes exactly `m`
(the least `m ≥ 1` with `2^m·N̂ ≥ R`, `R` the final `frontier` — see the batch
validity section above for why `frontier` *is* `R`); the default
`ResizeMode::Rebuild` (`fn rebuild`) draws a fresh seed
(`rrpir_lwe::random_seed`), reads the current live records via the
flat-window identity (`inner.db().cells()[..old_capacity*w]` —
`rrpir_lwe::layout`'s module docs prove this slice *is* the record-major
array for every layout), and runs `rrpir_lwe::setup` at the new capacity with
the *same* `LweConfig`; the resulting `SetupPublic` is shipped as
`StreamItem::Resize`, which every `IncClient::apply` adopts via a fresh
`Client::new` — a scheduled pin move for every client (paper §6.3; see
`docs/design.md`). Capacity is tracked only as
`inner.params().layout().num_records()` and a `free: BTreeSet<u32>` that is
only ever extended, never reset, so it cannot shrink.

Unbounded resizing is conditional on the initial `plaintext_bits` having
noise margin for the largest row count a deployment will ever reach:
`meets_budget`'s bound is non-increasing in the row count (more rows sum more
noise), so a `plaintext_bits` fixed once at `setup` — never renegotiated,
since changing it would change the cell decomposition and break
record-named transcripts — is eventually too generous for a large enough
resize. `IncServer::apply` re-checks the same, fixed `plaintext_bits` against
the *new* geometry on every `Rebuild`/`AppendRows`
(`rrpir_lwe::meets_budget`), and rejects with `IipirError::CapacityExceedsParameters`
rather than building a `Setup`/growing rows that would silently decode
incorrectly more often than the deployment's target `κ` allows. This is the
designed limit of how far one deployment can grow, not a bug.

**Tested by**: `tests/prop_5_2.rs::prop_5_2_least_m_and_slots_kept`
(the least `m` and every pre-resize value still readable at its slot),
`prop_5_2_inserts_fill_smallest_free_slot_first`,
`prop_5_2_clients_follow_resize` (a client that only ever calls
`IncClient::apply` ends up agreeing with the server on every slot, old and
new), `prop_5_2_amortized_setup_work_is_o_nw_per_insert` (measured
`MutationOutcome::setup_work` over many single-insert batches, bounded
against `O(nw)` per insert), `capacity_never_shrinks`,
`simple_resize_resquares_layout` (`Simple`'s `ℓ` is recomputed fresh at the
new capacity, never carried over), `resize_respects_noise_budget` (a `κ` that
holds at the old capacity but not at the resize target is rejected, leaving
the server completely unchanged).

### Remark 5.3 (growing without a new hint)

> If `A` is expanded from its seed column by column, appending all-zero rows
> to `DB` leaves `A·DB` unchanged. A deployment whose parameters are fixed
> for a maximal number of rows from the start can therefore grow by
> appending empty rows, with no new hint and no new pin, sending only the
> part of the query that covers the rows in use. This suits FrodoPIR, whose
> rows are records; SimplePIR grows taller this way and still needs
> occasional resizes to stay near square.

**Enforced by**: `ResizeMode::AppendRows { max_rows }`'s `fn append_rows`
computes the row target `⌈N̂'/ℓ⌉`, errors with
`IipirError::GrowthExceedsMaxRows` if it exceeds the deployment's fixed
`max_rows` (the reason `plaintext_bits` was chosen the way it was), otherwise
calls only `rrpir_uipir::Server::grow_rows` — which zero-fills new rows and
leaves every hint (service or client) untouched, since `A·D` only gains rows
of zeros (`rrpir_lwe::Database::grow_rows`/`PublicMatrix::extend_to` —
`rrpir-lwe`/`rrpir-uipir`'s own guarantee, reused here unchanged) — and reports `StreamItem::Grow`, which
`IncClient::apply` folds in via `Client::grow_rows` (hint, pin, and `F`
untouched).

**Tested by**: `tests/remark_5_3.rs::remark_5_3_append_rows_keeps_hint_and_pin`
(hint bytes and pin identical before/after growth; both the newly-inserted
and the still-empty newly-available records decode correctly),
`append_rows_respects_max_rows`.

## §6 (time travel, `rrpir-timetravel`)

Paper §6 states Theorem 6.1: the construction of §4, or the IIPIR of §5
over it, pinned at `0`, with the full version archive and the as-of query
of Fig. 5, is a time-travel index PIR (Definition 3.6) for every retained
version, with the server's per-query cost unchanged from an ordinary
query at `cur`. `docs/time-travel.md` states the archive, Eq. (4), the
as-of identity and its proof, and Theorem 6.1 clause by clause, test by
test — this section only cross-links it, so the three math/design/
time-travel documents read as one set.

**Enforced by**: `TimeTravelClient<C: IndexReader>`
(`crates/rrpir-timetravel`), generic over the small `IndexReader` trait
(`version`, `pin`, `staleness`, `plaintext_bits`, `record_cells`,
`num_records`, `apply_transcript`, `read_at_pin`, `decode`) that both
`rrpir_uipir::Client<S>` (§4) and `rrpir_iipir::IncClient<S>` (§5)
implement — so the same code answers as-of queries over either one, with
no IIPIR-specific branch anywhere in `rrpir-timetravel`.

**Tested by**: `crates/rrpir-timetravel/tests/theorem_6_1.rs` and its
companions, against `rrpir-uipir::Client` (§4); `tests/over_iipir.rs`,
the same claim against `rrpir-iipir::IncClient` (§5) — `⊥` decoding at
every version, inserts/deletes/re-inserts into freed slots, and a resize
(Proposition 5.2) or an append-rows growth (Remark 5.3) inside the
retention window, since §6.3 identifies a resize as "a scheduled move for
every client" that `Rewind` follows immediately while `Replay` still uses
the archive, which names records rather than positions. See
`docs/time-travel.md` for the full statement and proof.
