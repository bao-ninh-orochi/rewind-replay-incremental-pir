//! `f1_epoch` -- client work over an epoch vs the number of queries `Q`
//! (Sec. 4.5, Sec. 8.2). Paper config ID `F1` (`docs/paper-numbers.md`).
//!
//! # What this measures
//!
//! One *epoch* (the span between two pin moves the client itself decides
//! on -- not a fixed window) of `B = 64` batches of `tau = 256` `k-cells`
//! (`k = 8`) updates, for `Q` in `{1, 4, 16, 64, 256, 1024}` queries spread
//! evenly over the epoch, under each of the four real
//! `rrpir_uipir::policy` strategies: `rewind-fixed-pin` (`Never`),
//! `rewind-break-even` (`BreakEven`), `patch-every-batch` (`EveryBatch`),
//! `patch-before-query` (`BeforeEachQuery`). Every strategy uses on-the-fly
//! (never precomputed) queries, drawn fresh each time.
//!
//! Configs `frodo-16`/`simple-18` only (the plan's own choice for this
//! bench); any config `by_name` resolves will run, but only these two are
//! in the paper matrix.
//!
//! # Timing discipline
//!
//! "The timed client work per strategy" (the plan's own phrase) is exactly
//! three things, each timed with a plain `Instant` inside one whole
//! -epoch run (`run_epoch`, below) rather than the generic per-call
//! `measure()` harness, since the operation being measured *is* an entire
//! stateful history, not a repeatable stateless call:
//! `Client::apply_transcript` (every batch, every strategy -- maintenance
//! is paid regardless of the policy), `Client::move_pin_by_patch`
//! (whenever the policy decides `MovePin`), and `Client::finish`
//! (`Rewind`+`Recover`+`Replay`, bundled, once per query). Query generation
//! (`Client::query`) and the server's `Answer` are identical across every
//! strategy and are excluded from all three of the above; they are instead
//! measured once per config (a throwaway client/server, `measure()`'s usual
//! warm-up+reps) and copied into every row.
//!
//! A whole epoch (fresh `Server`+`Client`+policy, same seed) is run
//! `--warmup` times (discarded) then `--reps` times (each rep's three
//! summed durations recorded as one sample), so `Stats::from_samples`
//! builds the usual five-number summary over genuinely repeated identical
//! work -- the warm-up-then-reps principle applied at the granularity of
//! "one epoch" rather than "one primitive call", since that is what varies
//! by strategy here. Exact op counts (`rrpir_uipir::OpCounts`) are
//! deterministic given the fixed seed and are captured once per (strategy,
//! Q) rather than re-derived every repetition.
//!
//! `client_total_ns = maintain + patch + finish` (the full per-epoch
//! wall-clock this bench exists to compare). `strategy_ns = maintain +
//! patch` (the part that differs structurally between strategies, isolated
//! from the roughly strategy-independent decode cost inside `finish`).
//! `ratio_vs_patch_every_batch` divides by `patch-every-batch`'s own
//! `client_total_ns` median at the same `(config, Q)`.
//!
//! # Self-check
//!
//! Every query's `Client::finish` result is checked against the live
//! server database's value at the same index, for every strategy, every
//! `Q`, every repetition -- aborting immediately on mismatch.
//!
//! # Expected wall-clock
//!
//! `Client::query` and `Server::answer` are untimed here (module docs), but
//! still real work every epoch pays: `Answer` alone is `Theta(N̂*w)`, `Frodo`
//! shapes take `ell=1` so `N̂` *is* the row count `rho` (no packing headroom
//! -- `frodo-16`'s `rho=2^16`), and this bench calls it once per query, `Q`
//! times, for every one of `warmup+reps` repetitions of every strategy. At
//! `Q=1024` and a paper config this dominates the run time and can take
//! several minutes; `dev-frodo`/`dev-simple` (`scripts/smoke.sh`) use a
//! much smaller epoch shape and `Q` list (`EpochShape::for_config`,
//! `Q_VALUES_DEV`) and finish in well under a second, since neither the
//! batch shape nor the query count there depends on the deployed LWE
//! dimension.

