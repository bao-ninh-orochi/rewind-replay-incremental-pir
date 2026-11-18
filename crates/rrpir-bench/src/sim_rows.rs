//! The policy-table CSV columns T5 and T7 (ops mode) share, and the row
//! builder for them.
//!
//! # Purpose
//!
//! T5 (synthetic traces) and T7 ops mode (the real trace) report the same
//! quantities for every `(trace, policy)`: the exact counts of
//! [`crate::t5_sim::SimResult`], totals under the multiply-add triple
//! `(0, 1, n)` and optionally under a time triple, and the ratio of the
//! rent-plus-settle cost to each offline optimum. Keeping the column list and
//! the formatting in one place keeps the two benches' schemas identical (the
//! report reads both by column name).
//!
//! # Statement (columns)
//!
//! `policy` ([`Rule::name`]), `theta` (`BE(θ)` only), `touch`
//! (`full`/`restricted`), `ell`, `weight` (cells per unit), `semantics`
//! (`net`: a change back to the pinned value leaves `F`, the whole-state
//! engine; `cancel-free`: every change leaves its cell stale, the per-cell
//! model — see [`crate::cell_sim`]), `queries`, `first_move_at`,
//! `first_move_query`, `moves` (whole-state pin moves), `maintain_entries`
//! (`F` entries added; `0` for `eager`, which keeps no `F`), `rewind_ops`
//! (stale cells rented), `settled_cells`, `settle_ops` (`n` multiply-adds
//! per settled cell), `peak_support`, `total_madds` (`rewind_ops +
//! settle_ops`), `total_ns` (`π_F·maintain + π_R·rewind + π_S·settled`),
//! `opt_cell_madds`/`opt_whole_madds` (the per-cell and whole-state
//! optima, `-` where not computed, e.g. the `O(T²)` whole-state DP on a
//! trace too large), `ratio_cell_opt`/`ratio_whole_opt` (rent-plus-settle
//! over the optimum), and the same four for the time triple
//! (`opt_cell_ns`, `opt_whole_ns`, `ratio_cell_opt_ns`,
//! `ratio_whole_opt_ns`). A column that does not apply is `-`.
//!
//! The optima are for the rent-plus-settle cost only; maintenance is common
//! to every schedule that keeps `F` and is not part of them.

use crate::cell_sim::{Rule, theta_from_prices};
use crate::t5_sim::{Model, Price, SimResult};
use clap::Args;
use rrpir_uipir::TouchModel;

/// The price and threshold flags T5 and T7 share.
#[derive(Args, Debug, Clone)]
pub struct PriceArgs {
    /// Time price of adding one transcript entry into `F` (ns). Optional.
    #[arg(long)]
    pub price_maintain_ns: Option<f64>,
    /// Time price of one query rewinding one stale cell (ns). With
    /// `--price-settle-ns`, enables the time-triple columns.
    #[arg(long)]
    pub price_rewind_ns: Option<f64>,
    /// Time price of settling one cell (ns).
    #[arg(long)]
    pub price_settle_ns: Option<f64>,
    /// Second threshold `θ` for the per-cell rule (next to `θ = n`).
    /// Default: `⌈price_settle/price_rewind⌉` when both prices are given.
    #[arg(long)]
    pub theta: Option<u64>,
}

impl PriceArgs {
    /// The time triple, if both the rewind and the settle price were given
    /// (the maintain price defaults to `0`).
    pub fn time_price(&self) -> Option<Price> {
        Some(Price {
            maintain: self.price_maintain_ns.unwrap_or(0.0),
            rewind: self.price_rewind_ns?,
            settle: self.price_settle_ns?,
        })
    }

    /// The time-calibrated threshold: `--theta`, else derived from the
    /// prices, else `None`.
    pub fn theta_time(&self) -> Option<u64> {
        self.theta.or_else(|| {
            let p = self.time_price()?;
            Some(theta_from_prices(p.rewind, p.settle))
        })
    }
}

/// The shared columns, in order (after a bench's own identifying columns).
pub const SIM_COLUMNS: &[&str] = &[
    "policy",
    "theta",
    "touch",
    "ell",
    "weight",
    "semantics",
    "queries",
    "first_move_at",
    "first_move_query",
    "moves",
    "maintain_entries",
    "rewind_ops",
    "settled_cells",
    "settle_ops",
    "peak_support",
    "total_madds",
    "total_ns",
    "opt_cell_madds",
    "opt_whole_madds",
    "ratio_cell_opt",
    "ratio_whole_opt",
    "opt_cell_ns",
    "opt_whole_ns",
    "ratio_cell_opt_ns",
    "ratio_whole_opt_ns",
];

