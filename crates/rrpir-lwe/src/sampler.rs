// PORTED-FROM: IKPIR crates/ikpir-common/src/backend/frodo/sampler.rs @ fcfb2b5 (Apache-2.0)
// PORTED-FROM: IKPIR crates/ikpir-common/src/backend/simple/sampler.rs @ fcfb2b5 (Apache-2.0)
// Changed: `sample_a`/`sample_a_parallel` (identical in both IKPIR files)
// are de-duplicated into one `sample_public_matrix`/`_parallel` pair here;
// the 32-byte `Seed` this crate uses is passed to `ChaCha20Rng::from_seed`
// directly (IKPIR's 16-byte seed is zero-padded to 32 first); the
// generic samplers take `R: rand::CryptoRng + ?Sized` (rand 0.10's
// `CryptoRng` already requires `Rng`, replacing IKPIR's `RngCore` bound —
// see `S1-lwe.impl.md`'s pre-flight notes for the rand-0.10 API check).

//! Deterministic sampling primitives: the public matrix expansion, and the
//! secret/error distributions of both schemes.
//!
//! # Purpose
//!
//! Two families of sampler, both keyed by ChaCha20:
//!
//! - [`sample_public_matrix`] / [`sample_public_matrix_parallel`] expand
//!   `A^T` (paper §4.1: `A ∈ Z_q^{n×ρ}` from a public seed `β`, stored here
//!   transposed — see [`crate::pir::PublicMatrix`]) from the 32-byte public
//!   seed. Same seed and shape always give byte-identical output — this is
//!   what lets a client re-derive `A` from the seed alone, and what makes
//!   [`crate::pir::expand_public_matrix_parallel`] safe to use anywhere the
//!   reference [`crate::pir::expand_public_matrix`] would do.
//! - [`sample_ternary`] (`χ_s = χ_e` for `Frodo`), [`sample_uniform`]
//!   (`χ_s` for `Simple`), and [`sample_discrete_gaussian`] (`χ_e` for
//!   `Simple`) draw the LWE secret/error from a caller-supplied RNG —
//!   production passes the OS-seeded [`rand::rng`], tests pass a seeded
//!   `ChaCha20Rng` so Theorem 4.4-style "same randomness" statements are
//!   testable bit for bit.
//!
//! # Design / architecture
//!
//! `sample_public_matrix_parallel` exploits `ChaCha20Rng`'s seekability
//! (`set_word_pos`): worker `t`, owning output words `[o, o+len)`, seeds
//! its own `ChaCha20Rng` from the same seed, seeks to word `o`, and fills
//! its slice — reproducing exactly the words the sequential version would
//! have written there. This is also the primitive Remark 5.3 relies on:
//! expanding more rows never touches the words already computed for fewer
//! rows, so `A^T`'s row-major layout is prefix-stable in `ρ`
//! (`public_matrix_prefix_stable`, and [`crate::pir::PublicMatrix::extend_to`]).
//!
//! [`sample_discrete_gaussian`] is a table rejection sampler modeled on the
//! canonical SimplePIR reference (`ahenzinger/simplepir`, `pir/gauss.go`):
//! see its doc comment for the algorithm.
//!
//! # Complexity
//!
//! `sample_public_matrix{,_parallel}`: `O(rows·lwe_dim)` ChaCha20 words.
//! `sample_ternary`/`sample_uniform`: `O(len)` PRG outputs.
//! `sample_discrete_gaussian`: `O(len)` PRG outputs in expectation (the
//! table rejection loop takes `≈16` iterations at `σ=6.4`; see its doc
//! comment).
//!
//! # Related files
//!
//! - [`crate::parallel`] — the scoped-thread fan-out
//!   `sample_public_matrix_parallel` uses.
//! - [`crate::scheme`] — `LweScheme::sample_secret`/`sample_error` dispatch
//!   here.
//! - [`crate::pir`] — `expand_public_matrix{,_parallel}` call the matrix
//!   samplers.

use crate::parallel;
use rand::{CryptoRng, Rng, SeedableRng};
use rand_chacha::ChaCha20Rng;

