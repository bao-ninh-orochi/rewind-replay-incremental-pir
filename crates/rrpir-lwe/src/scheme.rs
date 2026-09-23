//! [`LweScheme`] — the trait parameterising the one engine over FrodoPIR
//! and SimplePIR.
//!
//! # Purpose
//!
//! Paper §4.1, footnote: "SimplePIR stores records in columns and
//! multiplies on the right; we use FrodoPIR's orientation for both
//! schemes." Once both schemes share an orientation, they differ from
//! each other in exactly four things: the row-packing factor `ℓ`, the
//! secret distribution `χ_s`, the error distribution `χ_e`, and the noise
//! tail bound used to pick `plaintext_bits`. `LweScheme` names those four
//! differences; every algorithm in [`crate::pir`] is written once, generic
//! over `S: LweScheme`.
//!
//! # Design / architecture
//!
//! `Frodo` and `Simple` are zero-sized witness types (no runtime cost;
//! `S::CONST` and `S::method()` resolve at compile time, so
//! `setup::<Frodo>` and `setup::<Simple>` monomorphise into two ordinary
//! functions with no dynamic dispatch — "avoid dynamic dispatch on hot
//! paths" per `CONTRIBUTING.md`).
//!
//! Ported from IKPIR's two backends' parameter/sampler modules
//! (`backend/{frodo,simple}/{params,sampler}.rs`), unified: IKPIR
//! duplicates `server_setup`/`client_query`/`server_answer`/
//! `client_decode` almost verbatim per backend and varies only the pieces
//! this trait now names.
//!
//! # Related files
//!
//! - `sampler` (crate-internal) — the concrete sampling routines
//!   `sample_secret`/`sample_error` delegate to.
//! - [`crate::noise`] — the concrete tail-bound formulas
//!   `log2_cell_failure_bound` delegates to.
//! - [`crate::layout::Layout::for_scheme`] — consumes `records_per_row`.

use crate::noise;
use crate::sampler;

/// The four ways FrodoPIR and SimplePIR differ, once both are written in
/// FrodoPIR's orientation (paper §4.1 footnote).
///
/// `Copy + Default + Send + Sync + Debug + 'static` so `Frodo`/`Simple`
/// cost nothing to pass around and can be used as a type parameter
/// anywhere a bound needs `S: LweScheme` alone (e.g. inside a `Vec<S>` in
/// a future caller, or across a thread boundary in the crate-internal
/// `parallel` module's scoped fan-out).
pub trait LweScheme: Copy + Default + Send + Sync + core::fmt::Debug + 'static {
    /// Short, lowercase name (`"frodo"` or `"simple"`) — for CSV columns
    /// and error/debug messages in this crate's consumers.
    const NAME: &'static str;

    /// The scheme's default 128-bit-security LWE dimension `n` (ADPS16
    /// core-SVP estimate, master plan §5 / `docs/parameters.md`).
    const DEFAULT_LWE_DIM: u32;

    /// `ℓ`, records packed per row, for `N̂` records of `w` cells.
    ///
    /// `Frodo` returns the constant `1` (a record is a row). `Simple`
    /// returns `max(1, round(√(N̂/w)))` (IKPIR's `reshape_dims`'s `k`),
    /// which keeps `D` near square.
    fn records_per_row(num_records: u32, record_cells: u32) -> u32;

    /// Fill `out` with a fresh secret `s ~ χ_s^{out.len()}`.
    fn sample_secret<R: rand::CryptoRng + ?Sized>(rng: &mut R, out: &mut [u32]);

    /// Fill `out` with a fresh error `e ~ χ_e^{out.len()}`.
    fn sample_error<R: rand::CryptoRng + ?Sized>(rng: &mut R, out: &mut [u32]);

    /// `log2` of this scheme's per-cell decode-failure tail bound, at `rows`
    /// terms (the length of the noise sum a decode adds up) and plaintext
    /// width `plaintext_bits`. See [`crate::noise`] for the derivations.
    fn log2_cell_failure_bound(rows: u32, plaintext_bits: u32) -> f64;
}