use clap::Parser;
use rand::RngExt;
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::{PaperConfig, SchemeKind, by_name};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::measure::{Stats, measure};
use rrpir_bench::staleness_build::{Spread, k_cells_batch};
use rrpir_bench::workload::{random_records, seeded_rng};
use rrpir_lwe::{Database, Layout, LweConfig, LweScheme, Setup, random_seed, setup_parallel};
use rrpir_uipir::{
    BeforeEachQuery, BreakEven, Client, Decision, EveryBatch, Never, PinPolicy, PolicyEvent, Server,
};
use std::hint::black_box;
use std::time::Instant;

/// Batches per epoch (paper scale).
const NUM_BATCHES: u32 = 64;
/// Operations per batch (paper scale).
const TAU: u32 = 256;
/// Cells changed per operation.
const K_CELLS: u32 = 8;
/// Query counts swept per paper config.
const Q_VALUES: &[u32] = &[1, 4, 16, 64, 256, 1024];
/// Query counts swept per `dev-*` config (`scripts/smoke.sh`): a short
/// prefix of `Q_VALUES` -- enough to exercise every code path (including a
/// `Q` past a policy's typical first move) without paying `Q_VALUES`'s top
/// end, whose per-query decode cost this bench pays `warmup+reps` times
/// over for every strategy.
const Q_VALUES_DEV: &[u32] = &[1, 4, 16];

fn q_values_for_config(name: &str) -> &'static [u32] {
    if name.starts_with("dev-") {
        Q_VALUES_DEV
    } else {
        Q_VALUES
    }
}

/// The epoch's batch shape: `num_batches` batches of `tau` `k-cells`
/// (`k_cells` cells each) updates. `EveryBatch`/`BeforeEachQuery` patch
/// `Theta(n*tau*k_cells)` once per batch regardless of `Q`, and `n` is
/// always the real deployed LWE dimension (`--config` only changes the
/// database shape, never `n`) -- so a `dev-*` config (as
/// `scripts/smoke.sh` always passes) needs a much smaller shape to stay
/// fast; a paper config uses the plan's own `NUM_BATCHES`/`TAU`/`K_CELLS`.
#[derive(Clone, Copy, Debug)]
struct EpochShape {
    num_batches: u32,
    tau: u32,
    k_cells: u32,
}

impl EpochShape {
    fn for_config(name: &str) -> Self {
        if name.starts_with("dev-") {
            Self {
                num_batches: 4,
                tau: 8,
                k_cells: 2,
            }
        } else {
            Self {
                num_batches: NUM_BATCHES,
                tau: TAU,
                k_cells: K_CELLS,
            }
        }
    }
}

#[derive(Parser)]
#[command(about = "F1: client work over an epoch vs the number of queries Q (Sec. 4.5, 8.2).")]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,
}

#[derive(Clone, Copy, Debug)]
enum StrategyKind {
    Never,
    BreakEven,
    EveryBatch,
    BeforeEachQuery,
}

impl StrategyKind {
    const ALL: [StrategyKind; 4] = [
        StrategyKind::Never,
        StrategyKind::BreakEven,
        StrategyKind::EveryBatch,
        StrategyKind::BeforeEachQuery,
    ];

    fn name(self) -> &'static str {
        match self {
            StrategyKind::Never => "rewind-fixed-pin",
            StrategyKind::BreakEven => "rewind-break-even",
            StrategyKind::EveryBatch => "patch-every-batch",
            StrategyKind::BeforeEachQuery => "patch-before-query",
        }
    }
}

/// Exact op counts and the three timed totals for one whole-epoch run.
#[derive(Clone, Copy, Debug, Default)]
struct EpochResult {
    maintain_ns: f64,
    patch_ns: f64,
    finish_ns: f64,
    maintain_ops: u64,
    rewind_ops: u64,
    patch_ops: u64,
    pin_moves: u32,
}

