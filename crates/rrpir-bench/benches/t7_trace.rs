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
//!   runs. `--guard-cells <u64|hint>` (with `--guard-low-water`) adds the
//!   storage-guard policies (`per-cell-be`/`per-cell-never` with
//!   `+guard-settle`/`+guard-hint`; `docs/t7-trace.md`), outside the
//!   competitive model; the derived layout, `hint_bytes`, `L` and `c_x` are
//!   printed.
//! - `clock` (`results/t7_clock.csv`) and `archive` (`results/t7_archive.csv`):
//!   see their functions' docs.
//!
//! # Defaults
//!
//! `--mode` is `all` for a `dev-*` config and `ops` otherwise;
//! `--q-grid` is `1,10,100,1000,10000` (`1,5,20` for `dev-*`).

use clap::Parser;
use rrpir_bench::cell_sim::{Guard, Refill, Rule, opt_cell, parse_touch, simulate_rule};
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::{PaperConfig, SchemeKind, by_name};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::ethdiff::{self, BLOCKS_PER_DAY, EthDiffTrace, EventStore, query_schedule};
use rrpir_bench::measure::{CacheEvictor, Stats, measure};
use rrpir_bench::sim_rows::{
    GuardCells, HINT_CAP_LAMBDA, HintGeometry, Optima, PriceArgs, SIM_COLUMNS, sim_fields,
};
use rrpir_bench::t5_sim::{Model, Price, opt_dp, opt_dp_work};
use rrpir_bench::t7_replay::{block_updates, most_changed_record, process_rss_bytes};
use rrpir_bench::workload::{random_records, seeded_rng};
use rrpir_lwe::{
    Database, Frodo, Hint, LweConfig, LweScheme, QueryState, Setup, Simple, patch_hint,
    random_seed, recover, setup_parallel,
};
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{
    BreakEven, Client, Decision, Never, Pending, PinPolicy, PolicyEvent, Server, ServerAnswer,
    SettleRule, SetupPublic, THETA_NEVER, Transcript, TranscriptBounds, encode,
};
use std::hint::black_box;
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

    /// Ops mode: add the storage-guard policies (`per-cell-be` and
    /// `per-cell-never`, each with `guard-settle` and `guard-hint`) with a cap
    /// on `|supp F|` of this many cells, or `hint`: the number of cells at
    /// which `F` reaches the hint's size, `c_x = ceil((n*omega*log2 q +
    /// lambda)/L)` with `L = ceil(log2(N*w)) + ceil(log2(2p-1))` and `lambda =
    /// 128` (the value used is printed and written as `guard_cells`). The
    /// guard is outside the competitive model: the optimum columns stay those
    /// of the unguarded model.
    #[arg(long)]
    guard_cells: Option<String>,

    /// Ops mode: the support a guard-settle run goes down to, as a fraction
    /// of the cap (`guard-hint` empties `F`).
    #[arg(long, default_value_t = 0.5)]
    guard_low_water: f64,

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

    /// Clock mode: simulated days (the first `days x blocks_per_day` blocks).
    #[arg(long, default_value_t = 1)]
    clock_days: usize,

    /// Clock mode: skip grid points above this many queries per day, so a
    /// run stays under about 30 minutes per config (each query is
    /// precomputed once, untimed: `Query` plus the server's `Answer`).
    #[arg(long, default_value_t = 1000)]
    clock_q_cap: u32,

    /// Archive mode: ingest at most this many blocks (default: a week,
    /// `7 x blocks_per_day`).
    #[arg(long)]
    archive_blocks: Option<usize>,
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
    "guard_settled_per_day",
    "fresh_hints_per_day",
    "fresh_hint_bytes_per_day",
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
    if mode == "clock" || mode == "all" {
        match by_name(&cli.common.config)?.scheme {
            SchemeKind::Frodo => run_clock::<Frodo>(&cli, &trace, &trace_name, bpd, &q_grid)?,
            SchemeKind::Simple => run_clock::<Simple>(&cli, &trace, &trace_name, bpd, &q_grid)?,
        }
    }
    if mode == "archive" || mode == "all" {
        match by_name(&cli.common.config)?.scheme {
            SchemeKind::Frodo => run_archive::<Frodo>(&cli, &trace, &trace_name, bpd)?,
            SchemeKind::Simple => run_archive::<Simple>(&cli, &trace, &trace_name, bpd)?,
        }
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
    if n_records < trace.n_accounts {
        return Err(format!(
            "--num-records {n_records} is below the trace's id space {}: account ids keep \
             their values, so N must cover them",
            trace.n_accounts
        )
        .into());
    }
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
    let geometry = HintGeometry::new(
        n,
        layout.cols(),
        layout.num_records(),
        k,
        config.plaintext_bits(),
    );
    println!(
        "  layout: N={n_records} ell={ell} rows={} cols(omega)={} plaintext_bits={} k={k} n={n} \
         hint_bytes={} L={} c_x={} (c_x = ceil((n*omega*{} + {HINT_CAP_LAMBDA})/L))",
        layout.rows(),
        layout.cols(),
        config.plaintext_bits(),
        geometry.hint_bytes,
        geometry.entry_bits,
        geometry.c_x,
        rrpir_bench::sim_rows::LOG2_Q,
    );
    if !(0.0..=1.0).contains(&cli.guard_low_water) {
        return Err("--guard-low-water must be a fraction in [0, 1]".into());
    }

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
    if let Some(spec) = &cli.guard_cells {
        let cap = GuardCells::parse(spec)
            .ok_or("--guard-cells must be a number of cells or `hint`")?
            .resolve(&geometry);
        println!(
            "  storage guard: cap {cap} cells, low-water {} cells (fraction {})",
            Guard::new(cap, cli.guard_low_water, Refill::Settle).low_water,
            cli.guard_low_water
        );
        for theta in [u64::from(n), THETA_NEVER] {
            for refill in [Refill::Settle, Refill::Hint] {
                rules.push(Rule::Guarded {
                    theta,
                    guard: Guard::new(cap, cli.guard_low_water, refill),
                });
            }
        }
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
            // A guarded run is outside the model the optima bound.
            let own = if rule.guard().is_some() {
                None
            } else if rule.net_semantics() {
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
                Some(&geometry),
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
            let guarded = rule.guard().is_some();
            row.push(if guarded {
                per_day(result.guard_settled_cells as f64)
            } else {
                "-".to_string()
            });
            row.push(if guarded {
                per_day(result.fresh_hints as f64)
            } else {
                "-".to_string()
            });
            row.push(if guarded {
                per_day(result.fresh_hints as f64 * geometry.hint_bytes as f64)
            } else {
                "-".to_string()
            });
            assert_eq!(row.len(), hdr.len());
            sink.row(&row)?;
            println!(
                "    {:28} theta={:>6}  rewind {:>14}  settled {:>12}  fresh hints {:>6}  peak {:>10}  madds/day {:>14.4e}  ({:.1?})",
                rule.name(),
                rule.theta()
                    .map_or("-".to_string(), |t| if t == THETA_NEVER {
                        "inf".to_string()
                    } else {
                        t.to_string()
                    }),
                result.counts.rewind,
                result.settled_cells,
                result.fresh_hints,
                result.peak_support,
                result.total_cost as f64 / days,
                t1.elapsed()
            );
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Real-client modes (clock, archive): shared world
// ---------------------------------------------------------------------------

/// The real deployment both real-client modes run on: a paper config's
/// shape, one `Setup`, and the shadow database every decode is checked
/// against.
struct World<S: LweScheme> {
    base: Setup<S>,
    config: LweConfig,
    layout: rrpir_lwe::Layout,
    /// Balance cells per record: `k = ceil(112 / plaintext_bits)`.
    k: u32,
    initial: Vec<u32>,
}

fn build_world<S: LweScheme>(
    cfg: &PaperConfig,
    cli: &Cli,
) -> Result<World<S>, Box<dyn std::error::Error>> {
    let (config, layout) = cfg.resolve(cli.common.lwe_dim)?;
    let k = BALANCE_RECORD_BITS.div_ceil(config.plaintext_bits());
    if k > layout.record_cells() {
        return Err(format!(
            "config {} has {} cells per record, fewer than the k={k} balance cells",
            cfg.name,
            layout.record_cells()
        )
        .into());
    }
    let mut rng = seeded_rng(cli.common.seed);
    let initial = random_records(
        &mut rng,
        layout.num_records(),
        layout.record_cells(),
        config.plaintext_bits(),
    );
    let db = Database::from_records(layout, &initial, config.plaintext_bits())?;
    let seed = random_seed(&mut rng);
    // Untimed preamble: the parallel, bit-identical setup is what it exists for.
    let base = setup_parallel::<S>(config, db, seed)?;
    Ok(World {
        base,
        config,
        layout,
        k,
        initial,
    })
}

impl<S: LweScheme> World<S> {
    fn server(&self) -> (Server<S>, SetupPublic<S>) {
        Server::new(
            Setup {
                params: self.base.params.clone(),
                matrix: self.base.matrix.clone(),
                db: self.base.db.clone(),
                hint: self.base.hint.clone(),
            },
            0,
        )
    }

    fn bounds(&self) -> TranscriptBounds {
        TranscriptBounds {
            num_records: self.layout.num_records(),
            record_cells: self.layout.record_cells(),
            plaintext_bits: self.config.plaintext_bits(),
        }
    }
}

/// Decode material of a precomputed query: a client `Pending`, or the bare
/// LWE `QueryState` for the direct eager patcher (which has no `Client`).
enum Secret {
    Client(Box<Pending>),
    Direct(Box<QueryState>),
}

struct ClockQuery {
    after_block: usize,
    index: u32,
    secret: Secret,
    answer: ServerAnswer,
    expected: Vec<u32>,
}

struct ClockStream {
    transcripts: Vec<Transcript>,
    queries: Vec<ClockQuery>,
}

/// Replay `trace` through a real server: one transcript per block, and each
/// scheduled query drawn, answered at its version, with its expected record
/// read from the shadow database (never from the server).
fn clock_stream<S: LweScheme>(
    world: &World<S>,
    public: &SetupPublic<S>,
    trace: &EthDiffTrace,
    schedule: &[ethdiff::ScheduledQuery],
    seed: u64,
    direct: bool,
) -> Result<ClockStream, Box<dyn std::error::Error>> {
    let (mut server, _) = world.server();
    let mut probe = (!direct).then(|| Client::<S>::new_parallel(public, 0));
    let mut rng = seeded_rng(seed ^ 0xC10C_C10C);
    let mut shadow = world.initial.clone();
    let (n_rec, w) = (world.layout.num_records(), world.layout.record_cells());
    let mut transcripts = Vec::with_capacity(trace.n_blocks());
    let mut queries = Vec::with_capacity(schedule.len());
    let mut next = 0usize;
    for b in 0..trace.n_blocks() {
        let updates = block_updates(
            trace.block(b),
            n_rec,
            w,
            world.k,
            world.config.plaintext_bits(),
            &mut shadow,
        );
        transcripts.push(server.apply_batch(&updates)?);
        while next < schedule.len() && schedule[next].after_block == b {
            let index = schedule[next].index % n_rec;
            next += 1;
            let (secret, answer) = if direct {
                let (query, state) = rrpir_lwe::query::<S, _>(
                    &world.base.params,
                    &world.base.matrix,
                    index,
                    &mut rng,
                )?;
                (Secret::Direct(Box::new(state)), server.answer(&query)?)
            } else {
                let pending = probe
                    .as_mut()
                    .expect("a client pass has a probe client")
                    .query(index, &mut rng)?;
                let answer = server.answer(pending.query())?;
                (Secret::Client(Box::new(pending)), answer)
            };
            let base = index as usize * w as usize;
            queries.push(ClockQuery {
                after_block: b,
                index,
                secret,
                answer,
                expected: shadow[base..base + w as usize].to_vec(),
            });
        }
    }
    Ok(ClockStream {
        transcripts,
        queries,
    })
}

/// Seconds and exact counts of one simulated trace under one strategy.
#[derive(Clone, Copy, Debug, Default)]
struct ClockResult {
    maintain_s: f64,
    rewind_s: f64,
    settle_s: f64,
    maintain_entries: u64,
    rewind_cells: u64,
    settled_cells: u64,
    settle_madds: u64,
    pin_moves: u32,
    decodes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClockKind {
    EagerDirect,
    Never,
    WholeBreakEven,
    CellBreakEven(u64),
}

impl ClockKind {
    fn name(self) -> &'static str {
        match self {
            ClockKind::EagerDirect => "eager-direct",
            ClockKind::Never => "never",
            ClockKind::WholeBreakEven => "whole-be",
            ClockKind::CellBreakEven(_) => "per-cell-be",
        }
    }

    fn theta(self) -> Option<u64> {
        match self {
            ClockKind::CellBreakEven(t) => Some(t),
            _ => None,
        }
    }
}

/// One timed simulation through a `Client`: `maintain` is
/// `apply_transcript`; a whole-state move's patch is `settle`; for a query,
/// `finish_counted`'s time is `rewind` (Rewind + Recover + Replay), except
/// that when the per-cell rule settled cells first, the same decode is
/// repeated untimed-for-the-total on the now-settled client and its time is
/// the `rewind` part, the difference being the `settle` part. Every decode is
/// checked against the shadow record.
fn clock_epoch_client<S: LweScheme, P: PinPolicy + Default>(
    public: &SetupPublic<S>,
    stream: &mut ClockStream,
    evictor: &mut CacheEvictor,
    rule: Option<SettleRule>,
) -> Result<ClockResult, Box<dyn std::error::Error>> {
    let mut client = Client::<S>::new_parallel(public, 0);
    client.set_settle_rule(rule);
    let n = u64::from(client.params().config().lwe_dim());
    let mut policy = P::default();
    let mut r = ClockResult::default();
    let mut next = 0usize;

    let timed_move = |client: &mut Client<S>,
                      policy: &mut P,
                      r: &mut ClockResult|
     -> Result<(), Box<dyn std::error::Error>> {
        let t0 = Instant::now();
        let ops = client.move_pin_by_patch()?;
        r.settle_s += t0.elapsed().as_secs_f64();
        r.settle_madds += ops as u64;
        r.settled_cells += ops as u64 / n;
        r.pin_moves += 1;
        policy.pin_moved();
        Ok(())
    };

    for (b, trans) in stream.transcripts.iter().enumerate() {
        let t0 = Instant::now();
        client.apply_transcript(trans)?;
        r.maintain_s += t0.elapsed().as_secs_f64();
        r.maintain_entries += trans.len() as u64;
        if policy.observe(
            PolicyEvent::Batch {
                entries: trans.len(),
            },
            client.public_staleness(),
        ) == Decision::MovePin
        {
            timed_move(&mut client, &mut policy, &mut r)?;
        }
        while next < stream.queries.len() && stream.queries[next].after_block == b {
            let item = &mut stream.queries[next];
            next += 1;
            if policy.observe(PolicyEvent::BeforeQuery, client.public_staleness())
                == Decision::MovePin
            {
                timed_move(&mut client, &mut policy, &mut r)?;
            }
            let Secret::Client(pending) = &mut item.secret else {
                return Err("client simulation over a direct stream".into());
            };
            evictor.evict();
            let t0 = Instant::now();
            let fin = client.finish_counted(black_box(pending), black_box(&item.answer))?;
            let total = t0.elapsed().as_secs_f64();
            assert_eq!(
                fin.record, item.expected,
                "after block {b}, record {}: decode differs from the shadow database",
                item.index
            );
            r.decodes += 1;
            r.rewind_cells += fin.counts.rewind_madds as u64;
            r.settled_cells += fin.counts.settled_cells as u64;
            r.settle_madds += fin.counts.settle_madds as u64;
            if fin.counts.settled_cells > 0 {
                evictor.evict();
                let t1 = Instant::now();
                let again = client.finish(black_box(pending), black_box(&item.answer))?;
                let rewind_part = t1.elapsed().as_secs_f64();
                assert_eq!(again, item.expected);
                r.rewind_s += rewind_part.min(total);
                r.settle_s += (total - rewind_part).max(0.0);
            } else {
                r.rewind_s += total;
            }
            if policy.observe(PolicyEvent::AfterQuery, client.public_staleness())
                == Decision::MovePin
            {
                timed_move(&mut client, &mut policy, &mut r)?;
            }
        }
    }
    Ok(r)
}

/// Prior work written directly (no `F`): each block's entries to `patch_hint`
/// (that time is `settle`), queries decoded with plain `recover`.
fn clock_epoch_direct<S: LweScheme>(
    world: &World<S>,
    stream: &ClockStream,
    evictor: &mut CacheEvictor,
) -> Result<ClockResult, Box<dyn std::error::Error>> {
    let mut hint: Hint = world.base.hint.clone();
    let n = u64::from(world.config.lwe_dim());
    let mut r = ClockResult::default();
    let mut next = 0usize;
    for (b, trans) in stream.transcripts.iter().enumerate() {
        if !trans.is_empty() {
            let t0 = Instant::now();
            patch_hint(
                black_box(&world.base.params),
                black_box(&world.base.matrix),
                &mut hint,
                black_box(trans.entries()),
            )?;
            r.settle_s += t0.elapsed().as_secs_f64();
            black_box(&hint);
            r.settle_madds += n * trans.len() as u64;
            r.settled_cells += trans.len() as u64;
            r.pin_moves += 1;
        }
        while next < stream.queries.len() && stream.queries[next].after_block == b {
            let item = &stream.queries[next];
            next += 1;
            let Secret::Direct(state) = &item.secret else {
                return Err("direct simulation over a client stream".into());
            };
            evictor.evict();
            let t0 = Instant::now();
            let decoded = recover::<S>(
                black_box(&world.base.params),
                black_box(&hint),
                black_box(state),
                black_box(&item.answer.answer),
            )?;
            r.rewind_s += t0.elapsed().as_secs_f64();
            assert_eq!(
                decoded, item.expected,
                "after block {b}, record {}: direct decode differs from the shadow database",
                item.index
            );
            r.decodes += 1;
        }
    }
    Ok(r)
}

#[rustfmt::skip]
const CLOCK_PREFIX: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build",
    "trace", "model", "blocks", "days", "q_per_day", "queries_total", "k_cells",
    "touch", "strategy", "theta",
    "maintain_entries", "rewind_cells", "settled_cells", "settle_madds", "pin_moves",
    "decodes_checked",
    "maintain_s", "rewind_s", "settle_s", "total_s",
    "maintain_s_per_day", "rewind_s_per_day", "settle_s_per_day", "total_s_per_day",
];

/// Clock mode: the real client and server at a paper config, account id mod
/// `N`; eager-direct, never, whole-state break-even and per-cell `BE(theta)`
/// over the first `--clock-days` days of the trace, for each `Q` of the grid up
/// to `--clock-q-cap`. Reports client seconds per simulated day split into
/// maintain / rewind / settle, and checks every decode against a shadow
/// database. One timed simulation per `(Q, strategy)`.
fn run_clock<S: LweScheme>(
    cli: &Cli,
    trace: &EthDiffTrace,
    trace_name: &str,
    bpd: usize,
    q_grid: &[u32],
) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = by_name(&cli.common.config)?;
    let touch = parse_touch(&cli.touch).ok_or("--touch must be `full` or `restricted`")?;
    let world = build_world::<S>(cfg, cli)?;
    let n = world.config.lwe_dim();
    let blocks = (cli.clock_days.max(1) * bpd).min(trace.n_blocks());
    let sub = trace.prefix(blocks);
    let days = blocks as f64 / bpd as f64;
    let (_, public) = world.server();
    let mut evictor = CacheEvictor::new(if cfg.name.starts_with("dev-") {
        1 << 20
    } else {
        CacheEvictor::DEFAULT_BYTES
    });

    let mut kinds = vec![
        ClockKind::EagerDirect,
        ClockKind::Never,
        ClockKind::WholeBreakEven,
        ClockKind::CellBreakEven(u64::from(n)),
    ];
    if let Some(t) = cli.prices.theta_time()
        && t != u64::from(n)
    {
        kinds.push(ClockKind::CellBreakEven(t));
    }

    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("t7_clock", CLOCK_PREFIX)?;
    println!(
        "t7_trace clock {}: {blocks} blocks ({days:.3} days) of {trace_name}, N={}, n={n}, ell={}, k={}, touch={}",
        cfg.name,
        world.layout.num_records(),
        world.layout.records_per_row(),
        world.k,
        cli.touch,
    );

    for &q in q_grid {
        if q > cli.clock_q_cap {
            println!(
                "  Q/day={q}: skipped (above --clock-q-cap {}): each query is precomputed once, untimed",
                cli.clock_q_cap
            );
            continue;
        }
        let schedule = query_schedule(&sub, q, bpd, cli.common.seed);
        let mut results: Vec<(ClockKind, ClockResult)> = Vec::new();
        for direct in [false, true] {
            let mut stream =
                clock_stream(&world, &public, &sub, &schedule, cli.common.seed, direct)?;
            for &kind in kinds
                .iter()
                .filter(|k| (**k == ClockKind::EagerDirect) == direct)
            {
                let t0 = Instant::now();
                let r = match kind {
                    ClockKind::EagerDirect => clock_epoch_direct(&world, &stream, &mut evictor)?,
                    ClockKind::Never => {
                        clock_epoch_client::<S, Never>(&public, &mut stream, &mut evictor, None)?
                    }
                    ClockKind::WholeBreakEven => clock_epoch_client::<S, BreakEven>(
                        &public,
                        &mut stream,
                        &mut evictor,
                        None,
                    )?,
                    ClockKind::CellBreakEven(theta) => clock_epoch_client::<S, Never>(
                        &public,
                        &mut stream,
                        &mut evictor,
                        Some(SettleRule::new(theta, touch)),
                    )?,
                };
                println!(
                    "  Q/day={q} {:12} theta={:>6}: maintain {:.3}s rewind {:.3}s settle {:.3}s (wall {:.1?})",
                    kind.name(),
                    kind.theta().map_or("-".to_string(), |t| t.to_string()),
                    r.maintain_s,
                    r.rewind_s,
                    r.settle_s,
                    t0.elapsed()
                );
                results.push((kind, r));
            }
        }
        results.sort_by_key(|(k, _)| kinds.iter().position(|x| x == k));
        for (kind, r) in &results {
            let total = r.maintain_s + r.rewind_s + r.settle_s;
            let per_day = |x: f64| (x / days).to_string();
            let row = vec![
                "t7_clock".to_string(),
                cfg.name.to_string(),
                cfg.scheme.name().to_string(),
                world.layout.num_records().to_string(),
                cfg.record_bits.to_string(),
                world.layout.record_cells().to_string(),
                world.config.plaintext_bits().to_string(),
                n.to_string(),
                world.layout.rows().to_string(),
                world.layout.cols().to_string(),
                world.layout.records_per_row().to_string(),
                cli.common.seed.to_string(),
                meta.git_commit.clone(),
                meta.machine.clone(),
                meta.build.clone(),
                trace_name.to_string(),
                format!("account=record(id mod N);k={}", world.k),
                blocks.to_string(),
                days.to_string(),
                q.to_string(),
                schedule.len().to_string(),
                world.k.to_string(),
                cli.touch.clone(),
                kind.name().to_string(),
                kind.theta()
                    .map_or_else(|| "-".to_string(), |t| t.to_string()),
                r.maintain_entries.to_string(),
                r.rewind_cells.to_string(),
                r.settled_cells.to_string(),
                r.settle_madds.to_string(),
                r.pin_moves.to_string(),
                r.decodes.to_string(),
                r.maintain_s.to_string(),
                r.rewind_s.to_string(),
                r.settle_s.to_string(),
                total.to_string(),
                per_day(r.maintain_s),
                per_day(r.rewind_s),
                per_day(r.settle_s),
                per_day(total),
            ];
            assert_eq!(row.len(), CLOCK_PREFIX.len());
            sink.row(&row)?;
        }
    }
    Ok(())
}

#[rustfmt::skip]
const ARCHIVE_COLUMNS: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build", "reps", "warmup",
    "trace", "model", "k_cells",
    "window_label", "window_blocks", "entries", "entries_per_block",
    "codec_bytes", "codec_bytes_per_block", "codec_bytes_per_entry",
    "fixed_width_bytes_per_entry",
    "index_points", "index_payload_bytes", "index_rss_delta_bytes",
    "probe", "probe_record", "probe_changes",
    "as_of_oldest_median_ns", "as_of_oldest_mean_ns", "as_of_oldest_min_ns",
    "as_of_oldest_max_ns", "as_of_oldest_stddev_ns",
    "as_of_mid_median_ns", "as_of_mid_mean_ns", "as_of_mid_min_ns",
    "as_of_mid_max_ns", "as_of_mid_stddev_ns",
    "as_of_current_median_ns", "as_of_current_mean_ns", "as_of_current_min_ns",
    "as_of_current_max_ns", "as_of_current_stddev_ns",
];