/// FrodoPIR: `ℓ=1`, uniform-ternary secret and error.
///
/// Zero-sized; all behaviour is in the [`LweScheme`] impl below.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frodo;

impl LweScheme for Frodo {
    const NAME: &'static str = "frodo";
    /// 128-bit security, ADPS16 core-SVP (master plan §5).
    const DEFAULT_LWE_DIM: u32 = 1566;

    fn records_per_row(_num_records: u32, _record_cells: u32) -> u32 {
        1
    }

    fn sample_secret<R: rand::CryptoRng + ?Sized>(rng: &mut R, out: &mut [u32]) {
        sampler::sample_ternary(rng, out);
    }

    fn sample_error<R: rand::CryptoRng + ?Sized>(rng: &mut R, out: &mut [u32]) {
        sampler::sample_ternary(rng, out);
    }

    fn log2_cell_failure_bound(rows: u32, plaintext_bits: u32) -> f64 {
        noise::frodo_log2_tail(rows, plaintext_bits)
    }
}

/// SimplePIR: `ℓ = max(1,round(√(N̂/w)))`, uniform secret, discrete
/// Gaussian error (`σ = 6.4`, SimplePIR §4.2).
///
/// Zero-sized; all behaviour is in the [`LweScheme`] impl below.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Simple;

impl Simple {
    /// Discrete-Gaussian error width, SimplePIR §4.2's default. Lives here
    /// (not on the [`LweScheme`] trait) because `Frodo`'s error
    /// distribution has no comparable width parameter.
    pub const SIGMA: f64 = 6.4;
}

impl LweScheme for Simple {
    const NAME: &'static str = "simple";
    /// 128-bit security, ADPS16 core-SVP (master plan §5).
    const DEFAULT_LWE_DIM: u32 = 1275;

    fn records_per_row(num_records: u32, record_cells: u32) -> u32 {
        // k = max(1, round(sqrt(N/w))) -- IKPIR's `reshape_dims`. Guard
        // against record_cells == 0 defensively even though every caller
        // (`Layout::for_scheme`) already rejects it first.
        if record_cells == 0 {
            return 1;
        }
        let ratio = f64::from(num_records) / f64::from(record_cells);
        (ratio.sqrt().round() as u32).max(1)
    }

    fn sample_secret<R: rand::CryptoRng + ?Sized>(rng: &mut R, out: &mut [u32]) {
        sampler::sample_uniform(rng, out);
    }

    fn sample_error<R: rand::CryptoRng + ?Sized>(rng: &mut R, out: &mut [u32]) {
        sampler::sample_discrete_gaussian(rng, Self::SIGMA, out);
    }

    fn log2_cell_failure_bound(rows: u32, plaintext_bits: u32) -> f64 {
        noise::simple_log2_tail(rows, plaintext_bits, Self::SIGMA)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frodo_records_per_row_is_always_one() {
        assert_eq!(Frodo::records_per_row(1, 1), 1);
        assert_eq!(Frodo::records_per_row(1_000_000, 4096), 1);
        assert_eq!(Frodo::records_per_row(0, 1), 1);
    }

    #[test]
    fn simple_records_per_row_matches_formula() {
        // N=1024, w=1 -> sqrt(1024)=32
        assert_eq!(Simple::records_per_row(1024, 1), 32);
        // Degenerate: N << w rounds down to 0, clamped to 1.
        assert_eq!(Simple::records_per_row(1, 1000), 1);
        assert_eq!(Simple::records_per_row(0, 5), 1);
    }

    #[test]
    fn names_and_defaults_are_paper_values() {
        assert_eq!(Frodo::NAME, "frodo");
        assert_eq!(Frodo::DEFAULT_LWE_DIM, 1566);
        assert_eq!(Simple::NAME, "simple");
        assert_eq!(Simple::DEFAULT_LWE_DIM, 1275);
        assert_eq!(Simple::SIGMA, 6.4);
    }
}