/// How many queries land after each of `num_batches` batches (queries
/// spread evenly; several may share one batch boundary when `q >
/// num_batches`).
fn queries_per_batch(num_batches: u32, q: u32) -> Vec<u32> {
    let mut counts = vec![0u32; num_batches as usize];
    for i in 0..q {
        let pos = ((u64::from(i) * u64::from(num_batches)) / u64::from(q)) as usize;
        counts[pos.min(num_batches as usize - 1)] += 1;
    }
    counts
}

/// Move the pin, timed, folding the cost into `result`.
fn timed_move<S: LweScheme>(
    client: &mut Client<S>,
    policy: &mut impl PinPolicy,
    result: &mut EpochResult,
) -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    let ops = client.move_pin_by_patch()?;
    result.patch_ns += t0.elapsed().as_nanos() as f64;
    result.patch_ops += ops as u64;
    result.pin_moves += 1;
    policy.pin_moved();
    Ok(())
}

/// One whole epoch: `NUM_BATCHES` batches of `TAU` `k-cells` updates, `Q`
/// on-the-fly queries spread evenly, driven by `policy`. `base` is cloned
/// into a fresh `Server`/`Client` pair so every call starts from identical
/// initial conditions. Self-checks every query against the live server
/// database.
fn run_epoch<S: LweScheme, P: PinPolicy + Default>(
    base: &Setup<S>,
    layout: Layout,
    config: LweConfig,
    shape: EpochShape,
    q: u32,
    seed: u64,
) -> Result<EpochResult, Box<dyn std::error::Error>> {
    let cloned = Setup {
        params: base.params.clone(),
        matrix: base.matrix.clone(),
        db: base.db.clone(),
        hint: base.hint.clone(),
    };
    let (mut server, public) = Server::new(cloned, 0);
    let mut client = Client::<S>::new(&public, 0);
    let mut rng = seeded_rng(seed);
    let mut policy = P::default();
    let ell = layout.records_per_row();

    let mut result = EpochResult::default();
    let per_batch_queries = queries_per_batch(shape.num_batches, q);

    for (b, &num_queries) in per_batch_queries.iter().enumerate() {
        let batch = k_cells_batch(
            server.db(),
            layout,
            config.plaintext_bits(),
            shape.tau,
            shape.k_cells,
            Spread::Uniform,
            &mut rng,
        );
        let trans = server.apply_batch(&batch)?;

        let t0 = Instant::now();
        client.apply_transcript(&trans)?;
        result.maintain_ns += t0.elapsed().as_nanos() as f64;
        result.maintain_ops += trans.len() as u64;

        let decision = policy.observe(
            PolicyEvent::Batch {
                entries: trans.len(),
            },
            client.public_staleness(),
        );
        if decision == Decision::MovePin {
            timed_move(&mut client, &mut policy, &mut result)?;
        }

        for _ in 0..num_queries {
            let before = policy.observe(PolicyEvent::BeforeQuery, client.public_staleness());
            if before == Decision::MovePin {
                timed_move(&mut client, &mut policy, &mut result)?;
            }

            let index = rng.random_range(0..layout.num_records());
            let pending = client.query(index, &mut rng)?;
            let ans = server.answer(pending.query())?;

            let residue = index % ell;
            let ops_restricted: u64 = client
                .staleness()
                .records()
                .filter(|(record, _)| record % ell == residue)
                .map(|(_, cells)| cells.len() as u64)
                .sum();
            result.rewind_ops += ops_restricted;

            let t0 = Instant::now();
            let decoded = client.finish(&pending, &ans)?;
            result.finish_ns += t0.elapsed().as_nanos() as f64;

            assert_eq!(
                decoded,
                server.db().record(index),
                "batch={b} index={index}: Client::finish mismatch against the live database"
            );

            let after = policy.observe(PolicyEvent::AfterQuery, client.public_staleness());
            if after == Decision::MovePin {
                timed_move(&mut client, &mut policy, &mut result)?;
            }
        }
    }

    Ok(result)
}

