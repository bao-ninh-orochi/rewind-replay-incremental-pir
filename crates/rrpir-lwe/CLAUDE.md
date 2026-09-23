# CLAUDE.md — rrpir-lwe

Purpose: the base LWE index-PIR layer both backends share — FrodoPIR
(ternary `s, e`) and SimplePIR (uniform `s`, discrete Gaussian `e`) as one
engine generic over `S: LweScheme`, per the paper's Fig. 3 (§4.1).

Planned modules (master plan §3.1): the scheme trait + `Frodo`/`Simple`;
`Layout`/`Database` (row-major `Vec<u32>` cells in `[0,p)`); `PublicMatrix`
(stored transposed as `A^T`, `ρ×n`, expanded column by column from a ChaCha20
seed so extending `ρ` keeps every earlier column); `Hint` (row-major `n×ω`);
samplers; the shared matvec kernel; `patch_hint` (entry-level, IKPIR
`TouchedRuns`); `pir_params` (noise-budget parameter selection).

Invariants to keep:
- Cells are `u32` in `[0,p)`; a signed difference `γ` is `i32`, mapped into
  `Z_q` only where Remark 4.2 requires it — never reduced mod `p`.
- Randomness is always injected (`&mut impl RngCore + CryptoRng`), never
  seeded internally — tests need bit-reproducible ChaCha20 streams.
- `setup_parallel` must be bit-identical to `setup`, tested explicitly.
- No `unsafe`; measured (non-`_parallel`) code stays single-threaded, non-SIMD.
