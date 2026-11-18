//! `t3_timetravel` -- the cost of time travel (Sec. 6): server work and
//! bytes independent of the target version, the client's as-of overhead,
//! one-query history, and archive storage. Paper config ID `T3`
//! (`docs/paper-numbers.md`).
//!
//! # What this measures
//!
//! For each window `W` in `{64, 256, 1024}`: `W` batches of `tau=256`
//! `k-cells` (`k=8`) updates are applied to a fresh `rrpir_uipir::Server`,
//! producing `W` transcripts. Two independent `rrpir_timetravel::TimeTravelClient`s
//! replay the *same* transcript sequence: `tt_a` never moves its pin (stays
//! at `0`); `tt_b` applies the first `W/2` transcripts, patches (pin moves
//! to `k-W/2`, `k=W`), then applies the rest -- `move_pin_by_patch` always
//! moves to the caller's *current* version, so this interleaving is the
//! only way to land the pin at an earlier version than `k` (module docs of
//! `rrpir_timetravel::client`). The queried record is the one the window's
//! own batches touched most often (ties broken to the smallest index), so
//! "as-of does real work" and its history has more than one change point.
//!
//! One `(Pending, ServerAnswer)` pair, drawn once per window at version
//! `k`, is reused for every `finish_as_of`/`finish_current`/`history` call
//! across *both* `tt_a` and `tt_b`: Query and Answer depend on neither the
//! pin nor the target version (Definition 3.6's efficiency clause; the
//! `history` footnote's "one query yields the whole retained history"),
//! and this is what makes the `server_answer_ns`/`query_bytes`/
//! `answer_bytes` columns genuinely constant across every row of a config,
//! not merely presented that way.
//!
//! Per window, two phases are measured: `initial` (`tt_a`, pin `0`) at
//! `t in {k, k-W/4, k-W/2, floor=0}`; `moved` (`tt_b`, pin `k-W/2`) at
//! `t in {floor=0, k}` -- "both sides of the new pin" (Sec. 6.3). Every row
//! also carries `finish_current_ns` (`finish_as_of` at `t=k`, i.e. the
//! ordinary non-time-travel cost), measured once per phase and copied into
//! every row of it, and `as_of_extra_ns`, the median-to-median difference
//! (the plan's own wording) -- at `t=k` this is the same call twice, so it
//! should read approximately zero. Since that difference of two noisy
//! medians can come out negative, the as-of step itself (Fig. 5, step 4:
//! the archive lookup plus `Replay`, `TimeTravelClient::replay_to`) is also
//! timed directly on the record's value at the pin, as `as_of_step_*`.
//!
//! Archive instrumentation (`archive_points`, `archive_point_payload_bytes`,
//! `archive_encoded_bytes_per_version`, `fixed_width_bytes_per_version`,
//! `ingest_ns_per_entry`) is computed once per window from a *second,
//! bench-owned* `rrpir_timetravel::ArchiveIndex`/`VersionArchive` fed the
//! same transcripts -- `TimeTravelClient` exposes no accessor for its own
//! internal index (only `reach()`), so this is the only way to read
//! `points()`/`memory_bytes()` directly; it is never used for
//! `finish_as_of`/`history`, which always go through the real client.
//! `archive_point_payload_bytes` (`ArchiveIndex::memory_bytes()`) is the
//! payload of the stored `(version, running-sum)` points only, excluding
//! the index's hash-map overhead -- a lower bound, not this structure's
//! resident size, which is larger (`ArchiveIndex::memory_bytes`'s own doc).
//!
//! # Timing discipline
//!
//! `server_answer_ns`/`query_bytes`/`answer_bytes` are measured once per
//! config, before the window loop, and copied into every row (the rows
//! make the constancy visible, per the plan). `finish_current_ns` is
//! measured once per phase and copied into every row of that phase, same
//! reasoning. `ingest_ns_per_entry` measures `ArchiveIndex::ingest` alone
//! on a *fresh* index each call (`measure_batched`, bounded to its own
//! `MAX_POOL` rather than a `warmup+reps`-sized pool -- the only way to
//! time `ingest` at all, since it moves `latest()` forward by exactly one
//! version per call) fed the window's first transcript, divided by that
//! transcript's entry count -- one representative transcript stands in
//! for the rest, as in `t1_staleness_ops`.
//!
//! # Self-checks
//!
//! Ground truth is the *real* server's own database: `history_ref[t]` is
//! reconstructed by replaying the window's own public transcript entries
//! for the chosen record against its true initial value (never a second
//! server, never a re-implementation of `Replay`). Every `finish_as_of`
//! call is checked against it, untimed, before its timed repetitions;
//! `history`'s full result is checked the same way, once per window.
//!
//! # Expected wall-clock
//!
//! Setup runs once per config (untimed, `setup_parallel`); everything
//! else is `O(W)` transcript replay plus a handful of `O(w log h)`
//! archive lookups per row, so a paper-config run finishes in well under a
//! minute. `dev-*` configs finish in a fraction of a second (window/tau
//! here do not scale with `N`, unlike `f1_epoch`'s `Q` sweep).

