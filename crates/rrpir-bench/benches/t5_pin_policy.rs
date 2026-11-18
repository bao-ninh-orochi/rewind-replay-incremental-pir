//! `t5_pin_policy` -- the pin-policy comparison (Sec. 8.2, exact counts, no
//! crypto): eager, deferred, never, the whole-state break-even rule and the
//! per-cell rule `BE(theta)` against six synthetic traces, with the ratio to
//! the whole-state and the per-cell offline optimum. Paper ID `T5`
//! (`docs/paper-numbers.md`).
//!
//! # What this measures
//!
//! `T5` runs no LWE operation: it is a pure simulation of the paper's cost
//! model (`rrpir_bench::t5_sim`, `rrpir_bench::cell_sim`). The four
//! whole-state policies are the *real* `rrpir_uipir::policy` types
//! (`EveryBatch`, `BeforeEachQuery`, `Never`, `BreakEven`); the per-cell rule
//! is the simulator's restatement of `Client::finish_counted`, checked
//! against the real client by a test in `cell_sim`. `--config` is accepted
//! for uniformity with `scripts/smoke.sh`; it fixes the LWE dimension `n`
//! (`frodo-*` 1566, `simple-*`/`dev-simple` 1275, `--lwe-dim` overrides) and
//! the layout's `ell` (records per row). Common CSV columns that describe a
//! database this bench does not have are `0`.
//!
//! **Model of `ell`.** With `--touch restricted` (default) and `ell > 1` a
//! query touches only the stale cells of its residue class (a trace cell's
//! class is `cell mod ell`; query classes are drawn uniformly, seeded), as the
//! SimplePIR client's restricted `Rewind` does. `--touch full`, or `ell = 1`,
//! touches every stale cell. The shipped `BreakEven` policy sees only the
//! public `|supp F|` and so accrues the *full* support as rent, whatever the
//! client pays; the CSV's `rewind_ops` is what the client pays.
//!
//! **Policies per trace.** `eager` (keeps no `F`), `deferred`, `never`,
//! `whole-be`, and `per-cell-be` with `theta` in `{n, 1}` plus `--theta`
//! (`1` is settle-on-first-touch, the strongest patch baseline for `ell>1`).
//! **Optima.** Whole-state: the `O(T^2)` DP `t5_sim::opt_dp` (net semantics);
//! per cell: `cell_sim::opt_cell` (cancel-free, N1 R2). Both are in the
//! multiply-add triple `(0, 1, n)`; with `--price-rewind-ns` and
//! `--price-settle-ns` also in time. Each row asserts the optimum of its own
//! semantics does not exceed it. See `rrpir_bench::sim_rows` for the columns.
//!
//! `--q-max` bounds how many queries each trace contains (for
//! `rare-queries`, how many *batches*). Its default depends on the config
//! name: a `dev-*` name (as `scripts/smoke.sh` always passes) gets `64`, any
//! other name the paper's `4*n`.
//!
//! # Self-check
//!
//! No decode here; instead the offline optimum can never exceed what an
//! online policy of the same semantics paid, which is asserted for every row.

use clap::Parser;
use rrpir_bench::cell_sim::{Rule, opt_cell, parse_touch, simulate_rule};
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::by_name;
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::sim_rows::{Optima, PriceArgs, SIM_COLUMNS, sim_fields};
use rrpir_bench::t5_sim::{self, Model, Price, Trace, opt_dp};
use rrpir_uipir::TouchModel;

/// A hot set of this many cells for the `hot-set-returning` trace -- small
/// enough that repeated writes to it collide and cancel often.
const HOT_SET_SIZE: u32 = 8;
/// Batches between queries for the `rare-queries` trace. That trace holds
/// the *horizon* fixed at `q_max` batches (the same number of batches the
/// query-per-batch traces have) and places one query every
/// `RARE_BATCHES_BETWEEN` of them, so a rare client makes `q_max/16`
/// queries -- at `q_max = 4n`, only `n/4`, far below the ~`2n` queries the
/// break-even rule needs on a non-returning stream (§8.2: it "hardly ever
/// fires for a client that queries rarely"). Its event count is about
/// `q_max * (1 + 1/16)`, so the `O(T^2)` offline-optimum DP stays as cheap
/// as for the other traces.
const RARE_BATCHES_BETWEEN: usize = 16;

#[derive(Parser)]
#[command(about = "T5: the pin-policy comparison against the offline optima (Sec. 8.2).")]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    #[command(flatten)]
    prices: PriceArgs,

    /// Number of queries each trace contains (default: 64 for a `dev-*`
    /// config, else `4*n`, matching the paper's "Q up to 4n").
    #[arg(long)]
    q_max: Option<u32>,

    /// Which stale cells a query touches: `restricted` (the residue class of
    /// the queried record when `ell > 1`) or `full` (all).
    #[arg(long, default_value = "restricted")]
    touch: String,
}

#[derive(Clone, Copy, Debug)]
enum TraceKind {
    SingleCell,
    OneNewCellPerQuery,
    RandomNonReturning,
    HotSetReturning,
    RareQueries,
    ZipfChanges,
}

impl TraceKind {
    const ALL: [TraceKind; 6] = [
        TraceKind::SingleCell,
        TraceKind::OneNewCellPerQuery,
        TraceKind::RandomNonReturning,
        TraceKind::HotSetReturning,
        TraceKind::RareQueries,
        TraceKind::ZipfChanges,
    ];

