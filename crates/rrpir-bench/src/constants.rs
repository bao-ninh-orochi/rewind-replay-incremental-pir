//! Analytic constants (paper Proposition 4.6, Sec. 8.1, Sec. 9): computed
//! from the same public API the rest of the crate uses, never hand-typed,
//! so a change to the noise-budget derivation or the layout formulas cannot
//! silently drift from what the paper claims.
//!
//! [`illustrative_shape`] gives Proposition 4.6's non-triviality threshold
//! and `c_x` (Sec. 8.1) at the paper's 1 GiB `SimplePIR` example (Sec. 4.4)
//! and at the deployed LWE dimension (`docs/parameters.md`);
//! [`archive_projection`] gives the Sec. 9 archive-size projections. Paper
//! config ID `N0` (`docs/paper-numbers.md`).
//!
//! # Related files
//!
//! - `src/bin/paper_constants.rs` — prints these and writes
//!   `results/n0_constants.csv`.

use rrpir_lwe::{DEFAULT_KAPPA, Simple, index_pir_params};

/// Security parameter `lambda` in Proposition 4.6's `c_x` formula.
pub const LAMBDA: u64 = 128;

/// Average Gregorian month length in days, used only to turn "days to
/// outgrow the store" into "about N months" the way the paper's prose does.
pub const DAYS_PER_MONTH: f64 = 30.44;

/// `ceil(log2(x))` for `x >= 1`, exact (integer bit-length, no
/// floating-point rounding) — this feeds `L`, which the paper prints as an
/// exact integer, so a `f64::log2().ceil()` off-by-one at a power-of-two
/// boundary is not an acceptable risk.
fn ceil_log2(x: u64) -> u32 {
    assert!(x >= 1, "ceil_log2 undefined for 0");
    if x == 1 {
        0
    } else {
        u64::BITS - (x - 1).leading_zeros()
    }
}

/// Proposition 4.6's constants at one LWE dimension `n`, for the paper's
/// 1 GiB `SimplePIR` shape (Sec. 4.4: `N = 2^20` records of 8192 bits).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IllustrativeShape {
    /// The LWE dimension this column is computed at.
    pub lwe_dim: u32,
    /// `N`, the number of records (fixed: `2^20`).
    pub num_records: u32,
    /// Bits per record before packing (fixed: `8192`).
    pub record_bits: u32,
    /// `w`, cells per record.
    pub record_cells: u32,
    /// `ell`, records packed per row.
    pub records_per_row: u32,
    /// `rho`, the number of rows.
    pub rows: u32,
    /// `omega`, the number of columns.
    pub cols: u32,
    /// `plaintext_bits`, `log2(p)`.
    pub plaintext_bits: u32,
    /// `|hint| = n*omega*4` bytes.
    pub hint_bytes: u64,
    /// `|DB| = N*w*pb` bits.
    pub db_bits: u64,
    /// `theta = 1 - |hint|/|DB|` (both in bits).
    pub theta: f64,
    /// `L = ceil(log2(N*w)) + ceil(log2(2p-1))` bits per transcript entry.
    pub l_bits: u32,
    /// Non-triviality threshold `theta*pb/L`, as a fraction of `N*w` cells.
    pub threshold_fraction: f64,
    /// `c_x = ceil((n*omega*ceil(log2 q) + lambda)/L)` cells (Sec. 8.1).
    pub c_times_cells: u64,
    /// `c_x` as a fraction of `N*w`.
    pub c_times_fraction: f64,
}

