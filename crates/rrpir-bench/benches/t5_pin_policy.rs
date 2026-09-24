//! `t5_pin_policy` -- the pin-policy comparison (Sec. 8.2, exact counts, no
//! crypto): the four real `rrpir_uipir::policy` rules against five named
//! traces, and the observed ratio against the offline optimum. Paper
//! config ID `T5` (`docs/paper-numbers.md`).
//!
//! # What this measures
//!
//! Unlike every other bench in this crate, `T5` runs no LWE operation at
//! all: it is a pure, crypto-free simulation of the paper's Sec. 8.2 cost
//! model (`rrpir_bench::t5_sim`), driving the *real* `Never`/`BreakEven`/
//! `EveryBatch`/`BeforeEachQuery` policy implementations over five
//! synthetic event traces and comparing each one's online cost against the
//! offline optimum (`rrpir_bench::t5_sim::opt_dp`). `--config` is still
//! accepted (for uniformity with `scripts/smoke.sh`, which calls every
//! bench target the same way) but only its resolved LWE dimension `n`
//! matters here -- `frodo-*` configs give `n=1566`, `simple-*`/`dev-simple`
//! give `n=1275` (`--lwe-dim` still overrides either). Because most of the
//! common CSV columns describe a database this bench does not have, they
//! are recorded as `0` (`num_records`, `record_bits`, `record_cells`,
//! `plaintext_bits`, `rows`, `cols`, `records_per_row`) -- only `lwe_dim`
//! is meaningful.
//!
//! `--q-max` bounds how many queries each trace contains (for
//! `rare-queries`, how many *batches*: that trace fixes the horizon and
//! queries once every `RARE_BATCHES_BETWEEN` batches). The CSV reports the
//! first pin move both as an event index (`first_move_at`) and as a query
//! count (`first_move_query`, the unit §8.2's "never before `n`" / "about
//! `2n`" claims use). Its default
//! depends on the config name: a `dev-*` name (as `scripts/smoke.sh` always
//! passes) gets a small `64`, so the smoke run stays fast even though `n`
//! itself is the real deployed dimension (1566/1275, not a toy value);
//! any other name gets the paper's own `4*n`. Pass `--q-max` explicitly to
//! override either default, e.g. for a paper-scale run through a `dev-*`
//! name or a quick check through a paper name.
//!
//! # Self-check
//!
//! The offline optimum can never exceed what any online policy actually
//! paid (it is a minimum over every strategy, including whichever moves
//! the online policy happened to make), so `opt_cost <= total_cost` is
//! checked for every row and the bench aborts on violation -- a cheaper,
//! always-available substitute for a decode self-check in a bench with no
//! decoding.

use clap::Parser;
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::by_name;
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::t5_sim::{self, SimResult, Trace};
use rrpir_uipir::{BeforeEachQuery, BreakEven, EveryBatch, Never};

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
#[command(about = "T5: the pin-policy comparison against the offline optimum (Sec. 8.2).")]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    /// Number of queries each trace contains (default: 64 for a `dev-*`
    /// config, else `4*n`, matching the paper's "Q up to 4n").
    #[arg(long)]
    q_max: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
enum TraceKind {
    SingleCell,
    OneNewCellPerQuery,
    RandomNonReturning,
    HotSetReturning,
    RareQueries,
}

impl TraceKind {
    const ALL: [TraceKind; 5] = [
        TraceKind::SingleCell,
        TraceKind::OneNewCellPerQuery,
        TraceKind::RandomNonReturning,
        TraceKind::HotSetReturning,
        TraceKind::RareQueries,
    ];

