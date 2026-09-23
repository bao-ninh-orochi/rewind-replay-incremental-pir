// PORTED-FROM: IKPIR crates/ikpir-common/src/pir_params.rs @ fcfb2b5 (Apache-2.0)
// Changed: retargeted from IKPIR's segmented-cuckoo-filter geometry
// (`arity`, `bucket_size`, `fingerprint_bits`, `value_bits`) to plain
// index-PIR geometry (this crate has no keyword/filter layer, so there is
// no fingerprint-collision term to share the budget with): the per-cell
// budget is the full `2^-kappa / cells_decoded` directly, with no `arity`
// division and no budget split (a later keyword layer, with its own
// filter failure term, is what would need `kappa+1`). The two tail-bound
// formulas
// (`frodo_max_plaintext_bits`/`simple_max_plaintext_bits`) are kept, and
// generalized into one `LweScheme`-generic `max_plaintext_bits` via
// `LweScheme::log2_cell_failure_bound`.

//! Noise-budget parameter selection: the largest plaintext modulus each
//! scheme supports at a given database shape while meeting a target
//! correctness budget.
//!
//! # Purpose
//!
//! Decoding a cell (paper Eq. (1)) fails iff the noise coordinate
//! `⟨e, D[:,x]⟩` reaches `Δ/2` in absolute value. A larger plaintext
//! modulus `p = 2^plaintext_bits` packs more payload per cell (fewer
//! cells per record, smaller queries/answers) but shrinks `Δ = q/p`, so
//! for every database shape there is a largest `plaintext_bits` that still
//! decodes correctly with high enough probability. This module computes
//! that largest value from the two schemes' noise-tail bounds, targeting
//! an overall per-query failure probability `≤ 2^{-κ}` (`κ = `
//! [`DEFAULT_KAPPA`] `= 40` by default) union-bounded over the
//! `cells_decoded` cells one query decodes: each cell gets budget
//! `δ_cell ≤ 2^{-κ}/cells_decoded`, i.e. in `log2`,
//! `log2_cell_failure_bound(rows, pb) + log2(cells_decoded) ≤ -κ`.
//!
//! # The two bounds
//!
//! **FrodoPIR** (`frodo_log2_tail`). The decode noise on one cell is
//! `⟨e, col⟩` for a uniform-ternary `e` of length `rows = ρ` (variance
//! `2/3` per coordinate) against a column of cells of worst-case magnitude
//! `p` (cells live in `[0,p)`, not `[-p/2,p/2)`). Correct decode needs
//! `|⟨e,col⟩| < Δ/2`; Bernstein's inequality for a sum of independent,
//! bounded, zero-mean terms gives
//! `Pr[|⟨e,col⟩| ≥ t] ≤ 2exp(-t²/(2V+(2/3)Mt))`, `V=(2/3)ρp²`, `M=p`,
//! `t=Δ/2=2^{31-pb}` — evaluated directly in `log2` for numerical range.
//!
//! **SimplePIR** (`simple_log2_tail`, Henzinger et al., USENIX Security
//! 2023, Theorem C.1). With discrete-Gaussian error of width `σ` the noise
//! coordinate is Gaussian with standard deviation `σ·‖col‖`; correctness
//! with per-cell failure `δ_cell` needs
//! `Δ/2 ≥ √2·σ·√(ln(2/δ_cell))·‖col‖`. The theorem is stated for
//! *centered* cells of magnitude `≤p/2`; this crate's cells are
//! uncentered (`[0,p)`), costing a factor 2 in the worst-case column norm
//! (`‖col‖ ≤ p√ρ` instead of `(p/2)√ρ`), giving the bound actually
//! enforced: `Δ ≥ 2√2·σ·√(ln(2/δ_cell))·p·√ρ`.
//!
//! # Related files
//!
//! - [`crate::scheme::LweScheme::log2_cell_failure_bound`] — dispatches to
//!   these two formulas.
//! - [`crate::layout::Layout::for_scheme`] — the geometry
//!   [`index_pir_params`] evaluates the bound against.

use crate::error::LweError;
use crate::layout::Layout;
use crate::pir::LweConfig;
use crate::scheme::LweScheme;

/// Default per-query correctness target: decoding fails with probability
/// at most `2^-κ`.
pub const DEFAULT_KAPPA: u32 = 40;

/// This crate's supported plaintext-width ceiling, independent of the
/// noise budget (paper: `1 ≤ pb ≤ 16`).
pub const MAX_PLAINTEXT_BITS: u32 = 16;