fn stats5(s: &Stats) -> [String; 5] {
    [
        s.median_ns.to_string(),
        s.mean_ns.to_string(),
        s.min_ns.to_string(),
        s.max_ns.to_string(),
        s.stddev_ns.to_string(),
    ]
}

/// The window labels and sizes of the archive measurements: 1 hour, 1 day, 1
/// week (300 / 7,200 / 50,400 blocks at 7,200 blocks per day), clipped to the
/// blocks available, plus the whole replayed trace if it is none of them.
fn archive_windows(bpd: usize, available: usize) -> Vec<(String, usize)> {
    let mut w: Vec<(String, usize)> = vec![
        ("1h".into(), (bpd / 24).max(1)),
        ("1d".into(), bpd),
        ("1w".into(), 7 * bpd),
    ];
    w.retain(|(_, b)| *b <= available);
    if w.last().is_none_or(|(_, b)| *b != available) && available > 0 {
        w.push(("all".into(), available));
    }
    w
}

/// Archive mode: replay the trace through the real server and a real
/// `TimeTravelClient`, and at each window (1 h, 1 d, 1 w of blocks) report the
/// version archive's bytes (cumulative codec bytes, per block and per changed
/// cell, and the fixed-width alternative), the client index's size (points,
/// the stored-point payload, which is a lower bound, and the measured growth
/// of the process's resident set where the platform exposes it), and the
/// as-of latency (`finish_as_of`) for the oldest version of the window, its
/// middle and the current version, for the record changed in the most blocks
/// (worst case for the per-cell lookup) and a typical changed account. Every
/// as-of decode is checked against the probe record's own history, kept
/// outside the server.
fn run_archive<S: LweScheme>(
    cli: &Cli,
    trace: &EthDiffTrace,
    trace_name: &str,
    bpd: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = by_name(&cli.common.config)?;
    let world = build_world::<S>(cfg, cli)?;
    let (n_rec, w) = (world.layout.num_records(), world.layout.record_cells());
    let blocks = cli.archive_blocks.unwrap_or(7 * bpd).min(trace.n_blocks());
    if blocks == 0 {
        return Err("archive mode needs at least one block".into());
    }
    let windows = archive_windows(bpd, blocks);
    let bounds = world.bounds();

    // Probes, chosen before the replay so their history can be kept.
    let (hot, hot_changes) = most_changed_record((0..blocks).map(|b| trace.block(b)), n_rec)
        .ok_or("the replayed blocks change no record")?;
    let order = trace.prefix(blocks).first_seen_order();
    let typical = order[order.len() / 2] % n_rec;
    let probes = [("hot", hot, hot_changes), ("typical", typical, 0u32)];
    let k = world.k as usize;
    let rec_base = |r: u32| r as usize * w as usize;
    let mut history: Vec<Vec<Vec<u32>>> = probes
        .iter()
        .map(|&(_, r, _)| vec![world.initial[rec_base(r)..rec_base(r) + k].to_vec()])
        .collect();

    let (mut server, public) = world.server();
    let mut tt = TimeTravelClient::new(Client::<S>::new_parallel(&public, 0));
    let mut shadow = world.initial.clone();
    let mut rng = seeded_rng(cli.common.seed ^ 0xA2C4_17E5);
    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("t7_archive", ARCHIVE_COLUMNS)?;
    let rss0 = process_rss_bytes();
    println!(
        "t7_trace archive {}: {blocks} blocks of {trace_name}, N={n_rec}, ell={}, k={}, windows {:?}",
        cfg.name,
        world.layout.records_per_row(),
        world.k,
        windows
    );

    let (mut entries, mut codec_bytes, mut fixed_bits) = (0u64, 0u64, 0u64);
    let mut next_window = 0usize;
    for b in 0..blocks {
        let updates = block_updates(
            trace.block(b),
            n_rec,
            w,
            world.k,
            world.config.plaintext_bits(),
            &mut shadow,
        );
        let t = server.apply_batch(&updates)?;
        entries += t.len() as u64;
        codec_bytes += encode(&t).len() as u64;
        fixed_bits += t.fixed_width_bits(&bounds);
        tt.apply_transcript(&t)?;
        for (i, &(_, r, _)) in probes.iter().enumerate() {
            history[i].push(shadow[rec_base(r)..rec_base(r) + k].to_vec());
        }

        if next_window < windows.len() && b + 1 == windows[next_window].1 {
            let (label, wb) = (&windows[next_window].0, windows[next_window].1);
            next_window += 1;
            let rss_delta = match (rss0, process_rss_bytes()) {
                (Some(a), Some(c)) => c.saturating_sub(a).to_string(),
                _ => "-".to_string(),
            };
            for (i, &(pname, record, changes)) in probes.iter().enumerate() {
                let pending = tt.query(record, &mut rng)?;
                let answer = server.answer(pending.query())?;
                let version = (b + 1) as u32;
                let expected = |v: u32| -> Vec<u32> {
                    let mut rec =
                        world.initial[rec_base(record)..rec_base(record) + w as usize].to_vec();
                    rec[..k].copy_from_slice(&history[i][v as usize]);
                    rec
                };
                let stat_at = |v: u32| -> Result<Stats, Box<dyn std::error::Error>> {
                    let got = tt.finish_as_of(&pending, &answer, v)?;
                    assert_eq!(
                        got,
                        expected(v),
                        "as-of decode of record {record} at version {v} (window {label}) differs from its own history"
                    );
                    Ok(measure(cli.common.warmup, cli.common.reps, || {
                        tt.finish_as_of(black_box(&pending), black_box(&answer), black_box(v))
                            .expect("as-of at a checked version cannot fail")
                    }))
                };
                let oldest = stat_at(0)?;
                let mid = stat_at(version / 2)?;
                let current = stat_at(version)?;
                let mut row = vec![
                    "t7_archive".to_string(),
                    cfg.name.to_string(),
                    cfg.scheme.name().to_string(),
                    n_rec.to_string(),
                    cfg.record_bits.to_string(),
                    w.to_string(),
                    world.config.plaintext_bits().to_string(),
                    world.config.lwe_dim().to_string(),
                    world.layout.rows().to_string(),
                    world.layout.cols().to_string(),
                    world.layout.records_per_row().to_string(),
                    cli.common.seed.to_string(),
                    meta.git_commit.clone(),
                    meta.machine.clone(),
                    meta.build.clone(),
                    cli.common.reps.to_string(),
                    cli.common.warmup.to_string(),
                    trace_name.to_string(),
                    format!("account=record(id mod N);k={}", world.k),
                    world.k.to_string(),
                    label.clone(),
                    wb.to_string(),
                    entries.to_string(),
                    (entries as f64 / wb as f64).to_string(),
                    codec_bytes.to_string(),
                    (codec_bytes as f64 / wb as f64).to_string(),
                    (codec_bytes as f64 / entries.max(1) as f64).to_string(),
                    (fixed_bits as f64 / 8.0 / entries.max(1) as f64).to_string(),
                    entries.to_string(), // one stored point per entry (ArchiveIndex docs)
                    (entries * std::mem::size_of::<(u32, i32)>() as u64).to_string(),
                    rss_delta.clone(),
                    pname.to_string(),
                    record.to_string(),
                    changes.to_string(),
                ];
                row.extend(stats5(&oldest));
                row.extend(stats5(&mid));
                row.extend(stats5(&current));
                assert_eq!(row.len(), ARCHIVE_COLUMNS.len());
                sink.row(&row)?;
                println!(
                    "  window {label} ({wb} blocks) probe {pname}: {entries} entries, {:.2} B/entry, {:.0} B/block, as-of oldest {:.0} ns",
                    codec_bytes as f64 / entries.max(1) as f64,
                    codec_bytes as f64 / wb as f64,
                    oldest.median_ns
                );
            }
        }
    }
    Ok(())
}
