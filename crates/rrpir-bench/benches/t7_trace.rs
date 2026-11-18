//! `t7_trace` -- the real-trace workload (Sec. 9, ID `T7`): the pin policies,
//! the real client's wall-clock and the version archive on a week of
//! Ethereum balance changes.
//!
//! # Input
//!
//! `--trace <path>` is an `ETHDIFF1` file (`rrpir_bench::ethdiff`; provenance
//! and sha256 in `docs/t7-trace.md`; the file is not committed). Without it a
//! small generated trace (`ethdiff::generate_dev`) is used, so
//! `scripts/smoke.sh` and every `--config dev-*` run work with no data.
//!
//! # Model (stated once, here and in `docs/t7-trace.md`)
//!
//! One account is one record. A balance change rewrites the
//! `k = ceil(112 / plaintext_bits)` cells of the account's 112-bit balance
//! record (balance 96 bits || checksum 16 bits, the keyword workload's value
//! codec), every change to a fresh pseudorandom value, so changes do not
//! cancel and the per-cell cancel-free model applies exactly. Queries: `Q`
//! per simulated day (7,200 blocks), evenly spaced, the queried account
//! uniform over those seen so far, seeded.
//!
//! # Modes (`--mode`)
//!
//! - `ops` (writes `results/t7_trace.csv`): no LWE, full scale. `N` is the
//!   trace's id-space size (`--num-records` overrides), the layout (`ell`,
//!   `plaintext_bits`, `k`) is derived for it through `index_pir_params` with
//!   the config's scheme and `record_bits = 112`. Every policy of T5 plus
//!   `per-cell-be` at `theta in {n, 1, --theta}`, for each `Q` of
//!   `--q-grid`. **Per-account aggregation:** the `k` balance cells of an
//!   account change together and are touched together, so the engines count
//!   one unit per account and multiply every count by `k` (`weight`); this
//!   is exact for the model and never materialises a cell that does not
//!   change. The whole-state optimum is the `O(T^2)` DP and runs only if
//!   `opt_dp_work <= --opt-dp-limit`, else `-`; the per-cell optimum always
//!   runs.
//! - `clock` (`results/t7_clock.csv`) and `archive` (`results/t7_archive.csv`):
//!   see their functions' docs.
//!
//! # Defaults
//!
//! `--mode` is `all` for a `dev-*` config and `ops` otherwise;
//! `--q-grid` is `1,10,100,1000,10000` (`1,5,20` for `dev-*`).

use clap::Parser;
use rrpir_bench::cell_sim::{Rule, opt_cell, parse_touch, simulate_rule};
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::by_name;
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::ethdiff::{self, BLOCKS_PER_DAY, EthDiffTrace, EventStore, query_schedule};
use rrpir_bench::sim_rows::{Optima, PriceArgs, SIM_COLUMNS, sim_fields};
use rrpir_bench::t5_sim::{Model, Price, opt_dp, opt_dp_work};
use std::path::PathBuf;
use std::time::Instant;

/// Record width of the balance model: balance (96) || checksum (16).
const BALANCE_RECORD_BITS: u32 = 112;

#[derive(Parser)]
#[command(
    about = "T7: policies, client clock and archive on a real Ethereum balance-change trace."
)]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    #[command(flatten)]
    prices: PriceArgs,

    /// An `ETHDIFF1` trace file. Absent: a small generated dev trace.
    #[arg(long)]
    trace: Option<PathBuf>,

    /// `ops`, `clock`, `archive` or `all` (default: `all` for `dev-*`, else
    /// `ops`).
    #[arg(long)]
    mode: Option<String>,

    /// Comma-separated queries-per-day grid.
    #[arg(long)]
    q_grid: Option<String>,

    /// Override the number of records `N` (default: the trace's id space).
    #[arg(long)]
    num_records: Option<u32>,

    /// Which stale cells a query touches: `restricted` (default) or `full`.
    #[arg(long, default_value = "restricted")]
    touch: String,

    /// Run the whole-state optimum (`O(T^2)`) only if its work estimate
    /// (candidate boundaries x writes) is at most this.
    #[arg(long, default_value_t = 60_000_000_000)]
    opt_dp_limit: u64,

    /// Blocks per simulated day.
    #[arg(long, default_value_t = BLOCKS_PER_DAY)]
    blocks_per_day: usize,
}