    fn name(self) -> &'static str {
        match self {
            TraceKind::SingleCell => "single-cell",
            TraceKind::OneNewCellPerQuery => "one-new-cell-per-query",
            TraceKind::RandomNonReturning => "random-non-returning",
            TraceKind::HotSetReturning => "hot-set-returning",
            TraceKind::RareQueries => "rare-queries",
            TraceKind::ZipfChanges => "zipf-changes",
        }
    }

    fn build(self, q: usize, seed: u64) -> Trace {
        match self {
            TraceKind::SingleCell => t5_sim::single_cell(q),
            TraceKind::OneNewCellPerQuery => t5_sim::one_new_cell_per_query(q),
            TraceKind::RandomNonReturning => t5_sim::random_non_returning(q, seed),
            TraceKind::HotSetReturning => t5_sim::hot_set_returning(q, HOT_SET_SIZE, seed),
            TraceKind::RareQueries => t5_sim::rare_queries(q, RARE_BATCHES_BETWEEN, seed),
            TraceKind::ZipfChanges => t5_sim::zipf_changes(q, ZIPF_CELLS.max(q as u32), 2, seed),
        }
    }
}

/// Distinct cells the `zipf-changes` trace draws from (at least `q`).
const ZIPF_CELLS: u32 = 4096;

#[rustfmt::skip]
const PREFIX: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build",
    "trace", "q_max",
];

fn header() -> Vec<&'static str> {
    PREFIX.iter().chain(SIM_COLUMNS.iter()).copied().collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let common = cli.common;
    let cfg = by_name(&common.config)?;
    let (config, layout) = cfg.resolve(common.lwe_dim)?;
    let n = config.lwe_dim();
    let ell = layout.records_per_row();
    let touch = parse_touch(&cli.touch).ok_or("--touch must be `full` or `restricted`")?;
    let model = Model {
        n,
        ell,
        weight: 1,
        touch,
    };
    let time_price = cli.prices.time_price();

    let q_max = cli.q_max.unwrap_or(if common.config.starts_with("dev-") {
        64
    } else {
        4 * n
    });

    let mut rules = vec![
        Rule::Eager,
        Rule::Deferred,
        Rule::Never,
        Rule::WholeBreakEven,
        Rule::CellBreakEven(u64::from(n)),
        Rule::CellBreakEven(1),
    ];
    if let Some(t) = cli.prices.theta_time()
        && t != u64::from(n)
        && t != 1
    {
        rules.push(Rule::CellBreakEven(t));
    }

    let meta = RunMeta::from_env();
    let hdr = header();
    let mut sink = CsvSink::open("t5_pin_policy", &hdr)?;

    for trace_kind in TraceKind::ALL {
        let trace: Trace = trace_kind
            .build(q_max as usize, common.seed)
            .with_query_classes(
                if touch == TouchModel::Restricted {
                    ell
                } else {
                    1
                },
                common.seed,
            );
        let view = trace.view();
        let madds = Price::madds(n);
        let opt_whole = opt_dp(&view, &model, &madds);
        let opt_c = opt_cell(&view, &model, &madds);
        let (opt_whole_ns, opt_cell_ns) = match &time_price {
            Some(p) => (
                Some(opt_dp(&view, &model, p)),
                Some(opt_cell(&view, &model, p)),
            ),
            None => (None, None),
        };
        let optima = Optima {
            cell_madds: Some(opt_c),
            whole_madds: Some(opt_whole),
            cell_ns: opt_cell_ns,
            whole_ns: opt_whole_ns,
        };

        for &rule in &rules {
            let result = simulate_rule(&view, &model, rule);
            let online = result.priced(&madds);
            let own_opt = if rule.net_semantics() {
                opt_whole
            } else {
                opt_c
            };
            assert!(
                own_opt <= online + 1e-6,
                "trace={} policy={} theta={:?}: opt={own_opt} exceeds the online cost {online} -- the offline optimum can never cost more than a realized online strategy of its own semantics",
                trace_kind.name(),
                rule.name(),
                rule.theta(),
            );

            let mut row = vec![
                "t5_pin_policy".to_string(),
                cfg.name.to_string(),
                cfg.scheme.name().to_string(),
                "0".to_string(), // num_records: no database in this bench
                "0".to_string(), // record_bits
                "0".to_string(), // record_cells
                "0".to_string(), // plaintext_bits
                n.to_string(),
                "0".to_string(), // rows
                "0".to_string(), // cols
                ell.to_string(),
                common.seed.to_string(),
                meta.git_commit.clone(),
                meta.machine.clone(),
                meta.build.clone(),
                trace_kind.name().to_string(),
                q_max.to_string(),
            ];
            row.extend(sim_fields(
                rule,
                &model,
                &result,
                time_price.as_ref(),
                &optima,
                None,
            ));
            assert_eq!(row.len(), hdr.len());
            sink.row(&row)?;
        }
    }

    println!(
        "t5_pin_policy {} (n={n}, ell={ell}, touch={}, q_max={q_max}): {} traces x {} policies written to results/t5_pin_policy.csv",
        cfg.name,
        cli.touch,
        TraceKind::ALL.len(),
        rules.len()
    );

    Ok(())
}
