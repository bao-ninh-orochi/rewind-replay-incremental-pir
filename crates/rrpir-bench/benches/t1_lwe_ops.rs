//! `t1_lwe_ops` -- the base-scheme half of Table 1 (Sec. 8.1): `Setup`,
//! `Query` (+ prepared), `Answer`, `Recover` (+ prepared) costs and wire
//! sizes, for one paper config and one LWE backend per run. Paper config ID
//! `T1` (`docs/paper-numbers.md`).
//!
//! # What this measures
//!
//! Every base-scheme operation `rrpir-lwe` exposes (paper Fig. 3, plus the
//! FrodoPIR Fig. 1 query-precomputation pair): `Setup` (timed once, serial
//! -- never `setup_parallel`, which exists only for untimed preambles
//! elsewhere), `Query`, `Answer` (+ throughput in GB/s, both a raw
//! cell-matrix and a logical-database framing -- see
//! `rrpir_bench::throughput` for exactly what each counts and why they
//! differ), `Recover`, and their precomputed-query counterparts
//! `prepare`/`query_prepared`/`recover_prepared`. `Rewind`, `Replay`, and the
//! hint patch are the other half of Table 1 (`t1_staleness_ops`).
//!
//! Each run resolves one paper config (`--config`) to `(LweConfig, Layout)`
//! and dispatches to that config's own scheme (`Frodo` or `Simple`),
//! writing one row to `results/t1_lwe_ops.csv`. A fixed record index is
//! queried and decoded once via each of the plain and prepared paths,
//! checked against the known plaintext before any timing loop runs -- a
//! wrong measurement is worse than none.
//!
//! # Timing discipline
//!
//! `Setup` runs exactly once (no warm-up, no repetitions): at paper scale it
//! is far too expensive to repeat (`simple-20`'s `Setup` alone is on the
//! order of `10^12` multiply-adds), and the paper claims only its
//! asymptotic cost for this operation. This is a deliberate, scoped
//! exception to the warm-up-then-`R`-repetitions rule, applying to `Setup`
//! alone. Every other operation runs `--warmup` untimed iterations then
//! `--reps` timed ones (`rrpir_bench::measure`), with the operation's inputs
//! and output `std::hint::black_box`ed and all data setup (record
//! generation, building the query/answer objects reused across reps) done
//! outside the timed closure.

use clap::Parser;
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::{PaperConfig, SchemeKind, by_name};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::measure::{Stats, measure, measure_batched};
use rrpir_bench::throughput;
use rrpir_bench::workload::{random_records, seeded_rng};
use rrpir_lwe::{
    Database, Frodo, LweScheme, Simple, answer, prepare, query, query_prepared, random_seed,
    recover, recover_prepared, setup, size,
};
use std::hint::black_box;

#[derive(Parser)]
#[command(
    about = "Base-scheme half of Table 1: Setup/Query/Answer/Recover costs and sizes (Sec. 8.1)."
)]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,
}

#[rustfmt::skip]
const HEADER: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build", "reps", "warmup",
    "setup_s",
    "hint_bytes", "query_bytes", "answer_bytes", "params_bytes",
    "query_median_ns", "query_mean_ns", "query_min_ns", "query_max_ns", "query_stddev_ns",
    "prepare_median_ns", "prepare_mean_ns", "prepare_min_ns", "prepare_max_ns", "prepare_stddev_ns",
    "query_prepared_median_ns", "query_prepared_mean_ns", "query_prepared_min_ns",
    "query_prepared_max_ns", "query_prepared_stddev_ns",
    "answer_median_ns", "answer_mean_ns", "answer_min_ns", "answer_max_ns", "answer_stddev_ns",
    "answer_gbps_cells", "answer_gbps_logical",
    "recover_median_ns", "recover_mean_ns", "recover_min_ns", "recover_max_ns", "recover_stddev_ns",
    "recover_prepared_median_ns", "recover_prepared_mean_ns", "recover_prepared_min_ns",
    "recover_prepared_max_ns", "recover_prepared_stddev_ns",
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
        SchemeKind::Frodo => run::<Frodo>(cfg, &common),
        SchemeKind::Simple => run::<Simple>(cfg, &common),
    }
}