#[rustfmt::skip]
const OPS_PREFIX: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build",
    "trace", "model", "trace_blocks", "trace_events", "accounts_total",
    "accounts_seen", "days", "q_per_day", "queries_total", "k_cells",
    "opt_dp_ran",
];

const OPS_PER_DAY: &[&str] = &[
    "madds_per_day",
    "ns_per_day",
    "maintain_per_day",
    "rewind_per_day",
    "settled_per_day",
];

fn ops_header() -> Vec<&'static str> {
    OPS_PREFIX
        .iter()
        .chain(SIM_COLUMNS.iter())
        .chain(OPS_PER_DAY.iter())
        .copied()
        .collect()
}

fn parse_grid(s: &str) -> Result<Vec<u32>, Box<dyn std::error::Error>> {
    let mut v = Vec::new();
    for part in s.split(',').filter(|p| !p.trim().is_empty()) {
        v.push(part.trim().parse::<u32>()?);
    }
    if v.is_empty() {
        return Err("--q-grid is empty".into());
    }
    Ok(v)
}

/// The trace, its display name and the blocks-per-day to use (a generated
/// dev trace is six short "days" of 240 blocks).
fn load_trace(
    cli: &Cli,
    dev: bool,
) -> Result<(EthDiffTrace, String, usize), Box<dyn std::error::Error>> {
    match &cli.trace {
        Some(path) => {
            let t = ethdiff::read_file(path)?;
            let name = path
                .file_name()
                .map_or_else(|| "trace".to_string(), |n| n.to_string_lossy().into_owned());
            Ok((t, name, cli.blocks_per_day))
        }
        None => {
            if !dev {
                eprintln!(
                    "t7_trace: no --trace given for a non-dev config; using the generated dev trace \
                     (set RRPIR_ETH_TRACE / pass --trace for the real one)"
                );
            }
            let bpd = cli.blocks_per_day.min(240);
            Ok((
                ethdiff::generate_dev(cli.common.seed, 6 * bpd, 6),
                "generated-dev".to_string(),
                bpd,
            ))
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let dev = cli.common.config.starts_with("dev-");
    let mode = cli
        .mode
        .clone()
        .unwrap_or_else(|| if dev { "all" } else { "ops" }.to_string());
    if !["ops", "clock", "archive", "all"].contains(&mode.as_str()) {
        return Err("--mode must be ops, clock, archive or all".into());
    }
    let q_grid = parse_grid(cli.q_grid.as_deref().unwrap_or(if dev {
        "1,5,20"
    } else {
        "1,10,100,1000,10000"
    }))?;
    let (trace, trace_name, bpd) = load_trace(&cli, dev)?;

    if mode == "ops" || mode == "all" {
        run_ops(&cli, &trace, &trace_name, bpd, &q_grid)?;
    }
    Ok(())
}

/// Ops mode: every policy over the whole trace for each `Q`; see the module
/// docs.
fn run_ops(
    cli: &Cli,
    trace: &EthDiffTrace,
    trace_name: &str,
    bpd: usize,
    q_grid: &[u32],
) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = by_name(&cli.common.config)?;
    let n_records = cli.num_records.unwrap_or(trace.n_accounts).max(1);
    let (config, layout) = cfg.resolve_shape(cli.common.lwe_dim, n_records, BALANCE_RECORD_BITS)?;
    let n = config.lwe_dim();
    let ell = layout.records_per_row();
    let k = layout.record_cells();
    let touch = parse_touch(&cli.touch).ok_or("--touch must be `full` or `restricted`")?;
    let model = Model {
        n,
        ell,
        weight: k,
        touch,
    };
    let time_price = cli.prices.time_price();
    let madds = Price::madds(n);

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

    let store = EventStore::new(trace);
    let accounts_seen = trace.first_seen_order().len();
    let days = trace.n_blocks() as f64 / bpd as f64;
    let meta = RunMeta::from_env();
    let hdr = ops_header();
    let mut sink = CsvSink::open("t7_trace", &hdr)?;

    println!(
        "t7_trace ops {}: trace {} ({} blocks, {} events, {} accounts seen of id space {}), \
         N={n_records}, n={n}, ell={ell}, pb={}, k={k}, touch={}",
        cfg.name,
        trace_name,
        trace.n_blocks(),
        trace.n_events(),
        accounts_seen,
        trace.n_accounts,
        config.plaintext_bits(),
        cli.touch,
    );

    for &q in q_grid {
        let schedule = query_schedule(trace, q, bpd, cli.common.seed);
        let events = store.events(&schedule, ell);

        let t0 = Instant::now();
        let opt_c = opt_cell(&events, &model, &madds);
        let opt_c_ns = time_price.as_ref().map(|p| opt_cell(&events, &model, p));
        let work = opt_dp_work(&events);
        let run_dp = work <= cli.opt_dp_limit;
        let (opt_w, opt_w_ns) = if run_dp {
            (
                Some(opt_dp(&events, &model, &madds)),
                time_price.as_ref().map(|p| opt_dp(&events, &model, p)),
            )
        } else {
            (None, None)
        };
        println!(
            "  Q/day={q}: {} queries, optima in {:.1?} (whole-state DP {})",
            schedule.len(),
            t0.elapsed(),
            if run_dp { "ran" } else { "skipped" }
        );
        let optima = Optima {
            cell_madds: Some(opt_c),
            whole_madds: opt_w,
            cell_ns: opt_c_ns,
            whole_ns: opt_w_ns,
        };

        for &rule in &rules {
            let t1 = Instant::now();
            let result = simulate_rule(&events, &model, rule);
            let online = result.priced(&madds);
            let own = if rule.net_semantics() {
                opt_w
            } else {
                Some(opt_c)
            };
            if let Some(o) = own {
                assert!(
                    o <= online + 1e-6,
                    "policy {} theta {:?} Q={q}: optimum {o} exceeds online cost {online}",
                    rule.name(),
                    rule.theta()
                );
            }
            let mut row = vec![
                "t7_trace".to_string(),
                cfg.name.to_string(),
                cfg.scheme.name().to_string(),
                n_records.to_string(),
                BALANCE_RECORD_BITS.to_string(),
                k.to_string(),
                config.plaintext_bits().to_string(),
                n.to_string(),
                layout.rows().to_string(),
                layout.cols().to_string(),
                ell.to_string(),
                cli.common.seed.to_string(),
                meta.git_commit.clone(),
                meta.machine.clone(),
                meta.build.clone(),
                trace_name.to_string(),
                format!("account=record;k={k}"),
                trace.n_blocks().to_string(),
                trace.n_events().to_string(),
                n_records.to_string(),
                accounts_seen.to_string(),
                days.to_string(),
                q.to_string(),
                schedule.len().to_string(),
                k.to_string(),
                run_dp.to_string(),
            ];
            row.extend(sim_fields(
                rule,
                &model,
                &result,
                time_price.as_ref(),
                &optima,
            ));
            let per_day = |x: f64| (x / days.max(f64::MIN_POSITIVE)).to_string();
            row.push(per_day(result.total_cost as f64));
            row.push(time_price.as_ref().map_or_else(
                || "-".to_string(),
                |p| per_day(result.priced_with_maintain(p)),
            ));
            row.push(per_day(result.counts.maintain as f64));
            row.push(per_day(result.counts.rewind as f64));
            row.push(per_day(result.settled_cells as f64));
            assert_eq!(row.len(), hdr.len());
            sink.row(&row)?;
            println!(
                "    {:12} theta={:>6}  rewind {:>14}  settled {:>12}  madds/day {:>14.4e}  ({:.1?})",
                rule.name(),
                rule.theta().map_or("-".to_string(), |t| t.to_string()),
                result.counts.rewind,
                result.settled_cells,
                result.total_cost as f64 / days,
                t1.elapsed()
            );
        }
    }
    Ok(())
}