    fn name(self) -> &'static str {
        match self {
            TraceKind::SingleCell => "single-cell",
            TraceKind::OneNewCellPerQuery => "one-new-cell-per-query",
            TraceKind::RandomNonReturning => "random-non-returning",
            TraceKind::HotSetReturning => "hot-set-returning",
            TraceKind::RareQueries => "rare-queries",
        }
    }

    fn build(self, q: usize, seed: u64) -> Trace {
        match self {
            TraceKind::SingleCell => t5_sim::single_cell(q),
            TraceKind::OneNewCellPerQuery => t5_sim::one_new_cell_per_query(q),
            TraceKind::RandomNonReturning => t5_sim::random_non_returning(q, seed),
            TraceKind::HotSetReturning => t5_sim::hot_set_returning(q, HOT_SET_SIZE, seed),
            TraceKind::RareQueries => t5_sim::rare_queries(q, RARE_BATCHES_BETWEEN, seed),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum PolicyKind {
    Never,
    BreakEven,
    EveryBatch,
    BeforeEachQuery,
}

impl PolicyKind {
    const ALL: [PolicyKind; 4] = [
        PolicyKind::Never,
        PolicyKind::BreakEven,
        PolicyKind::EveryBatch,
        PolicyKind::BeforeEachQuery,
    ];

    fn name(self) -> &'static str {
        match self {
            PolicyKind::Never => "rewind-fixed-pin",
            PolicyKind::BreakEven => "rewind-break-even",
            PolicyKind::EveryBatch => "patch-every-batch",
            PolicyKind::BeforeEachQuery => "patch-before-query",
        }
    }

    fn run(self, trace: &Trace, n: u32) -> SimResult {
        match self {
            PolicyKind::Never => t5_sim::simulate_policy(trace, n, &mut Never),
            PolicyKind::BreakEven => t5_sim::simulate_policy(trace, n, &mut BreakEven::new()),
            PolicyKind::EveryBatch => t5_sim::simulate_policy(trace, n, &mut EveryBatch),
            PolicyKind::BeforeEachQuery => t5_sim::simulate_policy(trace, n, &mut BeforeEachQuery),
        }
    }
}

#[rustfmt::skip]
const HEADER: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine",
    "trace", "policy", "q_max",
    "queries", "first_move_at", "first_move_query", "moves",
    "total_cost", "maintain_ops", "rewind_ops", "patch_ops",
    "opt_cost", "ratio",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let common = cli.common;
    let cfg = by_name(&common.config)?;
    let (config, _layout) = cfg.resolve(common.lwe_dim)?;
    let n = config.lwe_dim();

    let q_max = cli.q_max.unwrap_or(if common.config.starts_with("dev-") {
        64
    } else {
        4 * n
    });

    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("t5_pin_policy", HEADER)?;

    for trace_kind in TraceKind::ALL {
        let trace = trace_kind.build(q_max as usize, common.seed);
        let opt_cost = t5_sim::opt_dp(&trace, n);

        for policy_kind in PolicyKind::ALL {
            let result = policy_kind.run(&trace, n);

            assert!(
                opt_cost <= result.total_cost,
                "trace={} policy={}: opt_cost={} exceeds the online cost {} -- the offline optimum can never cost more than a realized online strategy",
                trace_kind.name(),
                policy_kind.name(),
                opt_cost,
                result.total_cost
            );
            let ratio = result.total_cost as f64 / opt_cost.max(1) as f64;

            let row = vec![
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
                "0".to_string(), // records_per_row
                common.seed.to_string(),
                meta.git_commit.clone(),
                meta.machine.clone(),
                trace_kind.name().to_string(),
                policy_kind.name().to_string(),
                q_max.to_string(),
                result.queries.to_string(),
                result
                    .first_move_at
                    .map(|b| b.to_string())
                    .unwrap_or_else(|| "none".to_string()),
                result
                    .first_move_query
                    .map(|q| q.to_string())
                    .unwrap_or_else(|| "none".to_string()),
                result.pin_moves.to_string(),
                result.total_cost.to_string(),
                result.counts.maintain.to_string(),
                result.counts.rewind.to_string(),
                result.counts.patch.to_string(),
                opt_cost.to_string(),
                ratio.to_string(),
            ];
            sink.row(&row)?;
        }
    }

    println!(
        "t5_pin_policy {} (n={n}, q_max={q_max}): {} traces x {} policies written to results/t5_pin_policy.csv",
        cfg.name,
        TraceKind::ALL.len(),
        PolicyKind::ALL.len()
    );

    Ok(())
}