/// Run `warmup+reps` whole epochs for one `(strategy, q)`, the same seed
/// every time (so repeated runs measure timing variance of identical
/// work); op counts are deterministic given that seed and are read off the
/// last (a `reps`-th) repetition.
fn run_strategy<S: LweScheme>(
    kind: StrategyKind,
    base: &Setup<S>,
    layout: Layout,
    config: LweConfig,
    shape: EpochShape,
    q: u32,
    common: &CommonArgs,
) -> Result<(Stats, Stats, EpochResult), Box<dyn std::error::Error>> {
    let seed = common.seed;
    let warmup = common.warmup;
    let reps = common.reps;
    let mut client_total_samples = Vec::with_capacity(reps as usize);
    let mut strategy_samples = Vec::with_capacity(reps as usize);
    let mut last = EpochResult::default();

    for i in 0..(warmup + reps) {
        let result = match kind {
            StrategyKind::Never => run_epoch::<S, Never>(base, layout, config, shape, q, seed)?,
            StrategyKind::BreakEven => {
                run_epoch::<S, BreakEven>(base, layout, config, shape, q, seed)?
            }
            StrategyKind::EveryBatch => {
                run_epoch::<S, EveryBatch>(base, layout, config, shape, q, seed)?
            }
            StrategyKind::BeforeEachQuery => {
                run_epoch::<S, BeforeEachQuery>(base, layout, config, shape, q, seed)?
            }
        };
        if i >= warmup {
            let client_total = result.maintain_ns + result.patch_ns + result.finish_ns;
            let strategy_ns = result.maintain_ns + result.patch_ns;
            client_total_samples.push(black_box(client_total));
            strategy_samples.push(black_box(strategy_ns));
        }
        last = result;
    }

    Ok((
        Stats::from_samples(&client_total_samples),
        Stats::from_samples(&strategy_samples),
        last,
    ))
}

#[rustfmt::skip]
const HEADER: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "reps", "warmup", "num_batches", "tau", "k_cells",
    "strategy", "q",
    "query_median_ns", "query_mean_ns", "query_min_ns", "query_max_ns", "query_stddev_ns",
    "answer_median_ns", "answer_mean_ns", "answer_min_ns", "answer_max_ns", "answer_stddev_ns",
    "client_total_median_ns", "client_total_mean_ns", "client_total_min_ns",
    "client_total_max_ns", "client_total_stddev_ns",
    "strategy_median_ns", "strategy_mean_ns", "strategy_min_ns", "strategy_max_ns",
    "strategy_stddev_ns",
    "pin_moves", "count_maintain", "count_rewind", "count_patch",
    "maintain_ops", "rewind_ops", "patch_ops",
    "ratio_vs_patch_every_batch", "paper_bound_q_plus_1_over_n",
];

fn stats_fields(s: &Stats) -> [String; 5] {
    [
        s.median_ns.to_string(),
        s.mean_ns.to_string(),
        s.min_ns.to_string(),
        s.max_ns.to_string(),
        s.stddev_ns.to_string(),
    ]
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let common = cli.common;
    let cfg = by_name(&common.config)?;
    match cfg.scheme {
        SchemeKind::Frodo => run::<rrpir_lwe::Frodo>(cfg, &common),
        SchemeKind::Simple => run::<rrpir_lwe::Simple>(cfg, &common),
    }
}

