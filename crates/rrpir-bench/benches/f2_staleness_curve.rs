//! `f2_staleness_curve` -- the per-query client cost curve versus staleness
//! `c` (Sec. 8.1: "at most doubles ... while `c <= nw`"). Paper config ID
//! `F2` (`docs/paper-numbers.md`).
//!
//! # What this measures
//!
//! For one paper config and backend, walks a log-spaced grid of target
//! supports `c` from `0` to `min(8*n*w, N̂*w)`
//! (`rrpir_bench::staleness_build::log_grid`), for both cell-change spreads
//! (`uniform`, `records` -- both run every time, one CSV row per `(c,
//! spread)`; the fairness note in the plan wants both, so this bench does
//! not gate either behind a flag). At each point it measures `Query`,
//! restricted and full `Rewind`, `Recover`, and `Replay` as five
//! *independent* timed operations (never bundled through
//! `rrpir_uipir::Client`, which only exposes the restricted-rewind path
//! bundled with `Recover`+`Replay`) -- the same lower-level functions T1
//! measures, called directly with data built from a real, growing
//! `rrpir_uipir::Staleness` so `c` is exact.
//!
//! The client's pin never moves in this bench (there is no patch call
//! anywhere): `F` only ever grows, exactly matching "staleness since the
//! pin" as the paper's cost table means it. Growth is incremental
//! (`rrpir_bench::staleness_build::GrowingStaleness`) across the ascending
//! grid, so the whole grid costs `O(final c)` of `DBMutation` work rather
//! than rebuilding at every point.
//!
//! # Timing discipline
//!
//! `query_ns` does not depend on `c` (Query never reads the database or
//! `F`), so it is measured once per config and copied into every row
//! rather than re-measured at each grid point. `rewind_full_ns`/
//! `rewind_restricted_ns` each run on one scratch answer, cloned once
//! outside the timer and mutated in place across every repeated call: both
//! mutate their answer in place, but the multiply-add count neither depends
//! on nor is corrupted by the buffer's drifting contents (S8/D2; see
//! `t1_staleness_ops.rs`'s matching fix for the full reasoning). `recover_ns`
//! and `replay_ns` reuse one already-rewound-to-the-pin input across every
//! repetition (neither mutates its input). **There is no server-Rewind
//! column**: `Server::answer_rewound` runs the exact same `rewind` call as
//! `rewind_full_ns` (after an `Answer` this bench excludes), so such a column
//! was a second copy of `rewind_full_*` and is gone; read the server's Rewind
//! off `rewind_full_*`. The lazy decode (`recover_lazy`, no Rewind, no
//! Replay) is timed in full and restricted form (`lazy_*`), and
//! `client_total_lazy_ns` is `Query + lazy_restricted` next to
//! `client_total_ns` (`Query + Rewind + Recover + Replay`).
//!
//! # Self-checks
//!
//! At every grid point the lazy decode is asserted equal to the live
//! record. Once per config, before the grid loop: a fresh `Query`/`Answer`/
//! `Recover` round-trip against the known initial record (`c=0`). Once per
//! `(config, spread)`, after the grid loop: the full `Rewind`+`Recover`+
//! `Replay` pipeline at the *largest* achieved `c` reproduces the live
//! database's current value at the queried index bit for bit -- the
//! meaningful stress case, since `c=0`'s pipeline is the identity.

use clap::Parser;
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::{PaperConfig, SchemeKind, by_name};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::measure::{Stats, measure};
use rrpir_bench::staleness_build::{GrowingStaleness, Spread, log_grid};
use rrpir_bench::workload::{random_records, seeded_rng};
use rrpir_lwe::{
    CellDelta, Database, LweScheme, Setup, answer, query, random_seed, recover, recover_lazy,
    setup_parallel,
};
use rrpir_uipir::{Server, Staleness, TranscriptBounds, replay, rewind, rewind_restricted};
use std::hint::black_box;

#[derive(Parser)]
#[command(about = "F2: per-query client cost vs staleness c (Sec. 8.1).")]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    /// Number of log-spaced grid points between 0 and the max c (plus the
    /// endpoints); the plan does not fix an exact count.
    #[arg(long, default_value_t = 12)]
    grid_points: usize,
}