use clap::Parser;
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::{PaperConfig, SchemeKind, by_name};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::measure::{Stats, measure, measure_batched};
use rrpir_bench::staleness_build::{Spread, k_cells_batch};
use rrpir_bench::workload::{random_records, seeded_rng};
use rrpir_lwe::size::{answer_byte_size, query_byte_size};
use rrpir_lwe::{Database, LweScheme, Setup, random_seed, setup_parallel};
use rrpir_timetravel::{ArchiveIndex, TimeTravelClient, VersionArchive};
use rrpir_uipir::{Client, Server, Transcript, TranscriptBounds};
use std::collections::HashMap;
use std::hint::black_box;

/// Window sizes swept for every config (the plan's three values plus 4096,
/// the longest window this bench's memory budget comfortably holds: `W`
/// transcripts of `tau*k` entries, indexed twice). Cost here is driven by
/// `W`/`w`, not `N`, so `dev-*` configs need no override (unlike
/// `f1_epoch`'s `Q_VALUES_DEV`).
const WINDOWS: &[u32] = &[64, 256, 1024, 4096];

#[derive(Parser)]
#[command(
    about = "T3: time travel -- t-independent server cost, client as-of overhead, history, archive storage (Sec. 6)."
)]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    /// Operations per batch within a window.
    #[arg(long, default_value_t = 256)]
    tau: u32,

    /// Cells changed per operation.
    #[arg(long, default_value_t = 8)]
    k_cells: u32,
}

#[rustfmt::skip]
const HEADER: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build", "reps", "warmup", "tau", "k_cells",
    "window", "k", "phase", "pin", "target_label", "target_t",
    "finish_as_of_median_ns", "finish_as_of_mean_ns", "finish_as_of_min_ns",
    "finish_as_of_max_ns", "finish_as_of_stddev_ns",
    "finish_current_median_ns", "finish_current_mean_ns", "finish_current_min_ns",
    "finish_current_max_ns", "finish_current_stddev_ns",
    "as_of_extra_ns",
    "as_of_step_median_ns", "as_of_step_mean_ns", "as_of_step_min_ns",
    "as_of_step_max_ns", "as_of_step_stddev_ns",
    "server_answer_median_ns", "server_answer_mean_ns", "server_answer_min_ns",
    "server_answer_max_ns", "server_answer_stddev_ns",
    "query_bytes", "answer_bytes",
    "history_median_ns", "history_mean_ns", "history_min_ns", "history_max_ns",
    "history_stddev_ns", "history_versions",
    "archive_points", "archive_point_payload_bytes", "archive_encoded_bytes_per_version",
    "fixed_width_bytes_per_version", "ingest_ns_per_entry",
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

/// Columns measured once per config, `t`-independent by Def. 3.6's
/// efficiency clause, and copied into every row.
struct ConfigConstants {
    server_answer: Stats,
    query_bytes: usize,
    answer_bytes: usize,
}

/// Columns measured once per window and copied into every row of it.
struct WindowConstants {
    history: Stats,
    history_versions: u32,
    archive_points: usize,
    archive_point_payload_bytes: usize,
    archive_encoded_bytes_per_version: f64,
    fixed_width_bytes_per_version: f64,
    ingest_ns_per_entry: f64,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let common = cli.common;
    let cfg = by_name(&common.config)?;
    match cfg.scheme {
        SchemeKind::Frodo => run::<rrpir_lwe::Frodo>(cfg, &common, cli.tau, cli.k_cells),
        SchemeKind::Simple => run::<rrpir_lwe::Simple>(cfg, &common, cli.tau, cli.k_cells),
    }
}

