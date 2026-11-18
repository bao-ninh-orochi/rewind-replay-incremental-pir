//! [`PaperConfig`] — the paper's benchmark config matrix: one name, scheme,
//! and shape (`num_records` x `record_bits`) per row this crate's benches
//! can run, resolved to a concrete `(LweConfig, Layout)` through
//! `rrpir_lwe::index_pir_params` (never a hand-typed `pb`/`w`/`ell`/`rho`/
//! `omega`).
//!
//! # Purpose
//!
//! `docs/paper-numbers.md` names the shapes Table 1 and the paper's other
//! measured numbers need: two `FrodoPIR` sizes, two `SimplePIR` sizes (one
//! of them the paper's own 1 GiB Sec. 4.4 example), a 32-byte-record variant
//! of each backend's largest size (for the per-query-size sweeps later
//! benches need), and two tiny `dev-*` shapes for smoke-testing the harness
//! itself in seconds. [`PAPER_CONFIGS`] is the single source of truth every
//! bench binary and `scripts/lib.sh` reads by name.
//!
//! # Related files
//!
//! - `docs/parameters.md` — the resolved geometry of the non-dev configs.
//! - `crate::cli::CommonArgs` — carries `--config`/`--lwe-dim`, resolved
//!   here.

use crate::error::BenchError;
use rrpir_lwe::{DEFAULT_KAPPA, Frodo, Layout, LweConfig, LweScheme, Simple, index_pir_params};

/// Which base scheme a [`PaperConfig`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemeKind {
    /// FrodoPIR (Sec. 4.1 footnote; ternary secret/error).
    Frodo,
    /// SimplePIR (Sec. 4.1 footnote; uniform secret, discrete-Gaussian
    /// error).
    Simple,
}

impl SchemeKind {
    /// Short lowercase name, matching `LweScheme::NAME` — for CSV columns
    /// and messages.
    pub fn name(self) -> &'static str {
        match self {
            Self::Frodo => Frodo::NAME,
            Self::Simple => Simple::NAME,
        }
    }
}

/// One named entry of the paper's benchmark config matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaperConfig {
    /// The name `--config` selects (e.g. `"simple-20"`).
    pub name: &'static str,
    /// Which base scheme this config runs.
    pub scheme: SchemeKind,
    /// `N`, the number of records.
    pub num_records: u32,
    /// Bits per record, before the noise-budget derivation picks
    /// `plaintext_bits` and hence `w = ceil(record_bits/plaintext_bits)`.
    pub record_bits: u32,
}

impl PaperConfig {
    /// Resolve this config to a concrete `(LweConfig, Layout)` via
    /// `index_pir_params`, at correctness target [`DEFAULT_KAPPA`] and
    /// `lwe_dim` (the scheme's own default if `None`).
    ///
    /// # Errors
    ///
    /// Propagates `rrpir_lwe::LweError` (e.g. `lwe_dim == 0`, or no
    /// `plaintext_bits` meets the budget at this shape).
    pub fn resolve(
        &self,
        lwe_dim: Option<u32>,
    ) -> Result<(LweConfig, Layout), rrpir_lwe::LweError> {
        self.resolve_shape(lwe_dim, self.num_records, self.record_bits)
    }

    /// [`PaperConfig::resolve`] for another database shape on the same
    /// scheme: `num_records` records of `record_bits` bits (T7 resolves the
    /// real trace's account count and the 112-bit balance record this way, so
    /// the geometry is still derived only through `index_pir_params`).
    ///
    /// # Errors
    ///
    /// As [`PaperConfig::resolve`].
    pub fn resolve_shape(
        &self,
        lwe_dim: Option<u32>,
        num_records: u32,
        record_bits: u32,
    ) -> Result<(LweConfig, Layout), rrpir_lwe::LweError> {
        match self.scheme {
            SchemeKind::Frodo => {
                let n = lwe_dim.unwrap_or(Frodo::DEFAULT_LWE_DIM);
                index_pir_params::<Frodo>(n, num_records, record_bits, DEFAULT_KAPPA)
            }
            SchemeKind::Simple => {
                let n = lwe_dim.unwrap_or(Simple::DEFAULT_LWE_DIM);
                index_pir_params::<Simple>(n, num_records, record_bits, DEFAULT_KAPPA)
            }
        }
    }
}