#[rustfmt::skip]
const HEADER: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build", "reps", "warmup",
    "spread", "c", "c_over_nw",
    "query_median_ns", "query_mean_ns", "query_min_ns", "query_max_ns", "query_stddev_ns",
    "rewind_restricted_median_ns", "rewind_restricted_mean_ns", "rewind_restricted_min_ns",
    "rewind_restricted_max_ns", "rewind_restricted_stddev_ns",
    "rewind_full_median_ns", "rewind_full_mean_ns", "rewind_full_min_ns", "rewind_full_max_ns",
    "rewind_full_stddev_ns",
    "recover_median_ns", "recover_mean_ns", "recover_min_ns", "recover_max_ns", "recover_stddev_ns",
    "replay_median_ns", "replay_mean_ns", "replay_min_ns", "replay_max_ns", "replay_stddev_ns",
    "client_total_ns",
    // The lazy (secret-side) decode `recover_lazy` replaces Rewind + Recover +
    // Replay: `lazy_*` is the whole decode (it includes Recover's n*w part).
    "lazy_full_median_ns", "lazy_full_mean_ns", "lazy_full_min_ns", "lazy_full_max_ns",
    "lazy_full_stddev_ns",
    "lazy_restricted_median_ns", "lazy_restricted_mean_ns", "lazy_restricted_min_ns",
    "lazy_restricted_max_ns", "lazy_restricted_stddev_ns",
    "client_total_lazy_ns",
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
        SchemeKind::Frodo => run::<rrpir_lwe::Frodo>(cfg, &common, cli.grid_points),
        SchemeKind::Simple => run::<rrpir_lwe::Simple>(cfg, &common, cli.grid_points),
    }
}