/// The geometry a noise-budget check is evaluated at, for one candidate
/// `plaintext_bits`.
///
/// Both fields generally depend on the candidate `pb` (via `w =
/// ⌈record_bits/pb⌉`, and for `Simple`, `ρ` through `ℓ`), which is why
/// [`max_plaintext_bits`] takes a `geometry` *function* rather than one
/// fixed `Geometry`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    /// `rows` the noise sum runs over (`ρ`, the layout's row count).
    pub rows: u32,
    /// Cells one query decodes (`w` for a plain index-PIR read).
    pub cells_decoded: u32,
}

/// FrodoPIR's per-cell `log2` failure-tail bound (Bernstein), at `rows`
/// noise terms and plaintext width `plaintext_bits`. See the module docs.
pub(crate) fn frodo_log2_tail(rows: u32, plaintext_bits: u32) -> f64 {
    let t = 2f64.powi(31 - plaintext_bits as i32); // Δ/2
    let p = 2f64.powi(plaintext_bits as i32);
    let denom = (4.0 / 3.0) * f64::from(rows) * p * p + (2.0 / 3.0) * p * t;
    1.0 - (t * t / denom) / std::f64::consts::LN_2
}

/// SimplePIR's per-cell `log2` failure-tail bound (sub-Gaussian,
/// uncentred cells), at `rows` noise terms, plaintext width
/// `plaintext_bits`, and error width `sigma`. See the module docs.
pub(crate) fn simple_log2_tail(rows: u32, plaintext_bits: u32, sigma: f64) -> f64 {
    let delta = 2f64.powi(32 - plaintext_bits as i32);
    let p = 2f64.powi(plaintext_bits as i32);
    let denom = 8.0 * sigma * sigma * f64::from(rows) * p * p;
    1.0 - (delta * delta / denom) / std::f64::consts::LN_2
}

/// Largest `plaintext_bits ∈ [1, `[`MAX_PLAINTEXT_BITS`]`]` meeting the
/// budget `2^{-log2_delta}`, at the geometry `geometry(pb)` gives for each
/// candidate `pb` (re-evaluated per candidate, since `w`/`ρ` can depend on
/// `pb` — see [`Geometry`]).
///
/// # Arguments
///
/// - `log2_delta` — target `κ` such that the overall failure probability
///   must be `≤ 2^{-κ}`.
/// - `geometry` — maps a candidate `pb` to the [`Geometry`] to check it
///   at, or `None` if that `pb` is not a valid shape at all (e.g. an
///   overflowing layout) — that candidate is then skipped, not treated as
///   a failure that stops the search.
///
/// # Returns
///
/// `None` if no `pb` in range meets the budget.
pub fn max_plaintext_bits<S: LweScheme>(
    log2_delta: u32,
    geometry: impl Fn(u32) -> Option<Geometry>,
) -> Option<u32> {
    (1..=MAX_PLAINTEXT_BITS).rev().find_map(|pb| {
        let g = geometry(pb)?;
        meets_budget::<S>(log2_delta, pb, g).then_some(pb)
    })
}

/// Does `plaintext_bits` meet the budget `2^{-log2_delta}` at geometry
/// `g`? Used to re-check a fixed `pb` under a resized/grown geometry
/// (e.g. after `Layout::with_rows`), rather than re-searching from
/// scratch.
pub fn meets_budget<S: LweScheme>(log2_delta: u32, plaintext_bits: u32, g: Geometry) -> bool {
    let bound =
        S::log2_cell_failure_bound(g.rows, plaintext_bits) + f64::from(g.cells_decoded).log2();
    bound <= -f64::from(log2_delta)
}