fn run<S: LweScheme>(
    cfg: &PaperConfig,
    common: &CommonArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let (config, layout) = cfg.resolve(common.lwe_dim)?;
    let mut rng = seeded_rng(common.seed);

    // Data generation and DB construction: outside every timer.
    let records = random_records(
        &mut rng,
        layout.num_records(),
        layout.record_cells(),
        config.plaintext_bits(),
    );
    let index = layout.num_records() / 2;
    let expected: Vec<u32> = records[layout.record_range(index)].to_vec();
    let db = Database::from_records(layout, &records, config.plaintext_bits())?;
    // `records` is fully copied into `db`; keeping it alive for the rest of
    // the run would otherwise idle at the database's own size (4.3 GB at
    // simple-20) and risk pushing the process into macOS's memory
    // compressor (S8 finding F-A1: this exact bench, at this exact config,
    // is the one that surfaced it -- see REPRODUCIBILITY.md).
    drop(records);
    let seed = random_seed(&mut rng);

    // Setup: timed once, serial (never setup_parallel for a timed setup_s;
    // see the module docs for why this is the one operation exempt from
    // warm-up-then-reps).
    let (bundle, setup_s) = {
        let config = black_box(config);
        let db = black_box(db);
        let seed = black_box(seed);
        let t0 = std::time::Instant::now();
        let bundle = setup::<S>(config, db, seed)?;
        let dt = t0.elapsed().as_secs_f64();
        (black_box(bundle), dt)
    };

    // Wire sizes and the objects the self-checks and the answer/recover
    // timing loops reuse (untimed: building them is data setup, not the
    // measured operation).
    let (query_obj, query_state) = query::<S, _>(&bundle.params, &bundle.matrix, index, &mut rng)?;
    let answer_obj = answer(&bundle.db, &query_obj)?;
    let hint_bytes = size::hint_byte_size(&bundle.hint);
    let query_bytes = size::query_byte_size(&query_obj);
    let answer_bytes = size::answer_byte_size(&answer_obj);
    let params_bytes = size::public_params_byte_size();

    // Self-check (outside every timer): the plain decode must recover the
    // known plaintext record. A wrong measurement is worse than none.
    let decoded = recover::<S>(&bundle.params, &bundle.hint, &query_state, &answer_obj)?;
    assert_eq!(
        decoded,
        expected,
        "{}/{}: plain decode mismatch at record {index} -- aborting rather than report a wrong number",
        cfg.name,
        S::NAME
    );

    // Self-check for the prepared path too -- a second measured code path,
    // same bar.
    {
        let prepared = prepare::<S, _>(&bundle.params, &bundle.matrix, &bundle.hint, &mut rng);
        let (q, st) = query_prepared::<S>(&bundle.params, prepared, index)?;
        let ans = answer(&bundle.db, &q)?;
        let decoded = recover_prepared::<S>(&bundle.params, &st, &ans)?;
        assert_eq!(
            decoded,
            expected,
            "{}/{}: prepared decode mismatch at record {index} -- aborting rather than report a wrong number",
            cfg.name,
            S::NAME
        );
    }

    let warmup = common.warmup;
    let reps = common.reps;

    // Query: fresh (s, e) each call; cost is independent of the index.
    let query_stats = measure(warmup, reps, || {
        query::<S, _>(
            black_box(&bundle.params),
            black_box(&bundle.matrix),
            index,
            &mut rng,
        )
        .expect("query at a self-checked config cannot fail")
    });

    // Prepare: same cost shape as Query, plus the c = s.H product.
    let prepare_stats = measure(warmup, reps, || {
        prepare::<S, _>(
            black_box(&bundle.params),
            black_box(&bundle.matrix),
            black_box(&bundle.hint),
            &mut rng,
        )
    });

    // QueryPrepared: O(1) per the docs, so its input (a PreparedQuery) must
    // already exist -- `prepare` runs (untimed) immediately before each
    // timed call (`measure_batched`), isolating just the bind-to-index step
    // inside the timed closure. Never a pre-built pool of `warmup+reps`
    // PreparedQuerys held simultaneously: at `frodo-18` scale each one's
    // `error`/`b0` vectors are `rho`-sized (~1 MB apiece), and this crate's
    // history includes a paper-scale run where a pool exactly like that,
    // elsewhere in this bench family, did not fit in memory and corrupted
    // its own measurement with swap I/O.
    let query_prepared_stats = measure_batched(
        warmup,
        reps,
        || prepare::<S, _>(&bundle.params, &bundle.matrix, &bundle.hint, &mut rng),
        |prepared| {
            query_prepared::<S>(&bundle.params, black_box(prepared), index)
                .expect("query_prepared at a self-checked config cannot fail")
        },
    );

    // Answer: the same query object is reused (building it is data setup,
    // not the timed operation); + GB/s in two framings (rrpir_bench::throughput
    // -- cells_bytes is the full stored rho*omega matrix, logical_bytes is
    // num_records*record_bits/8, deliberately not layout.record_cells()*
    // plaintext_bits, which over-counts whenever plaintext_bits does not
    // evenly divide record_bits, e.g. frodo-16/frodo-18/simple-18).
    let answer_stats = measure(warmup, reps, || {
        answer(black_box(&bundle.db), black_box(&query_obj))
            .expect("answer at a self-checked config cannot fail")
    });
    let answer_s = answer_stats.median_ns / 1.0e9;
    let (cells_bytes, logical_bytes) = throughput::answer_bytes(&layout, cfg.record_bits);
    let answer_gbps_cells = cells_bytes as f64 / answer_s / 1.0e9;
    let answer_gbps_logical = logical_bytes as f64 / answer_s / 1.0e9;

    // Recover: the same (query_state, answer) pair is reused across reps.
    let recover_stats = measure(warmup, reps, || {
        recover::<S>(
            &bundle.params,
            black_box(&bundle.hint),
            black_box(&query_state),
            black_box(&answer_obj),
        )
        .expect("recover at a self-checked config cannot fail")
    });

    // RecoverPrepared: like Recover, a single self-checked (PreparedState,
    // Answer) pair, built once outside the timer, is reused across every
    // call -- recover_prepared only reads from its inputs (Θ(w), no matvec),
    // never mutates or consumes them, so it is repeatable exactly as
    // `measure`'s contract requires (unlike `query_prepared`, which
    // consumes a `PreparedQuery` by value and so still needs
    // `measure_batched`, above).
    let recover_prepared_pair = {
        let prepared = prepare::<S, _>(&bundle.params, &bundle.matrix, &bundle.hint, &mut rng);
        let (q, st) = query_prepared::<S>(&bundle.params, prepared, index)
            .expect("query_prepared at a self-checked config cannot fail");
        let ans = answer(&bundle.db, &q).expect("answer at a self-checked config cannot fail");
        (st, ans)
    };
    let recover_prepared_stats = measure(warmup, reps, || {
        recover_prepared::<S>(
            &bundle.params,
            black_box(&recover_prepared_pair.0),
            black_box(&recover_prepared_pair.1),
        )
        .expect("recover_prepared at a self-checked config cannot fail")
    });

    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("t1_lwe_ops", HEADER)?;
    let mut row = vec![
        "t1_lwe_ops".to_string(),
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
        meta.build.clone(),
        reps.to_string(),
        warmup.to_string(),
        setup_s.to_string(),
        hint_bytes.to_string(),
        query_bytes.to_string(),
        answer_bytes.to_string(),
        params_bytes.to_string(),
    ];
    row.extend(stats_fields(&query_stats));
    row.extend(stats_fields(&prepare_stats));
    row.extend(stats_fields(&query_prepared_stats));
    row.extend(stats_fields(&answer_stats));
    row.push(answer_gbps_cells.to_string());
    row.push(answer_gbps_logical.to_string());
    row.extend(stats_fields(&recover_stats));
    row.extend(stats_fields(&recover_prepared_stats));
    sink.row(&row)?;

    println!(
        "t1_lwe_ops {}/{}: setup={setup_s:.3}s hint={hint_bytes}B query_median={:.0}ns answer_median={:.0}ns ({answer_gbps_logical:.3} GB/s logical) recover_median={:.0}ns",
        cfg.name,
        S::NAME,
        query_stats.median_ns,
        answer_stats.median_ns,
        recover_stats.median_ns,
    );

    Ok(())
}