fn run<S: LweScheme>(
    cfg: &PaperConfig,
    common: &CommonArgs,
    grid_points: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let (config, layout) = cfg.resolve(common.lwe_dim)?;
    let mut rng = seeded_rng(common.seed);

    let records = random_records(
        &mut rng,
        layout.num_records(),
        layout.record_cells(),
        config.plaintext_bits(),
    );
    let index = layout.num_records() / 2;
    let expected_initial: Vec<u32> = records[layout.record_range(index)].to_vec();
    let db = Database::from_records(layout, &records, config.plaintext_bits())?;
    // `records` is fully copied into `db`; keeping it alive for the rest of
    // the run would otherwise idle at the database's own size for no
    // further use (S8 finding F-A1).
    drop(records);
    let seed = random_seed(&mut rng);

    // Setup: the one expensive, untimed operation, run exactly once, and
    // never timed by this bench -- so, unlike a bench that measures Setup
    // itself, using the multi-threaded (bit-identical) setup_parallel here
    // is exactly the "bench preamble" case that function exists for, and
    // meaningfully speeds up the paper-scale configs. Each spread below
    // gets its own Server built from a clone of the resulting pieces,
    // rather than re-running Setup.
    let bundle = setup_parallel::<S>(config, db, seed)?;

    // Self-check #1 (outside every timer): a fresh, un-rewound round trip
    // against the known initial record, at c=0.
    {
        let (q, st) = query::<S, _>(&bundle.params, &bundle.matrix, index, &mut rng)?;
        let ans = answer(&bundle.db, &q)?;
        let decoded = recover::<S>(&bundle.params, &bundle.hint, &st, &ans)?;
        assert_eq!(
            decoded,
            expected_initial,
            "{}/{}: plain decode mismatch at c=0 -- aborting rather than report a wrong number",
            cfg.name,
            S::NAME
        );
    }

    let n = config.lwe_dim() as usize;
    let w = layout.record_cells() as usize;
    let nw = n * w;
    let nhatw = layout.num_records() as usize * w;
    let max_c = (8 * nw).min(nhatw);
    let grid = log_grid(max_c, grid_points);

    let bounds = TranscriptBounds {
        num_records: layout.num_records(),
        record_cells: layout.record_cells(),
        plaintext_bits: config.plaintext_bits(),
    };

    let warmup = common.warmup;
    let reps = common.reps;

    // query_ns does not depend on c (Query never reads the database or F):
    // measured once, copied into every row.
    let query_stats = {
        let mut rng2 = seeded_rng(common.seed ^ 0xF2F2_F2F2_F2F2_F2F2);
        measure(warmup, reps, || {
            query::<S, _>(
                black_box(&bundle.params),
                black_box(&bundle.matrix),
                index,
                &mut rng2,
            )
            .expect("query at a self-checked config cannot fail")
        })
    };

    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("f2_staleness_curve", HEADER)?;

    for spread in [Spread::Uniform, Spread::Records] {
        let setup_clone = Setup {
            params: bundle.params.clone(),
            matrix: bundle.matrix.clone(),
            db: bundle.db.clone(),
            hint: bundle.hint.clone(),
        };
        let (mut server, _public) = Server::new(setup_clone, 0);
        let mut growth = GrowingStaleness::new();
        let mut staleness = Staleness::new();
        let mut last_achieved_c = 0usize;
        // Rows are written only after this spread's end-to-end self-check
        // (below) passes, so an abort never leaves rows in the append-only
        // CSV.
        let mut spread_rows: Vec<Vec<String>> = Vec::new();

        for &c_target in &grid {
            let delta = c_target.saturating_sub(growth.touched_len());
            if delta > 0 {
                let (updates, _added) = growth.grow(
                    server.db(),
                    layout,
                    config.plaintext_bits(),
                    delta,
                    spread,
                    &mut rng,
                );
                if !updates.is_empty() {
                    let trans = server.apply_batch(&updates)?;
                    staleness.apply(&trans, &bounds)?;
                }
            }
            let c = staleness.support();
            last_achieved_c = c;

            // Untimed data setup: a fresh query and the server's current
            // answer to it.
            let (query_obj, query_state) =
                query::<S, _>(&bundle.params, &bundle.matrix, index, &mut rng)?;
            let ans_current = server.answer(&query_obj)?;

            // rewind_full / rewind_restricted: one scratch `Answer` each,
            // mutated in place across every call (`measure`; S8/D2) --
            // never a `total`-sized pool of clones held simultaneously (as
            // T1's matching fix: see `t1_staleness_ops.rs`'s module docs).
            // Both `rewind` calls perform the same count of multiply-adds
            // regardless of the buffer's current contents, so re-rewinding
            // an already-rewound scratch answer costs the same as the
            // first call even as its values drift, under wrapping
            // arithmetic, into numbers with no decoding meaning --
            // correctness is checked separately, never on this scratch
            // buffer (self-check #2, below). Neither call's return value (a
            // multiply-add count) depends on the buffer's contents, so it
            // alone would not stop the optimizer from proving the mutation
            // dead; each closure `black_box`es the buffer itself after
            // mutating it to prevent that.
            let mut rewind_full_scratch = ans_current.answer.clone();
            let rewind_full_stats = measure(warmup, reps, || {
                let ops = rewind(
                    &layout,
                    query_obj.as_slice(),
                    black_box(&staleness),
                    rewind_full_scratch.as_mut_slice(),
                )
                .expect("rewind at a self-checked config cannot fail");
                black_box(rewind_full_scratch.as_slice());
                ops
            });

            let mut rewind_restricted_scratch = ans_current.answer.clone();
            let rewind_restricted_stats = measure(warmup, reps, || {
                let ops = rewind_restricted(
                    &layout,
                    query_obj.as_slice(),
                    black_box(&staleness),
                    rewind_restricted_scratch.as_mut_slice(),
                    index,
                )
                .expect("rewind_restricted at a self-checked config cannot fail");
                black_box(rewind_restricted_scratch.as_slice());
                ops
            });

            // recover_ns: one answer rewound (restricted -- Recover only
            // ever reads cols(index)) to the pin, untimed, reused
            // immutably across every repetition.
            let mut ans_at_pin = ans_current.answer.clone();
            rewind_restricted(
                &layout,
                query_obj.as_slice(),
                &staleness,
                ans_at_pin.as_mut_slice(),
                index,
            )?;
            let recover_stats = measure(warmup, reps, || {
                recover::<S>(
                    &bundle.params,
                    black_box(&bundle.hint),
                    black_box(&query_state),
                    black_box(&ans_at_pin),
                )
                .expect("recover at a self-checked config cannot fail")
            });
            let v_at_pin = recover::<S>(&bundle.params, &bundle.hint, &query_state, &ans_at_pin)?;

            // replay_ns: the same decoded-at-pin record reused immutably
            // across every repetition.
            let delta_i = staleness.record(index);
            let replay_stats = measure(warmup, reps, || {
                replay(
                    black_box(&v_at_pin),
                    black_box(delta_i),
                    config.plaintext_bits(),
                )
            });

            // The lazy decode (N1 R1): no Rewind, no Replay. Full = every
            // cell of `F` handed in, restricted = only `index`'s residue
            // class; both prebuilt outside the timers. Self-checked against
            // the live record before anything is written.
            let all_cells = staleness.to_cell_deltas();
            let ell = layout.records_per_row();
            let class_cells: Vec<CellDelta> = staleness
                .records_with_residue(ell, index % ell)
                .flat_map(|(record, cells)| {
                    cells.iter().map(move |&(cell, delta)| CellDelta {
                        record,
                        cell,
                        delta,
                    })
                })
                .collect();
            let lazy = recover_lazy::<S, _>(
                &bundle.params,
                &bundle.hint,
                &query_state,
                &ans_current.answer,
                all_cells.iter().copied(),
            )?;
            assert_eq!(
                lazy.0,
                server.db().record(index),
                "{}/{}: spread={spread:?} c={c}: recover_lazy does not decode the current record",
                cfg.name,
                S::NAME
            );
            let lazy_full_stats = measure(warmup, reps, || {
                recover_lazy::<S, _>(
                    black_box(&bundle.params),
                    black_box(&bundle.hint),
                    black_box(&query_state),
                    black_box(&ans_current.answer),
                    black_box(&all_cells).iter().copied(),
                )
                .expect("recover_lazy on our own answer cannot fail")
            });
            let lazy_restricted_stats = measure(warmup, reps, || {
                recover_lazy::<S, _>(
                    black_box(&bundle.params),
                    black_box(&bundle.hint),
                    black_box(&query_state),
                    black_box(&ans_current.answer),
                    black_box(&class_cells).iter().copied(),
                )
                .expect("recover_lazy on our own answer cannot fail")
            });
            let client_total_lazy_ns = query_stats.median_ns + lazy_restricted_stats.median_ns;

            let client_total_ns = query_stats.median_ns
                + rewind_restricted_stats.median_ns
                + recover_stats.median_ns
                + replay_stats.median_ns;

            let mut row = vec![
                "f2_staleness_curve".to_string(),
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
                (if spread == Spread::Uniform {
                    "uniform"
                } else {
                    "records"
                })
                .to_string(),
                c.to_string(),
                (c as f64 / nw as f64).to_string(),
            ];
            row.extend(stats_fields(&query_stats));
            row.extend(stats_fields(&rewind_restricted_stats));
            row.extend(stats_fields(&rewind_full_stats));
            row.extend(stats_fields(&recover_stats));
            row.extend(stats_fields(&replay_stats));
            row.push(client_total_ns.to_string());
            row.extend(stats_fields(&lazy_full_stats));
            row.extend(stats_fields(&lazy_restricted_stats));
            row.push(client_total_lazy_ns.to_string());
            spread_rows.push(row);
        }

        // Self-check #2 (outside every timer): at the largest achieved c,
        // the full pipeline reproduces the live database's current value.
        let (query_obj, query_state) =
            query::<S, _>(&bundle.params, &bundle.matrix, index, &mut rng)?;
        let mut ans = server.answer(&query_obj)?.answer;
        rewind_restricted(
            &layout,
            query_obj.as_slice(),
            &staleness,
            ans.as_mut_slice(),
            index,
        )?;
        let v = recover::<S>(&bundle.params, &bundle.hint, &query_state, &ans)?;
        let decoded = replay(&v, staleness.record(index), config.plaintext_bits());
        assert_eq!(
            decoded,
            server.db().record(index),
            "{}/{}: spread={spread:?} c={last_achieved_c}: rewind+recover+replay mismatch at max c -- aborting rather than report a wrong number",
            cfg.name,
            S::NAME
        );
        for row in &spread_rows {
            sink.row(row)?;
        }

        println!(
            "f2_staleness_curve {}/{} spread={spread:?}: {} grid points, max c={last_achieved_c} (nw={nw})",
            cfg.name,
            S::NAME,
            grid.len(),
        );
    }

    Ok(())
}