/// Expand the public matrix `A^T` in row-major shape `(rows × lwe_dim)`
/// from a 32-byte seed: row `r` is ChaCha20 keystream words
/// `[r·lwe_dim, (r+1)·lwe_dim)`.
///
/// # Arguments
///
/// - `seed` — 32-byte public seed `β`.
/// - `rows` — `ρ`, the number of rows to expand.
/// - `lwe_dim` — `n`, the LWE dimension.
///
/// # Returns
///
/// `Vec<u32>` of length `rows·lwe_dim`. Determinism: the same
/// `(seed, rows, lwe_dim)` always produces byte-identical output, and (by
/// construction of the keystream) the first `r·lwe_dim` words are the same
/// regardless of how many rows are requested — Remark 5.3's prefix
/// stability.
///
/// # Complexity
///
/// `O(rows·lwe_dim)` ChaCha20 outputs.
pub(crate) fn sample_public_matrix(seed: &[u8; 32], rows: u32, lwe_dim: u32) -> Vec<u32> {
    let len = (rows as usize)
        .checked_mul(lwe_dim as usize)
        .expect("public matrix dimensions overflow usize");
    let mut rng = ChaCha20Rng::from_seed(*seed);
    let mut out = vec![0u32; len];
    for cell in &mut out {
        *cell = rng.next_u32();
    }
    out
}

/// Multi-threaded twin of [`sample_public_matrix`] — **byte-identical**
/// output, spread over [`parallel::setup_threads`] workers by seeking each
/// worker's `ChaCha20Rng` to its own word offset.
///
/// Falls back to [`sample_public_matrix`] on a single core or below
/// [`parallel::PAR_MIN_WORDS`].
///
/// # Complexity
///
/// Same `O(rows·lwe_dim)` ChaCha20 words as [`sample_public_matrix`],
/// spread over [`parallel::setup_threads`] workers.
pub(crate) fn sample_public_matrix_parallel(seed: &[u8; 32], rows: u32, lwe_dim: u32) -> Vec<u32> {
    let len = (rows as usize)
        .checked_mul(lwe_dim as usize)
        .expect("public matrix dimensions overflow usize");
    let threads = parallel::setup_threads();
    if threads <= 1 || len < parallel::PAR_MIN_WORDS {
        return sample_public_matrix(seed, rows, lwe_dim);
    }

    let mut out = vec![0u32; len];
    let chunk = parallel::balanced_chunk_len(len, parallel::CHACHA_BUFFER_WORDS, threads);
    parallel::par_chunks_mut(&mut out, chunk, |offset, part| {
        let mut rng = ChaCha20Rng::from_seed(*seed);
        rng.set_word_pos(offset as u128);
        for cell in part {
            *cell = rng.next_u32();
        }
    });
    out
}

/// Sample `count` further keystream words starting at word offset
/// `word_offset` of the same seed's ChaCha20 stream.
///
/// Used by [`crate::pir::PublicMatrix::extend_to`] to grow an
/// already-expanded public matrix by sampling only the *new* rows,
/// without recomputing the ones already held (Remark 5.3: the new words
/// are exactly the ones [`sample_public_matrix`] would have produced at
/// those positions, by the same seek argument as
/// [`sample_public_matrix_parallel`]).
///
/// # Complexity
///
/// `O(count)` ChaCha20 outputs.
pub(crate) fn sample_public_matrix_from(
    seed: &[u8; 32],
    word_offset: u128,
    count: usize,
) -> Vec<u32> {
    let mut rng = ChaCha20Rng::from_seed(*seed);
    rng.set_word_pos(word_offset);
    let mut out = vec![0u32; count];
    for cell in &mut out {
        *cell = rng.next_u32();
    }
    out
}