/// The optima available for one `(trace, setting)`, in both price triples.
/// `None` = not computed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Optima {
    /// Per-cell optimum, multiply-add triple.
    pub cell_madds: Option<f64>,
    /// Whole-state optimum, multiply-add triple.
    pub whole_madds: Option<f64>,
    /// Per-cell optimum, time triple.
    pub cell_ns: Option<f64>,
    /// Whole-state optimum, time triple.
    pub whole_ns: Option<f64>,
}

fn dash() -> String {
    "-".to_string()
}

fn opt_or_dash(x: Option<f64>) -> String {
    x.map_or_else(dash, |v| v.to_string())
}

/// `online / opt`, `1` when both are zero, `inf` when only `opt` is.
fn ratio(online: f64, opt: Option<f64>) -> String {
    match opt {
        None => dash(),
        Some(o) if o > 0.0 => (online / o).to_string(),
        Some(_) if online > 0.0 => "inf".to_string(),
        Some(_) => "1".to_string(),
    }
}

/// The `touch` column text.
pub fn touch_name(t: TouchModel) -> &'static str {
    match t {
        TouchModel::Full => "full",
        TouchModel::Restricted => "restricted",
    }
}

/// One row's worth of [`SIM_COLUMNS`] fields.
pub fn sim_fields(
    rule: Rule,
    model: &Model,
    result: &SimResult,
    time_price: Option<&Price>,
    opt: &Optima,
) -> Vec<String> {
    let madds = Price::madds(model.n);
    let online_madds = result.priced(&madds);
    let (total_ns, ratio_cell_ns, ratio_whole_ns) = match time_price {
        Some(p) => {
            let online = result.priced(p);
            (
                result.priced_with_maintain(p).to_string(),
                ratio(online, opt.cell_ns),
                ratio(online, opt.whole_ns),
            )
        }
        None => (dash(), dash(), dash()),
    };
    vec![
        rule.name().to_string(),
        rule.theta().map_or_else(dash, |t| {
            if t == u64::MAX {
                "inf".to_string()
            } else {
                t.to_string()
            }
        }),
        touch_name(model.touch).to_string(),
        model.ell.to_string(),
        model.weight.to_string(),
        if rule.net_semantics() {
            "net"
        } else {
            "cancel-free"
        }
        .to_string(),
        result.queries.to_string(),
        result
            .first_move_at
            .map_or_else(|| "none".to_string(), |b| b.to_string()),
        result
            .first_move_query
            .map_or_else(|| "none".to_string(), |q| q.to_string()),
        result.pin_moves.to_string(),
        result.counts.maintain.to_string(),
        result.counts.rewind.to_string(),
        result.settled_cells.to_string(),
        result.counts.patch.to_string(),
        result.peak_support.to_string(),
        result.total_cost.to_string(),
        total_ns,
        opt_or_dash(opt.cell_madds),
        opt_or_dash(opt.whole_madds),
        ratio(online_madds, opt.cell_madds),
        ratio(online_madds, opt.whole_madds),
        opt_or_dash(opt.cell_ns),
        opt_or_dash(opt.whole_ns),
        ratio_cell_ns,
        ratio_whole_ns,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::t5_sim::{Model, one_new_cell_per_query};

    #[test]
    fn fields_match_the_column_list_and_dash_what_is_missing() {
        let t = one_new_cell_per_query(5);
        let m = Model::full(4);
        let r = crate::cell_sim::simulate_rule(&t.view(), &m, Rule::CellBreakEven(4));
        let f = sim_fields(Rule::CellBreakEven(4), &m, &r, None, &Optima::default());
        assert_eq!(f.len(), SIM_COLUMNS.len());
        let at = |name: &str| &f[SIM_COLUMNS.iter().position(|c| *c == name).unwrap()];
        assert_eq!(at("policy"), "per-cell-be");
        assert_eq!(at("theta"), "4");
        assert_eq!(at("semantics"), "cancel-free");
        assert_eq!(at("opt_whole_madds"), "-");
        assert_eq!(at("total_ns"), "-");
        // With optima and a time price the ratios appear.
        let p = Price {
            maintain: 1.0,
            rewind: 2.0,
            settle: 8.0,
        };
        let o = Optima {
            cell_madds: Some(r.priced(&Price::madds(4))),
            whole_madds: Some(0.0),
            cell_ns: Some(1.0),
            whole_ns: None,
        };
        let f = sim_fields(Rule::CellBreakEven(4), &m, &r, Some(&p), &o);
        let at = |name: &str| &f[SIM_COLUMNS.iter().position(|c| *c == name).unwrap()];
        assert_eq!(at("ratio_cell_opt"), "1");
        assert_eq!(at("ratio_whole_opt"), "inf");
        assert_eq!(at("ratio_whole_opt_ns"), "-");
        assert_ne!(at("ratio_cell_opt_ns"), "-");
    }
}
