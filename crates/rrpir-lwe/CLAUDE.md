# CLAUDE.md — rrpir-lwe

Purpose: the base LWE index-PIR layer both backends share — FrodoPIR
(ternary `s, e`) and SimplePIR (uniform `s`, discrete Gaussian `e`) as one
engine generic over `S: LweScheme`, per the paper's Fig. 3 (§4.1).

Status: implemented.

## File map

```
src/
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
```

Ported from IKPIR (`orochi-network/IKPIR` @ `fcfb2b5`); every ported file
says so in its header, and `NOTICE` lists them. The central simplification
over IKPIR: one `Layout` (not two backends' separate reshape logic) means
`pir.rs` implements `Setup`/`Query`/`Answer`/`Recover` once for both
schemes, and `Database::from_records` is a plain zero-padded copy (record
`i`'s flat window `[i·w,(i+1)·w)` coincides with `(row(i),cols(i))` for
every `ℓ` — proved in `layout.rs`'s module docs).

Invariants to keep:
- Cells are `u32` in `[0,p)`; a signed difference `γ` is `i32`, mapped into
  `Z_q` only where Remark 4.2 requires it — never reduced mod `p`.
- Randomness is always injected (`&mut impl RngCore + CryptoRng`), never
  seeded internally — tests need bit-reproducible ChaCha20 streams.
- `setup_parallel` must be bit-identical to `setup`, tested explicitly.
- No `unsafe`; measured (non-`_parallel`) code stays single-threaded, non-SIMD.
- The public seed is 32 bytes (`ChaCha20Rng::from_seed` directly — no
  16-byte-padding step; IKPIR's seed is 16 bytes, zero-padded to 32).
- `record`/`record_mut` on `Database`, and `repair_prepared`, panic on an
  out-of-range index/delta rather than returning `LweError` — documented as
  an internal invariant (the caller's own already-validated `Layout`/prior
  `patch_hint` call), not a caller-input boundary. The validated boundary
  for an untrusted record index is `query`.