/// Fill `dst` with uniform ternary `{-1, 0, +1}` samples (`Frodo`'s
/// `χ_s = χ_e`).
///
/// `-1` is encoded as `u32::MAX` (wraparound), so the ternary secret/error
/// arithmetic is exact `Z_{2^32}` arithmetic with no sign-extension step.
///
/// # Design
///
/// Draws 2 bits at a time from the RNG and rejects `0b11`, so the three
/// remaining outcomes are equiprobable — trades ~25% of the PRG bandwidth
/// for unbiased sampling.
///
/// # Complexity
///
/// Expected `O(dst.len())` `u32` PRG outputs (each yields up to 16
/// accepted samples before a fresh word is drawn).
pub(crate) fn sample_ternary<R: CryptoRng + ?Sized>(rng: &mut R, dst: &mut [u32]) {
    let mut idx = 0;
    while idx < dst.len() {
        let mut word = rng.next_u32();
        for _ in 0..16 {
            if idx == dst.len() {
                return;
            }
            match word & 0b11 {
                0 => {
                    dst[idx] = 0;
                    idx += 1;
                }
                1 => {
                    dst[idx] = 1;
                    idx += 1;
                }
                2 => {
                    dst[idx] = u32::MAX; // -1 mod 2^32
                    idx += 1;
                }
                _ => { /* 0b11: reject */ }
            }
            word >>= 2;
        }
    }
}

/// Fill `dst` with uniform `Z_q` samples (`Simple`'s `χ_s`).
///
/// `next_u32` is already uniform on `0..=2^32-1`, so this is a plain fill,
/// no rejection needed.
///
/// # Complexity
///
/// `O(dst.len())` PRG outputs.
pub(crate) fn sample_uniform<R: CryptoRng + ?Sized>(rng: &mut R, dst: &mut [u32]) {
    for cell in dst.iter_mut() {
        *cell = rng.next_u32();
    }
}

/// Fill `dst` with true discrete-Gaussian samples `D_σ` over `ℤ`
/// (`P(X=x) ∝ exp(-x²/(2σ²))`), encoded as two's-complement `u32`
/// (`Simple`'s `χ_e`, default `σ = 6.4`, SimplePIR §4.2).
///
/// # Algorithm
///
/// A table rejection sampler modeled on the canonical SimplePIR reference
/// (`ahenzinger/simplepir`, `pir/gauss.go`). The support is cut to
/// `x ∈ [-t,t]`, `t = ⌈20σ⌉` (truncated mass `≈ e^{-t²/(2σ²)} ≈ e^{-200}`
/// at `σ=6.4`, negligible against any `2^-κ`-scale correctness target).
/// An acceptance-weight table `w[0]=1/2`, `w[x]=exp(-x²/(2σ²))` for
/// `1≤x≤t` is built once per call (the halved `w[0]` compensates for `+0`
/// and `-0` collapsing to the single value `0`). Each output draws an
/// unbiased magnitude `x ← Uniform{0,…,t}` (rejection sampling on
/// `next_u64`, never plain modulo, to avoid modulo bias) and
/// `y ← Uniform[0,1)`, accepting `x` iff `y < w[x]`, then negates the
/// accepted magnitude with probability `1/2`. Expected `≈(t+1)/(σ√(π/2))
/// ≈16` accept/reject iterations at `σ=6.4`.
///
/// # Complexity
///
/// `O(dst.len())` PRG outputs in expectation (`≈16` `u64` draws per
/// output at `σ=6.4`).
pub(crate) fn sample_discrete_gaussian<R: CryptoRng + ?Sized>(
    rng: &mut R,
    sigma: f64,
    dst: &mut [u32],
) {
    debug_assert!(sigma > 0.0 && sigma.is_finite());
    if dst.is_empty() {
        return;
    }

    let t = (20.0 * sigma).ceil() as usize;
    let two_sigma_sq = 2.0 * sigma * sigma;
    let mut weights = Vec::with_capacity(t + 1);
    weights.push(0.5);
    weights.extend((1..=t).map(|x| (-((x * x) as f64) / two_sigma_sq).exp()));

    // Unbiased magnitude draw via rejection: `next_u64() % base` alone is
    // biased whenever `base` does not divide 2^64, so reject draws >=
    // `zone` (the largest multiple of `base` fitting in a u64); the
    // remaining range is then exactly uniform mod `base`.
    let base = (t as u64) + 1;
    let zone = u64::MAX - (u64::MAX % base);

    for cell in dst.iter_mut() {
        let magnitude = loop {
            let candidate = loop {
                let u = rng.next_u64();
                if u < zone {
                    break (u % base) as usize;
                }
            };
            let y = uniform_unit(rng);
            if y < weights[candidate] {
                break candidate;
            }
        };
        let negate = rng.next_u64() & 1 == 1;
        let signed = if negate {
            -(magnitude as i32)
        } else {
            magnitude as i32
        };
        *cell = signed as u32;
    }
}