/// The record's value at every version `0..=transcripts.len()`, replayed
/// from its true initial value using only the transcripts' public
/// `(record, cell, delta)` entries -- an independent ground truth, never
/// the code under test.
fn record_history(
    initial: &[u32],
    transcripts: &[Transcript],
    record: u32,
    plaintext_bits: u32,
) -> Vec<Vec<u32>> {
    let modulus = 1i64 << u64::from(plaintext_bits);
    let mut current = initial.to_vec();
    let mut out = Vec::with_capacity(transcripts.len() + 1);
    out.push(current.clone());
    for t in transcripts {
        for e in t.entries().iter().filter(|e| e.record == record) {
            let cell = e.cell as usize;
            let updated = (i64::from(current[cell]) + i64::from(e.delta)).rem_euclid(modulus);
            current[cell] = updated as u32;
        }
        out.push(current.clone());
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn run<S: LweScheme>(
    cfg: &PaperConfig,
    common: &CommonArgs,
    tau: u32,
    k_cells: u32,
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
    // further use (S8 finding F-A1) -- every window below reads a probed
    // record's initial value from `base.db` instead (see below).
    drop(records);
    let seed = random_seed(&mut rng);
    // Untimed preamble, run exactly once: never measured by this bench, so
    // the parallel, bit-identical path is exactly the case it exists for.
    let base = setup_parallel::<S>(config, db, seed)?;

    let bounds = TranscriptBounds {
        num_records: layout.num_records(),
        record_cells: layout.record_cells(),
        plaintext_bits: config.plaintext_bits(),
    };

    let warmup = common.warmup;
    let reps = common.reps;

    // server_answer_ns / query_bytes / answer_bytes: measured once per
    // config -- Answer's cost and every message's size do not depend on
    // staleness, the pin, or the target version, so one measurement,
    // copied into every row, is what makes the constancy the plan asks
    // for visible rather than merely asserted.
    let probe_index = layout.num_records() / 2;
    let cfg_const = {
        let cloned = Setup {
            params: base.params.clone(),
            matrix: base.matrix.clone(),
            db: base.db.clone(),
            hint: base.hint.clone(),
        };
        let (server, public) = Server::new(cloned, 0);
        let mut client = Client::<S>::new(&public, 0);
        let mut rng2 = seeded_rng(common.seed ^ 0xA0A0_A0A0_A0A0_A0A0);
        let pending = client.query(probe_index, &mut rng2)?;
        let query_bytes = query_byte_size(pending.query());
        let server_answer = measure(warmup, reps, || {
            server
                .answer(black_box(pending.query()))
                .expect("answer at a self-checked config cannot fail")
        });
        let ans = server.answer(pending.query())?;
        let answer_bytes = answer_byte_size(&ans.answer);
        ConfigConstants {
            server_answer,
            query_bytes,
            answer_bytes,
        }
    };

    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("t3_timetravel", HEADER)?;

    for &window in WINDOWS {
        let cloned = Setup {
            params: base.params.clone(),
            matrix: base.matrix.clone(),
            db: base.db.clone(),
            hint: base.hint.clone(),
        };
        let (mut server, public) = Server::new(cloned, 0);

        // Build+apply the window one batch at a time (k_cells_batch reads
        // the *current* database, so each batch depends on the last),
        // tracking which record every op touched.
        let mut transcripts: Vec<Transcript> = Vec::with_capacity(window as usize);
        let mut touch_counts: HashMap<u32, u32> = HashMap::new();
        let mut rng_local = seeded_rng(common.seed ^ u64::from(window) ^ 0xB0B0_B0B0_B0B0_B0B0);
        for _ in 0..window {
            let batch = k_cells_batch(
                server.db(),
                layout,
                config.plaintext_bits(),
                tau,
                k_cells,
                Spread::Uniform,
                &mut rng_local,
            );
            for u in &batch {
                *touch_counts.entry(u.index).or_insert(0) += 1;
            }
            transcripts.push(server.apply_batch(&batch)?);
        }
        let k = window;

        // The record touched most often (ties -> smallest index): as-of
        // does real work, and its history has more than one change point.
        let index = touch_counts
            .iter()
            .max_by_key(|&(&rec, &cnt)| (cnt, std::cmp::Reverse(rec)))
            .map(|(&rec, _)| rec)
            .expect("window >= 1 and tau >= 1 guarantee at least one touch");
        // `base.db` is never mutated (only per-window clones of it are, via
        // `server` above) and so always still holds every record's version-0
        // value -- the accessor D1 (S8) points at instead of keeping the
        // original `records` buffer alive for the whole run.
        let initial_value = base.db.record(index).to_vec();
        let history_ref =
            record_history(&initial_value, &transcripts, index, config.plaintext_bits());

        // tt_a: never patches, pin stays 0.
        let mut tt_a = TimeTravelClient::new(Client::<S>::new(&public, 0));
        for t in &transcripts {
            tt_a.apply_transcript(t)?;
        }

        // tt_b: patches exactly at k/2, so the pin lands at k-W/2 -- the
        // *only* way to reach an earlier-than-k pin (module docs).
        let half = (window / 2) as usize;
        let mut tt_b = TimeTravelClient::new(Client::<S>::new(&public, 0));
        for t in &transcripts[..half] {
            tt_b.apply_transcript(t)?;
        }
        tt_b.move_pin_by_patch()?; // untimed: a scheduled pin move, not part of the as-of cost.
        for t in &transcripts[half..] {
            tt_b.apply_transcript(t)?;
        }
        let pin_moved = k - window / 2;

        // One query/answer pair for the whole window, reused across both
        // phases (module docs): Query/Answer depend on neither the pin
        // nor the target version.
        let mut rng_query = seeded_rng(common.seed ^ u64::from(window) ^ 0xC0C0_C0C0_C0C0_C0C0);
        let p = tt_a.query(index, &mut rng_query)?;
        let a = server.answer(p.query())?;

        // Archive instrumentation: a second, bench-owned index/archive fed
        // the same transcripts, purely for these columns (module docs).
        let mut shadow_index = ArchiveIndex::new(0);
        let mut archive = VersionArchive::new(0);
        for t in &transcripts {
            shadow_index.ingest(t, &bounds)?;
            archive.push(t.clone())?;
        }
        let fixed_width_bits_total: u64 = transcripts
            .iter()
            .map(|t| t.fixed_width_bits(&bounds))
            .sum();
        let first_trans = &transcripts[0];
        // `ArchiveIndex::ingest` moves `latest()` forward by exactly one
        // version per call, so timing it at all needs a fresh index per
        // call -- `measure_batched` builds one (untimed), ingests into it
        // (timed), and returns it, capped at a bounded pool
        // (`rrpir_bench::measure`'s `MAX_POOL`) rather than a hand-built
        // `Vec` of `warmup+reps` indices held simultaneously (S8/D2).
        let ingest_stats = measure_batched(
            warmup,
            reps,
            || ArchiveIndex::new(0),
            |mut idx| {
                idx.ingest(black_box(first_trans), black_box(&bounds))
                    .expect("ingest of our own first transcript cannot fail");
                idx
            },
        );

        // history: one query, the whole retained history of `index`.
        let history_result = tt_a.history(&p, &a)?;
        for &(ver, ref rec) in &history_result {
            assert_eq!(
                rec,
                &history_ref[ver as usize],
                "{}/{}: window={window} history mismatch at version {ver}",
                cfg.name,
                S::NAME
            );
        }
        let history_stats = measure(warmup, reps, || {
            tt_a.history(black_box(&p), black_box(&a))
                .expect("history at a self-checked config cannot fail")
        });

        let win_const = WindowConstants {
            history: history_stats,
            history_versions: history_result.len() as u32,
            archive_points: shadow_index.points(),
            archive_point_payload_bytes: shadow_index.memory_bytes(),
            archive_encoded_bytes_per_version: archive.encoded_bytes() as f64 / f64::from(window),
            fixed_width_bytes_per_version: fixed_width_bits_total as f64 / 8.0 / f64::from(window),
            ingest_ns_per_entry: ingest_stats.median_ns / first_trans.len() as f64,
        };

        let common_prefix = || -> Vec<String> {
            vec![
                "t3_timetravel".to_string(),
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
                tau.to_string(),
                k_cells.to_string(),
            ]
        };

        // Phase "initial": tt_a, pin 0. `v_pin_a` (the record at the pin,
        // Fig. 5 steps 1-3) is computed once, untimed, so the as-of step
        // alone (`replay_to`, step 4) can be timed directly.
        let v_pin_a = tt_a.inner().read_at_pin(&p, &a)?;
        let finish_current_a = measure(warmup, reps, || {
            tt_a.finish_current(black_box(&p), black_box(&a))
                .expect("finish_current at a self-checked config cannot fail")
        });
        let targets_initial: [(u32, &str); 4] = [
            (k, "k"),
            (k - window / 4, "k_minus_w4"),
            (k - window / 2, "k_minus_w2"),
            (0, "floor"),
        ];
        for (t, label) in targets_initial {
            let decoded = tt_a.finish_as_of(&p, &a, t)?;
            assert_eq!(
                decoded,
                history_ref[t as usize],
                "{}/{}: window={window} phase=initial target={label} as-of mismatch",
                cfg.name,
                S::NAME
            );
            let finish_as_of_stats = measure(warmup, reps, || {
                tt_a.finish_as_of(black_box(&p), black_box(&a), t)
                    .expect("finish_as_of at a self-checked config cannot fail")
            });
            let as_of_extra_ns = finish_as_of_stats.median_ns - finish_current_a.median_ns;
            assert_eq!(
                tt_a.replay_to(index, &v_pin_a, t)?,
                history_ref[t as usize],
                "{}/{}: window={window} phase=initial target={label} replay_to mismatch",
                cfg.name,
                S::NAME
            );
            let as_of_step_stats = measure(warmup, reps, || {
                tt_a.replay_to(index, black_box(&v_pin_a), t)
                    .expect("replay_to at a self-checked config cannot fail")
            });

            let mut row = common_prefix();
            row.push(window.to_string());
            row.push(k.to_string());
            row.push("initial".to_string());
            row.push("0".to_string());
            row.push(label.to_string());
            row.push(t.to_string());
            row.extend(stats_fields(&finish_as_of_stats));
            row.extend(stats_fields(&finish_current_a));
            row.push(as_of_extra_ns.to_string());
            row.extend(stats_fields(&as_of_step_stats));
            row.extend(stats_fields(&cfg_const.server_answer));
            row.push(cfg_const.query_bytes.to_string());
            row.push(cfg_const.answer_bytes.to_string());
            row.extend(stats_fields(&win_const.history));
            row.push(win_const.history_versions.to_string());
            row.push(win_const.archive_points.to_string());
            row.push(win_const.archive_point_payload_bytes.to_string());
            row.push(win_const.archive_encoded_bytes_per_version.to_string());
            row.push(win_const.fixed_width_bytes_per_version.to_string());
            row.push(win_const.ingest_ns_per_entry.to_string());
            sink.row(&row)?;
        }

        // Phase "moved": tt_b, pin k-W/2 -- both sides of the new pin.
        let v_pin_b = tt_b.inner().read_at_pin(&p, &a)?;
        let finish_current_b = measure(warmup, reps, || {
            tt_b.finish_current(black_box(&p), black_box(&a))
                .expect("finish_current at a self-checked config cannot fail")
        });
        let targets_moved: [(u32, &str); 2] = [(0, "floor"), (k, "k")];
        for (t, label) in targets_moved {
            let decoded = tt_b.finish_as_of(&p, &a, t)?;
            assert_eq!(
                decoded,
                history_ref[t as usize],
                "{}/{}: window={window} phase=moved target={label} as-of mismatch",
                cfg.name,
                S::NAME
            );
            let finish_as_of_stats = measure(warmup, reps, || {
                tt_b.finish_as_of(black_box(&p), black_box(&a), t)
                    .expect("finish_as_of at a self-checked config cannot fail")
            });
            let as_of_extra_ns = finish_as_of_stats.median_ns - finish_current_b.median_ns;
            assert_eq!(
                tt_b.replay_to(index, &v_pin_b, t)?,
                history_ref[t as usize],
                "{}/{}: window={window} phase=moved target={label} replay_to mismatch",
                cfg.name,
                S::NAME
            );
            let as_of_step_stats = measure(warmup, reps, || {
                tt_b.replay_to(index, black_box(&v_pin_b), t)
                    .expect("replay_to at a self-checked config cannot fail")
            });

            let mut row = common_prefix();
            row.push(window.to_string());
            row.push(k.to_string());
            row.push("moved".to_string());
            row.push(pin_moved.to_string());
            row.push(label.to_string());
            row.push(t.to_string());
            row.extend(stats_fields(&finish_as_of_stats));
            row.extend(stats_fields(&finish_current_b));
            row.push(as_of_extra_ns.to_string());
            row.extend(stats_fields(&as_of_step_stats));
            row.extend(stats_fields(&cfg_const.server_answer));
            row.push(cfg_const.query_bytes.to_string());
            row.push(cfg_const.answer_bytes.to_string());
            row.extend(stats_fields(&win_const.history));
            row.push(win_const.history_versions.to_string());
            row.push(win_const.archive_points.to_string());
            row.push(win_const.archive_point_payload_bytes.to_string());
            row.push(win_const.archive_encoded_bytes_per_version.to_string());
            row.push(win_const.fixed_width_bytes_per_version.to_string());
            row.push(win_const.ingest_ns_per_entry.to_string());
            sink.row(&row)?;
        }

        println!(
            "t3_timetravel {}/{} window={window}: index={index} history_versions={} archive_points={}",
            cfg.name,
            S::NAME,
            win_const.history_versions,
            win_const.archive_points,
        );
    }

    Ok(())
}