fn run<S: LweScheme>(
    cfg: &PaperConfig,
    common: &CommonArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let (config, layout) = cfg.resolve(common.lwe_dim)?;
    let mut rng = seeded_rng(common.seed);

    let records = random_records(
        &mut rng,
        layout.num_records(),
        layout.record_cells(),
        config.plaintext_bits(),
    );
    let db = Database::from_records(layout, &records, config.plaintext_bits())?;
    // `records` is fully copied into `db`; keeping it alive for the rest of
    // the run would otherwise idle at the database's own size for no
    // further use (S8 finding F-A1).
    drop(records);
    let seed = random_seed(&mut rng);
    // Untimed preamble: never measured by this bench, so the parallel,
    // bit-identical path is exactly the case it exists for.
    let base = setup_parallel::<S>(config, db, seed)?;

    let warmup = common.warmup;
    let reps = common.reps;
    let n = config.lwe_dim() as f64;
    let shape = EpochShape::for_config(&common.config);

    // query_ns / answer_ns: identical across every strategy, measured once
    // on a throwaway client/server pair and copied into every row.
    let (query_stats, answer_stats) = {
        let cloned = Setup {
            params: base.params.clone(),
            matrix: base.matrix.clone(),
            db: base.db.clone(),
            hint: base.hint.clone(),
        };
        let (server, public) = Server::new(cloned, 0);
        // This probe client's prepared queue is never populated (no
        // `.prepare()` call anywhere below): `Client::query` does
        // conditionally consume one queued item per call when the queue is
        // nonempty, but with the queue permanently empty here, every call
        // takes the "fresh" path instead, drawing new randomness and
        // touching neither the database nor `F` -- genuinely repeatable, as
        // `measure`'s calibration now requires (verified against
        // `rrpir_uipir::Client::query`'s source, not assumed).
        let mut client = Client::<S>::new(&public, 0);
        let mut rng2 = seeded_rng(common.seed ^ 0xF1F1_F1F1_F1F1_F1F1);
        let index = layout.num_records() / 2;
        let query_stats = measure(warmup, reps, || {
            client
                .query(index, &mut rng2)
                .expect("query at a self-checked config cannot fail")
        });
        let pending = client.query(index, &mut rng2)?;
        let answer_stats = measure(warmup, reps, || {
            server
                .answer(black_box(pending.query()))
                .expect("answer at a self-checked config cannot fail")
        });
        (query_stats, answer_stats)
    };

    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("f1_epoch", HEADER)?;

    for &q in q_values_for_config(&common.config) {
        let mut per_strategy: Vec<(StrategyKind, Stats, Stats, EpochResult)> = Vec::new();
        for kind in StrategyKind::ALL {
            let (client_total, strategy_stats, last) =
                run_strategy::<S>(kind, &base, layout, config, shape, q, common)?;
            per_strategy.push((kind, client_total, strategy_stats, last));
        }

        let every_batch_median = per_strategy
            .iter()
            .find(|(kind, ..)| matches!(kind, StrategyKind::EveryBatch))
            .map(|(_, client_total, ..)| client_total.median_ns)
            .expect("EveryBatch is always present in StrategyKind::ALL");

        for (kind, client_total, strategy_stats, last) in &per_strategy {
            let mut row = vec![
                "f1_epoch".to_string(),
                cfg.name.to_string(),
                S::NAME.to_string(),
                layout.num_records().to_string(),
                cfg.record_bits.to_string(),
                layout.record_cells().to_string(),
                config.plaintext_bits().to_string(),
                config.lwe_dim().to_string(),
                layout.rows().to_string(),
                layout.cols().to_string(),
                layout.records_per_row().to_string(),
                common.seed.to_string(),
                meta.git_commit.clone(),
                meta.machine.clone(),
                reps.to_string(),
                warmup.to_string(),
                shape.num_batches.to_string(),
                shape.tau.to_string(),
                shape.k_cells.to_string(),
                kind.name().to_string(),
                q.to_string(),
            ];
            row.extend(stats_fields(&query_stats));
            row.extend(stats_fields(&answer_stats));
            row.extend(stats_fields(client_total));
            row.extend(stats_fields(strategy_stats));
            row.push(last.pin_moves.to_string());
            row.push(shape.num_batches.to_string()); // count_maintain: every strategy folds every batch.
            row.push(q.to_string()); // count_rewind: one Rewind per query.
            row.push(last.pin_moves.to_string()); // count_patch: one patch per move.
            row.push(last.maintain_ops.to_string());
            row.push(last.rewind_ops.to_string());
            row.push(last.patch_ops.to_string());
            row.push((client_total.median_ns / every_batch_median).to_string());
            row.push(((f64::from(q) + 1.0) / n).to_string());
            sink.row(&row)?;
        }

        println!(
            "f1_epoch {}/{} q={q}: {} strategies written (patch-every-batch client_total median = {:.0}ns)",
            cfg.name,
            S::NAME,
            per_strategy.len(),
            every_batch_median,
        );
    }

    Ok(())
}