/// Draw a uniform `[0,1)` `f64` from `rng`, using the high 53 bits of one
/// `next_u64` for full mantissa precision.
#[inline]
fn uniform_unit<R: CryptoRng + ?Sized>(rng: &mut R) -> f64 {
    let u = rng.next_u64() >> 11; // 53 bits
    (u as f64) * (1.0_f64 / (1u64 << 53) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LWE_DIM: u32 = 64;

    #[test]
    fn public_matrix_deterministic() {
        let seed = [0x42u8; 32];
        let a1 = sample_public_matrix(&seed, 4, LWE_DIM);
        let a2 = sample_public_matrix(&seed, 4, LWE_DIM);
        assert_eq!(a1, a2);
        assert_eq!(a1.len(), (4 * LWE_DIM) as usize);
    }

    /// Remark 5.3: the matrix for `rows` is a prefix of the matrix for
    /// `rows' > rows`.
    #[test]
    fn public_matrix_prefix_stable() {
        let seed = [0x77u8; 32];
        let small = sample_public_matrix(&seed, 5, LWE_DIM);
        let large = sample_public_matrix(&seed, 12, LWE_DIM);
        assert_eq!(&large[..small.len()], &small[..]);
    }

    /// The optimized path is byte-identical to the reference, at a shape
    /// exceeding the parallel threshold so the fan-out actually runs.
    #[test]
    fn parallel_expansion_bit_identical() {
        let seed = [0x5Au8; 32];
        let rows = 256u32;
        let lwe_dim = 1100u32;
        assert!(
            (rows as usize) * (lwe_dim as usize) >= parallel::PAR_MIN_WORDS,
            "test shape must exceed the parallel threshold"
        );
        assert_eq!(
            sample_public_matrix_parallel(&seed, rows, lwe_dim),
            sample_public_matrix(&seed, rows, lwe_dim)
        );
    }

    /// Pins the primitive `sample_public_matrix_parallel` rests on: a
    /// fresh RNG seeked to word `o` reproduces the sequential stream at
    /// `o`, at chunk lengths on and off the 64-word buffer boundary.
    #[test]
    fn chacha_seek_reproduces_stream_at_every_chunking() {
        let seed = [0xC3u8; 32];
        let expected = sample_public_matrix(&seed, 8, 512);
        for chunk in [1usize, 15, 16, 63, 64, 100, 4096, 9000] {
            let mut got = vec![0u32; expected.len()];
            for (i, part) in got.chunks_mut(chunk).enumerate() {
                let mut rng = ChaCha20Rng::from_seed(seed);
                rng.set_word_pos((i * chunk) as u128);
                for cell in part {
                    *cell = rng.next_u32();
                }
            }
            assert_eq!(got, expected, "chunk={chunk}");
        }
    }

    #[test]
    fn sample_public_matrix_from_continues_the_same_stream() {
        let seed = [0x64u8; 32];
        let full = sample_public_matrix(&seed, 20, LWE_DIM);
        let offset = 7 * LWE_DIM as u128;
        let tail = sample_public_matrix_from(&seed, offset, 13 * LWE_DIM as usize);
        assert_eq!(tail, full[(7 * LWE_DIM) as usize..]);
    }

    #[test]
    fn ternary_is_uniform_on_three_values() {
        let n = 100_000usize;
        let mut rng = ChaCha20Rng::from_seed([0xABu8; 32]);
        let mut dst = vec![0u32; n];
        sample_ternary(&mut rng, &mut dst);

        for &v in &dst {
            assert!(v == 0 || v == 1 || v == u32::MAX);
        }

        let count_zero = dst.iter().filter(|&&x| x == 0).count();
        let count_one = dst.iter().filter(|&&x| x == 1).count();
        let count_neg = dst.iter().filter(|&&x| x == u32::MAX).count();
        let sigma = ((2.0 * n as f64) / 9.0).sqrt();
        let lo = 5.0f64.mul_add(-sigma, n as f64 / 3.0) as usize;
        let hi = 5.0f64.mul_add(sigma, n as f64 / 3.0) as usize;
        for (name, count) in [("zero", count_zero), ("one", count_one), ("neg", count_neg)] {
            assert!(
                (lo..=hi).contains(&count),
                "{name} count {count} out of [{lo},{hi}]"
            );
        }
    }

    #[test]
    fn uniform_is_full_range() {
        let mut rng = ChaCha20Rng::from_seed([0x99u8; 32]);
        let mut dst = vec![0u32; 20_000];
        sample_uniform(&mut rng, &mut dst);
        let mean: f64 = dst.iter().map(|&x| x as f64).sum::<f64>() / dst.len() as f64;
        let expected = (1u64 << 31) as f64;
        let sigma_mean = (1u64 << 32) as f64 / 12.0_f64.sqrt() / (dst.len() as f64).sqrt();
        assert!((mean - expected).abs() < 5.0 * sigma_mean);
    }

    /// Mean ≈ 0, variance ≈ σ² over a moderate sample.
    #[test]
    fn gaussian_moments() {
        let sigma = 6.4_f64;
        let n = 20_000usize;
        let mut rng = ChaCha20Rng::from_seed([0xCDu8; 32]);
        let mut dst = vec![0u32; n];
        sample_discrete_gaussian(&mut rng, sigma, &mut dst);

        let signed: Vec<f64> = dst.iter().map(|&x| (x as i32) as f64).collect();
        let mean: f64 = signed.iter().sum::<f64>() / n as f64;
        let var: f64 = signed.iter().map(|&x| (x - mean).powi(2)).sum::<f64>() / n as f64;

        let mean_se = sigma / (n as f64).sqrt();
        assert!(mean.abs() < 5.0 * mean_se, "mean={mean}");
        let var_se = sigma * sigma * (2.0 / n as f64).sqrt();
        assert!((var - sigma * sigma).abs() < 5.0 * var_se, "var={var}");
    }

    /// The empirical law's shape matches `D_σ`: `ln(c[x]/c[0])` tracks
    /// `-x²/(2σ²)`, and the distribution is symmetric.
    #[test]
    fn gaussian_matches_law() {
        let sigma = 6.4_f64;
        let t = (20.0 * sigma).ceil() as i64;
        let n = 200_000usize;
        let mut rng = ChaCha20Rng::from_seed([0x55u8; 32]);
        let mut dst = vec![0u32; n];
        sample_discrete_gaussian(&mut rng, sigma, &mut dst);

        let idx = |x: i64| (x + t) as usize;
        let mut counts = vec![0u64; (2 * t + 1) as usize];
        for &raw in &dst {
            let x = i64::from(raw as i32);
            counts[idx(x)] += 1;
        }
        let c = |x: i64| counts[idx(x)] as f64;

        let bound = (2.0 * sigma) as i64;
        for x in 1..=bound {
            let expected = -((x * x) as f64) / (2.0 * sigma * sigma);
            let observed_pos = (c(x) / c(0)).ln();
            let observed_neg = (c(-x) / c(0)).ln();
            assert!(
                (observed_pos - expected).abs() <= 0.15,
                "x={x}: {observed_pos} vs {expected}"
            );
            assert!(
                (observed_neg - expected).abs() <= 0.15,
                "x=-{x}: {observed_neg} vs {expected}"
            );
            let diff = (c(x) - c(-x)).abs();
            let se = (c(x) + c(-x)).sqrt();
            assert!(
                diff <= 6.0 * se,
                "asymmetry at x={x}: diff={diff} 6*se={}",
                6.0 * se
            );
        }
    }

    #[test]
    fn gaussian_support_is_bounded() {
        let sigma = 6.4_f64;
        let t = (20.0 * sigma).ceil() as i32;
        let mut rng = ChaCha20Rng::from_seed([0x11u8; 32]);
        let mut dst = vec![0u32; 50_000];
        sample_discrete_gaussian(&mut rng, sigma, &mut dst);
        for &raw in &dst {
            assert!((raw as i32).abs() <= t);
        }
    }
}