/// Index-PIR convenience: choose `plaintext_bits` and the resulting
/// [`Layout`] for `num_records` records of `record_bits` bits each, at LWE
/// dimension `lwe_dim` and correctness target `2^{-kappa}`.
///
/// One query decodes `w = ⌈record_bits/plaintext_bits⌉` cells (the whole
/// record), so `cells_decoded = w` in [`meets_budget`]'s terms.
///
/// # Errors
///
/// [`LweError::NoFeasiblePlaintextBits`] if no `pb` in `1..=16` meets the
/// budget; otherwise propagates [`LweError`]s from
/// [`LweConfig::new`]/[`Layout::for_scheme`] (unreachable in practice once
/// a `pb` has been found feasible, since finding it already built the same
/// layout, but checked rather than assumed).
pub fn index_pir_params<S: LweScheme>(
    lwe_dim: u32,
    num_records: u32,
    record_bits: u32,
    kappa: u32,
) -> Result<(LweConfig, Layout), LweError> {
    let geometry = |pb: u32| -> Option<Geometry> {
        let w = record_bits.div_ceil(pb);
        let layout = Layout::for_scheme::<S>(num_records, w).ok()?;
        Some(Geometry {
            rows: layout.rows(),
            cells_decoded: w,
        })
    };
    let pb = max_plaintext_bits::<S>(kappa, geometry).ok_or(LweError::NoFeasiblePlaintextBits)?;
    let w = record_bits.div_ceil(pb);
    let config = LweConfig::new(lwe_dim, pb)?;
    let layout = Layout::for_scheme::<S>(num_records, w)?;
    Ok((config, layout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheme::{Frodo, Simple};

    /// Independent re-derivation of the Frodo bound (typed fresh, not
    /// reusing `frodo_log2_tail`), so a transcription bug in the module
    /// would need to appear identically in both places to slip through.
    fn frodo_holds(rows: u32, cells_decoded: u32, kappa: u32, pb: u32) -> bool {
        let t = 2f64.powi(31 - pb as i32);
        let p = 2f64.powi(pb as i32);
        let denom = (4.0 / 3.0) * f64::from(rows) * p * p + (2.0 / 3.0) * p * t;
        let log2_tail = 1.0 - (t * t / denom) / std::f64::consts::LN_2;
        log2_tail + f64::from(cells_decoded).log2() <= -f64::from(kappa)
    }

    fn simple_holds(rows: u32, cells_decoded: u32, kappa: u32, sigma: f64, pb: u32) -> bool {
        let delta = 2f64.powi(32 - pb as i32);
        let p = 2f64.powi(pb as i32);
        let denom = 8.0 * sigma * sigma * f64::from(rows) * p * p;
        let log2_tail = 1.0 - (delta * delta / denom) / std::f64::consts::LN_2;
        log2_tail + f64::from(cells_decoded).log2() <= -f64::from(kappa)
    }

    /// Hand-computed spot value for the Frodo tail bound (`rows=2^16,
    /// pb=8`): `t=2^23`, `p=2^8`,
    /// `denom=(4/3)·65536·256²+(2/3)·256·2^23≈7.15828e9`,
    /// `t²/denom≈9829.5`, `log2_tail=1-9829.5/ln2≈-14181.269`, computed
    /// independently in Python before writing this assertion.
    #[test]
    fn frodo_bound_spot_values() {
        let got = frodo_log2_tail(1 << 16, 8);
        assert!((got - (-14_181.269_329_954_868)).abs() < 1e-6, "got {got}");

        // Re-derivation agrees at a few more shapes (boundary and toy).
        for &(rows, pb) in &[(1u32 << 10, 12u32), (1 << 20, 4), (7, 16)] {
            let got = frodo_log2_tail(rows, pb);
            let want_holds = frodo_holds(rows, 1, 0, pb);
            assert_eq!(got <= 0.0, want_holds, "rows={rows} pb={pb}");
        }
    }

    /// Hand-computed spot value for the SimplePIR tail bound
    /// (`rows=2^15, pb=8, σ=6.4`): `Δ=2^24`,
    /// `denom=8·6.4²·32768·256²≈1.409e14`,
    /// `log2_tail=1-Δ²/denom/ln2≈-576.078`, computed independently in
    /// Python before writing this assertion.
    #[test]
    fn simple_bound_spot_values() {
        let got = simple_log2_tail(1 << 15, 8, 6.4);
        assert!((got - (-576.078_016_355_585_3)).abs() < 1e-6, "got {got}");

        for &(rows, pb) in &[(1u32 << 10, 12u32), (1 << 20, 4), (7, 16)] {
            let got = simple_log2_tail(rows, pb, 6.4);
            let want_holds = simple_holds(rows, 1, 0, 6.4, pb);
            assert_eq!(got <= 0.0, want_holds, "rows={rows} pb={pb}");
        }
    }

    /// Larger `rows` never lets `max_plaintext_bits` choose a larger `pb`.
    #[test]
    fn max_plaintext_bits_is_monotone_in_rows() {
        for scheme in ["frodo", "simple"] {
            let mut last = MAX_PLAINTEXT_BITS;
            for log_rows in 4..=22u32 {
                let rows = 1u32 << log_rows;
                let geometry = |_pb: u32| {
                    Some(Geometry {
                        rows,
                        cells_decoded: 8192,
                    })
                };
                let pb = match scheme {
                    "frodo" => max_plaintext_bits::<Frodo>(DEFAULT_KAPPA, geometry),
                    _ => max_plaintext_bits::<Simple>(DEFAULT_KAPPA, geometry),
                }
                .expect("pb=1 must always be feasible");
                assert!(pb <= last, "{scheme}: pb grew at log_rows={log_rows}");
                last = pb;
            }
        }
    }

    /// Every `pb` at or below the chosen one also passes — a caller may
    /// safely narrow further than the maximum.
    #[test]
    fn passing_set_is_downward_closed() {
        let geometry = |_pb: u32| {
            Some(Geometry {
                rows: 1 << 14,
                cells_decoded: 1024,
            })
        };
        let pb = max_plaintext_bits::<Simple>(DEFAULT_KAPPA, geometry).unwrap();
        for p in 1..pb {
            assert!(
                meets_budget::<Simple>(
                    DEFAULT_KAPPA,
                    p,
                    Geometry {
                        rows: 1 << 14,
                        cells_decoded: 1024
                    }
                ),
                "pb={p} must also pass below the chosen {pb}"
            );
        }
        assert!(!meets_budget::<Simple>(
            DEFAULT_KAPPA,
            pb + 1,
            Geometry {
                rows: 1 << 14,
                cells_decoded: 1024
            }
        ));
    }

    /// The paper's §4.4 illustrative shape at the deployed SimplePIR `n`:
    /// 1 GiB store, 1 KiB records, `n=1275` ⇒ `pb=8`, `w=1024`, `ℓ=32`,
    /// `ρ=ω=2^15` (verified against a from-scratch computation before
    /// writing this test — see `S1-lwe.impl.md`).
    #[test]
    fn simple_20_gives_pb_8() {
        let (config, layout) =
            index_pir_params::<Simple>(1275, 1 << 20, 8192, DEFAULT_KAPPA).unwrap();
        assert_eq!(config.plaintext_bits(), 8);
        assert_eq!(layout.record_cells(), 1024);
        assert_eq!(layout.records_per_row(), 32);
        assert_eq!(layout.rows(), 1 << 15);
        assert_eq!(layout.cols(), 1 << 15);
    }

    #[test]
    fn no_feasible_pb_is_reported() {
        // A pathologically large kappa can never be met.
        let result = index_pir_params::<Frodo>(1566, 1000, 8192, u32::MAX / 2);
        assert_eq!(result, Err(LweError::NoFeasiblePlaintextBits));
    }

    /// The `docs/parameters.md` paper-configs table, computed (never
    /// hand-typed — master plan §11 risk "a constant is quoted at the
    /// wrong `n`") from `index_pir_params` for `pb`/`w`/`ℓ`/`ρ`/`ω`, and
    /// from the same fixed-width `len()·4` formula `crate::size` uses for
    /// byte sizes, applied to `(rows, cols, lwe_dim)` directly rather than
    /// by materializing paper-scale vectors. Run with `--nocapture` to
    /// print the table `docs/parameters.md` reproduces by hand.
    #[test]
    fn paper_configs_table() {
        struct Config {
            name: &'static str,
            num_records: u32,
            record_bits: u32,
            lwe_dim: u32,
            pb: u32,
            w: u32,
            ell: u32,
            rows: u32,
        }
        let cases = [
            Config {
                name: "frodo-16",
                num_records: 1 << 16,
                record_bits: 8192,
                lwe_dim: 1566,
                pb: 10,
                w: 820,
                ell: 1,
                rows: 1 << 16,
            },
            Config {
                name: "frodo-18",
                num_records: 1 << 18,
                record_bits: 8192,
                lwe_dim: 1566,
                pb: 9,
                w: 911,
                ell: 1,
                rows: 1 << 18,
            },
            Config {
                name: "simple-18",
                num_records: 1 << 18,
                record_bits: 8192,
                lwe_dim: 1275,
                pb: 9,
                w: 911,
                ell: 17,
                rows: 15421,
            },
            Config {
                name: "simple-20",
                num_records: 1 << 20,
                record_bits: 8192,
                lwe_dim: 1275,
                pb: 8,
                w: 1024,
                ell: 32,
                rows: 1 << 15,
            },
        ];

        println!("config     pb  w     ell  rows    cols    hint(B)     query(B) answer(B)");
        for c in &cases {
            let is_frodo = c.lwe_dim == 1566;
            let (config, layout) = if is_frodo {
                index_pir_params::<Frodo>(c.lwe_dim, c.num_records, c.record_bits, DEFAULT_KAPPA)
            } else {
                index_pir_params::<Simple>(c.lwe_dim, c.num_records, c.record_bits, DEFAULT_KAPPA)
            }
            .unwrap();

            assert_eq!(config.plaintext_bits(), c.pb, "{}: pb", c.name);
            assert_eq!(layout.record_cells(), c.w, "{}: w", c.name);
            assert_eq!(layout.records_per_row(), c.ell, "{}: ell", c.name);
            assert_eq!(layout.rows(), c.rows, "{}: rows", c.name);

            let cols = layout.cols();
            let hint_bytes = u64::from(config.lwe_dim()) * u64::from(cols) * 4;
            let query_bytes = u64::from(layout.rows()) * 4;
            let answer_bytes = u64::from(cols) * 4;
            println!(
                "{:<10} {:<3} {:<5} {:<4} {:<7} {:<7} {:<11} {:<8} {}",
                c.name,
                config.plaintext_bits(),
                c.w,
                c.ell,
                layout.rows(),
                cols,
                hint_bytes,
                query_bytes,
                answer_bytes
            );
        }
    }
}