/// The paper's benchmark config matrix (`docs/paper-numbers.md`): two
/// `FrodoPIR` shapes, two `SimplePIR` shapes (`simple-20` is the paper's own
/// 1 GiB Sec. 4.4 example), a 32-byte-record variant of each backend's
/// largest shape, and two `dev-*` shapes small enough to run in seconds
/// (`scripts/smoke.sh`).
pub const PAPER_CONFIGS: &[PaperConfig] = &[
    PaperConfig {
        name: "frodo-16",
        scheme: SchemeKind::Frodo,
        num_records: 1 << 16,
        record_bits: 8192,
    },
    PaperConfig {
        name: "frodo-18",
        scheme: SchemeKind::Frodo,
        num_records: 1 << 18,
        record_bits: 8192,
    },
    PaperConfig {
        name: "simple-18",
        scheme: SchemeKind::Simple,
        num_records: 1 << 18,
        record_bits: 8192,
    },
    PaperConfig {
        name: "simple-20",
        scheme: SchemeKind::Simple,
        num_records: 1 << 20,
        record_bits: 8192,
    },
    PaperConfig {
        name: "frodo-16-32B",
        scheme: SchemeKind::Frodo,
        num_records: 1 << 16,
        record_bits: 256,
    },
    PaperConfig {
        name: "simple-20-32B",
        scheme: SchemeKind::Simple,
        num_records: 1 << 20,
        record_bits: 256,
    },
    PaperConfig {
        name: "dev-frodo",
        scheme: SchemeKind::Frodo,
        num_records: 1 << 8,
        record_bits: 256,
    },
    PaperConfig {
        name: "dev-simple",
        scheme: SchemeKind::Simple,
        num_records: 1 << 10,
        record_bits: 256,
    },
];

/// Look up a [`PaperConfig`] by its `--config` name.
///
/// # Errors
///
/// [`BenchError::UnknownConfig`] if no entry of [`PAPER_CONFIGS`] has this
/// name.
pub fn by_name(name: &str) -> Result<&'static PaperConfig, BenchError> {
    PAPER_CONFIGS
        .iter()
        .find(|c| c.name == name)
        .ok_or_else(|| BenchError::UnknownConfig {
            name: name.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `docs/parameters.md`'s deployed-`n` row for `simple-20` (also the
    /// paper's own Sec. 4.4 example shape): `pb=8, w=1024, ell=32,
    /// rho=omega=2^15`.
    #[test]
    fn configs_resolve_expected_geometry() {
        let cfg = by_name("simple-20").unwrap();
        let (config, layout) = cfg.resolve(None).unwrap();
        assert_eq!(config.plaintext_bits(), 8);
        assert_eq!(layout.record_cells(), 1024);
        assert_eq!(layout.records_per_row(), 32);
        assert_eq!(layout.rows(), 1 << 15);
        assert_eq!(layout.cols(), 1 << 15);
    }

    #[test]
    fn every_paper_config_resolves() {
        for cfg in PAPER_CONFIGS {
            cfg.resolve(None)
                .unwrap_or_else(|e| panic!("{} failed to resolve: {e}", cfg.name));
        }
    }

    #[test]
    fn config_names_are_unique() {
        let mut names: Vec<&str> = PAPER_CONFIGS.iter().map(|c| c.name).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(names.len(), before, "duplicate config name");
    }

    #[test]
    fn lwe_dim_override_is_honored() {
        let cfg = by_name("dev-frodo").unwrap();
        let (config, _layout) = cfg.resolve(Some(42)).unwrap();
        assert_eq!(config.lwe_dim(), 42);
    }

    #[test]
    fn unknown_config_name_is_reported() {
        let err = by_name("no-such-config").unwrap_err();
        assert_eq!(
            err,
            BenchError::UnknownConfig {
                name: "no-such-config".to_string()
            }
        );
    }
}