/// Proposition 4.6's constants at LWE dimension `lwe_dim`, for the paper's
/// 1 GiB `SimplePIR` shape (Sec. 4.4: `N = 2^20` records of 8192 bits).
/// Every field is derived from `rrpir_lwe::index_pir_params` (the same call
/// the crate's own configs use), never from a hand-typed `pb`/`w`/`ell`/
/// `rho`/`omega` — the noise-budget geometry does not depend on `lwe_dim` at
/// all, but this function still asks the real API for it at each `lwe_dim`
/// rather than assuming that independence.
///
/// # Constraints
///
/// Panics if `lwe_dim == 0` (the paper's shape always resolves for any
/// positive `lwe_dim`).
pub fn illustrative_shape(lwe_dim: u32) -> IllustrativeShape {
    const NUM_RECORDS: u32 = 1 << 20;
    const RECORD_BITS: u32 = 8192;

    let (config, layout) =
        index_pir_params::<Simple>(lwe_dim, NUM_RECORDS, RECORD_BITS, DEFAULT_KAPPA)
            .expect("the paper's 1 GiB SimplePIR shape always resolves at kappa=40");

    let n = u64::from(lwe_dim);
    let omega = u64::from(layout.cols());
    let pb = u64::from(config.plaintext_bits());
    let p = u64::from(config.plaintext_modulus());
    let nw = u64::from(layout.num_records()) * u64::from(layout.record_cells());

    let hint_bytes = n * omega * 4;
    let hint_bits = hint_bytes * 8;
    let db_bits = nw * pb;
    let theta = 1.0 - (hint_bits as f64 / db_bits as f64);

    let l_bits = ceil_log2(nw) + ceil_log2(2 * p - 1);
    let threshold_fraction = theta * pb as f64 / f64::from(l_bits);

    let hint_bits_q = n * omega * 32; // ceil(log2 q) = 32, q = 2^32.
    let c_times_cells = (hint_bits_q + LAMBDA).div_ceil(u64::from(l_bits));
    let c_times_fraction = c_times_cells as f64 / nw as f64;

    IllustrativeShape {
        lwe_dim,
        num_records: layout.num_records(),
        record_bits: RECORD_BITS,
        record_cells: layout.record_cells(),
        records_per_row: layout.records_per_row(),
        rows: layout.rows(),
        cols: layout.cols(),
        plaintext_bits: config.plaintext_bits(),
        hint_bytes,
        db_bits,
        theta,
        l_bits,
        threshold_fraction,
        c_times_cells,
        c_times_fraction,
    }
}

/// Sec. 9's archive-size projections, from a deployment's reported per-block
/// transcript size, daily block count, and store size — all cited figures
/// from prior published work (not this crate's own measurement; a
/// trace-driven measurement of the same quantities is a separate, later
/// bench).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArchiveProjection {
    /// Projected archive growth per day, in decimal megabytes.
    pub mb_per_day: f64,
    /// Projected archive growth per week, in decimal gigabytes.
    pub gb_per_week: f64,
    /// Projected archive growth per 30 days, in decimal gigabytes.
    pub gb_per_30_days: f64,
    /// How many months (`DAYS_PER_MONTH` each) until the archive outgrows
    /// the store.
    pub months_to_outgrow_store: f64,
}

/// Compute [`ArchiveProjection`] from cited figures: `transcript_kb`
/// (decimal kB per block), `blocks_per_day`, `store_gb` (decimal GB). See
/// `src/bin/paper_constants.rs` for the citation of the actual numbers.
pub fn archive_projection(
    transcript_kb: f64,
    blocks_per_day: f64,
    store_gb: f64,
) -> ArchiveProjection {
    let bytes_per_day = transcript_kb * 1000.0 * blocks_per_day;
    let mb_per_day = bytes_per_day / 1.0e6;
    let gb_per_week = bytes_per_day * 7.0 / 1.0e9;
    let gb_per_30_days = bytes_per_day * 30.0 / 1.0e9;
    let days_to_outgrow = (store_gb * 1.0e9) / bytes_per_day;
    let months_to_outgrow_store = days_to_outgrow / DAYS_PER_MONTH;
    ArchiveProjection {
        mb_per_day,
        gb_per_week,
        gb_per_30_days,
        months_to_outgrow_store,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Proposition 4.6 at `n=1024` (paper Sec. 4.4's historical example
    /// dimension, `n=2^10`): hint 128 MiB, `L=39`, non-triviality threshold
    /// "about 18%" (exactly `7/39`), `c_x` "about 2.6%" (`~1/39`) -- the
    /// values the paper's prose prints (Proposition 4.6 and its 1 GiB
    /// example, Sec. 8.1). Exact figures cross-checked independently in
    /// Python before writing these assertions (see the impl checklist).
    #[test]
    fn paper_constants_match_text_n_1024() {
        let s = illustrative_shape(1024);
        assert_eq!(s.hint_bytes, 134_217_728);
        assert_eq!(
            s.hint_bytes,
            128 * 1024 * 1024,
            "hint must be exactly 128 MiB"
        );
        assert_eq!(s.l_bits, 39);
        assert_eq!(s.c_times_cells, 27_531_845);

        assert!(
            (s.threshold_fraction * 100.0 - 17.948_717_948_717_95).abs() < 1e-6,
            "threshold {} != 7/39",
            s.threshold_fraction
        );
        assert!(
            (s.c_times_fraction * 100.0 - 2.564_102_876_931_429).abs() < 1e-6,
            "c_x {} != the exact formula value",
            s.c_times_fraction
        );

        // The paper's own rounded prose (main.tex, Proposition 4.6's 1 GiB
        // example / Sec. 8.1). "About 2.6%" is a 1-decimal rounding of
        // 2.5641%, so its tolerance must be looser than a 2-decimal figure.
        assert!(
            (s.threshold_fraction * 100.0 - 18.0).abs() < 0.1,
            "does not round to \"about 18%\": {}",
            s.threshold_fraction * 100.0
        );
        assert!(
            (s.c_times_fraction * 100.0 - 2.6).abs() < 0.05,
            "does not round to \"about 2.6%\": {}",
            s.c_times_fraction * 100.0
        );
    }

    /// Same shape recomputed at the deployed `SimplePIR` `n=1275`
    /// (`docs/parameters.md`): hint and `c_x` scale with `n`; `L` does not.
    #[test]
    fn paper_constants_match_text_n_1275() {
        let s = illustrative_shape(1275);
        assert_eq!(s.l_bits, 39, "L is n-independent");
        assert_eq!(s.hint_bytes, 167_116_800);
        assert_eq!(s.c_times_cells, 34_280_373);

        let hint_mib = s.hint_bytes as f64 / (1024.0 * 1024.0);
        assert!(
            (hint_mib - 159.375).abs() < 1e-9,
            "hint {hint_mib} MiB != 159.375 MiB exactly"
        );
        assert!(
            (hint_mib - 159.4).abs() < 0.05,
            "hint {hint_mib} MiB does not round to ~159.4 MiB"
        );
        assert!(
            (s.threshold_fraction * 100.0 - 17.320_212_339_743_59).abs() < 1e-6,
            "threshold {} != the exact formula value",
            s.threshold_fraction
        );
        assert!(
            (s.threshold_fraction * 100.0 - 17.3).abs() < 0.05,
            "threshold does not round to ~17.3%: {}",
            s.threshold_fraction * 100.0
        );
        assert!(
            (s.c_times_fraction * 100.0 - 3.19).abs() < 0.01,
            "c_x does not round to ~3.19%: {}",
            s.c_times_fraction * 100.0
        );
    }

    /// Sec. 9 projections: 78 MB/day, 0.54 GB/week, 2.3 GB/30 days, ~10
    /// months to outgrow a 23.6 GB store, at a deployment's reported
    /// 10.8 kB/block transcript and 7200 blocks/day (main.tex Sec. 9).
    #[test]
    fn archive_projection_matches_paper_text() {
        let p = archive_projection(10.8, 7200.0, 23.6);
        assert!((p.mb_per_day - 77.76).abs() < 1e-9);
        assert!((p.gb_per_week - 0.54432).abs() < 1e-9);
        assert!((p.gb_per_30_days - 2.3328).abs() < 1e-9);

        assert!(
            (p.mb_per_day - 78.0).abs() < 0.5,
            "mb_per_day={}",
            p.mb_per_day
        );
        assert!(
            (p.gb_per_week - 0.54).abs() < 0.01,
            "gb_per_week={}",
            p.gb_per_week
        );
        assert!(
            (p.gb_per_30_days - 2.3).abs() < 0.05,
            "gb_per_30_days={}",
            p.gb_per_30_days
        );
        assert!(
            (p.months_to_outgrow_store - 10.0).abs() < 0.5,
            "months={}",
            p.months_to_outgrow_store
        );
    }

    #[test]
    fn ceil_log2_matches_definition() {
        assert_eq!(ceil_log2(1), 0);
        assert_eq!(ceil_log2(2), 1);
        assert_eq!(ceil_log2(3), 2);
        assert_eq!(ceil_log2(4), 2);
        assert_eq!(ceil_log2(511), 9);
        assert_eq!(ceil_log2(512), 9);
        assert_eq!(ceil_log2(513), 10);
        assert_eq!(ceil_log2(1 << 30), 30);
    }

    #[test]
    #[should_panic(expected = "undefined for 0")]
    fn ceil_log2_zero_panics() {
        ceil_log2(0);
    }

    /// N0's independently-derived `L` (`ceil_log2`, above) must equal the
    /// real `rrpir_uipir::entry_bits` this crate's staleness benches (T1,
    /// F1, F2) use for `fixed_width_bits_per_entry` — otherwise the paper's
    /// analytic constant and the measured columns could silently drift
    /// apart at the 1 GiB shape (`docs/paper-numbers.md`'s N0/T1).
    #[test]
    fn entry_bits_l_matches_n0_at_1gib_shape() {
        use rrpir_lwe::LweScheme;
        let s = illustrative_shape(Simple::DEFAULT_LWE_DIM);
        let l = rrpir_uipir::entry_bits(s.num_records, s.record_cells, s.plaintext_bits);
        assert_eq!(l, s.l_bits);
    }
}
