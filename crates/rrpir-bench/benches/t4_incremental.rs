//! `t4_incremental` -- the cost of the incremental index PIR (Sec. 5):
//! insert/update/delete throughput, the amortized cost of resizing by
//! doubling (Proposition 5.2), and growth without a new hint (Remark 5.3).
//! Paper config ID `T4` (`docs/paper-numbers.md`).
//!
//! # What this measures
//!
//! Three independent sub-experiments, one CSV per config, discriminated by
//! `row_kind`:
//!
//! **`op-kind`** (one row per `insert`/`update`/`delete`): a single
//! `rrpir_iipir::IncServer` at the config's own `N`, 90% filled, so a
//! batch of `tau` ops of any kind never needs to resize.
//! `server_apply_ns_per_op` times `IncServer::apply` (validation
//! included); `client_apply_ns_per_entry` times the matching
//! `IncClient::apply` on the resulting transcript. Every initial live
//! cell, and every inserted/updated value, is drawn from `[1,p)` (never
//! `0`), so a bump or delete changes *every* one of a record's `w` cells --
//! `entries_per_op == w` exactly, by construction, never left to chance
//! (mirrors `staleness_build`'s bump trick, reimplemented locally since an
//! `IncOp`'s value comes from a bench-tracked shadow, not a `Database`
//! accessor `IncServer` does not expose). `insert` consumes genuinely-free
//! slots (the allocator's own smallest-first order); `update` reuses a
//! fixed slot range (occupancy-neutral); `delete` consumes a disjoint,
//! single-use-per-repetition slot range. At `frodo-16`'s 90% fill, the
//! free 10% is *smaller* than `(warmup+reps)*tau` at the CLI defaults, so
//! `insert`'s batches shrink to `insert_tau = min(tau, free/(warmup+reps))`
//! ops each (its row's `tau` column records `insert_tau`; costs are per
//! op), keeping the full repetition count; only if even that cannot fit is
//! the repetition count clamped, and the row's `reps`/`warmup` columns
//! report the clamped, honest counts. Every batch of every kind asserts it produced no
//! resize/grow (a hard check, not `debug_assert!`): a silently-resized
//! "no resize" measurement would be wrong, not merely imprecise.
//!
//! **`resize`** (one row): a *separate*, freshly-`Setup` deployment
//! starting empty at capacity `C0 = 2^12` (`dev-*` configs) / `2^14`
//! (paper configs) -- independent of `--config`'s own `N` (only the
//! scheme/`lwe_dim`/`record_bits` are shared, via `index_pir_params`
//! directly). Inserts in batches of `tau` until capacity has grown
//! exactly 16x; `tau` is tiny relative to `C0`, so every resize is a
//! clean single doubling (`resizes == 4`, asserted). `setup_s_total` sums
//! the wall-clock of only the batches that actually resized -- a
//! `t1_lwe_ops`-`setup_s`-comparable, non-repeatable cost, so, like that
//! column, this is a single sample, never a `Stats` five-tuple -- hence
//! the singular column names below (`setup_s_total`, not a
//! `_median_ns`/`_mean_ns`/... five-tuple).
//!
//! **`append-rows`** (one row): same start-capacity constants,
//! `ResizeMode::AppendRows`, pre-filled to exactly one free slot so a
//! 2-insert batch triggers exactly one clean row-growth. `grow_server_ns`
//! is the one `apply()` call's wall-clock (the server never exposes
//! row-growth as an isolated call); `grow_client_ns` is the isolated
//! `IncClient::apply(&StreamItem::Grow(..))` call. `hint_unchanged` is a
//! bit-identical check of the hint before/after (Remark 5.3), asserted.
//!
//! # Self-checks
//!
//! `op-kind`: after all three phases, one untouched original record, one
//! updated slot (against its final shadow value), one deleted slot
//! (decodes to `None`), and one inserted slot all decode correctly.
//! `resize`: exhaustively checking every insert would need one
//! full-capacity `Answer` per insert (tens of thousands at paper scale);
//! instead a persistent `IncClient` follows every `StreamItem` (including
//! every resize) throughout, untimed, and a *sampled* set of slots (the
//! first insert, one right after each detected resize, the last insert)
//! is queried and checked at the end -- "the final database decodes
//! correctly" (binding rule) without an unbounded cost.
//! `append-rows`: an old live record, a newly-inserted one, and a
//! still-empty newly-available slot all decode correctly.
//!
//! # Expected wall-clock
//!
//! `IncServer::setup` always calls `rrpir_lwe::setup` (serial) internally
//! -- there is no constructor accepting a pre-built, `setup_parallel`-made
//! `Setup<S>`, unlike every other bench in this crate. At paper scale the
//! `op-kind` experiment's one `IncServer::setup` is `t1_lwe_ops`-`setup_s`
//! -comparable (real seconds); the `resize` run's four rebuilds culminate
//! at a *fixed* `N=2^18` regardless of `--config` (`2^14 * 16`), the most
//! expensive single operation this bench performs at paper scale (real
//! minutes, `record_bits`-dependent) -- not a hang. `dev-*` configs keep
//! every shape small (`record_bits` stays at the dev config's own tiny
//! value even for `resize`/`append-rows`'s independent capacities) and
//! finish in a few seconds.

use clap::Parser;
use rand::Rng;
use rand_chacha::ChaCha20Rng;
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::{PaperConfig, SchemeKind, by_name};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::measure::{Stats, measure_sequential};
use rrpir_bench::workload::seeded_rng;
use rrpir_iipir::{IncClient, IncOp, IncServer, ResizeMode, StreamItem};
use rrpir_lwe::{DEFAULT_KAPPA, LweScheme, index_pir_params};
use rrpir_uipir::Transcript;
use std::hint::black_box;
use std::time::Instant;

#[derive(Parser)]
#[command(
    about = "T4: incremental insert/update/delete throughput, resize amortization, growth without a new hint (Sec. 5)."
)]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    /// Operations per batch (op-kind phases and the resizing run alike).
    /// Default: 1000 for a paper config, 4 for a `dev-*` one (kept small
    /// so the 90%-fill op-kind phases -- especially `insert`, which
    /// consumes real free capacity -- stay meaningful at tiny `dev-*`
    /// shapes; module docs).
    #[arg(long)]
    tau: Option<u32>,
}

fn tau_for_config(name: &str, override_tau: Option<u32>) -> u32 {
    override_tau.unwrap_or(if name.starts_with("dev-") { 4 } else { 1000 })
}

/// `C0` for the `resize`/`append-rows` sub-experiments: independent of
/// `--config`'s own `N` (module docs).
fn resize_start_capacity(name: &str) -> u32 {
    if name.starts_with("dev-") {
        1 << 12
    } else {
        1 << 14
    }
}

#[rustfmt::skip]
const HEADER: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build", "reps", "warmup", "tau", "row_kind",
    // op-kind:
    "op_kind", "entries_per_op", "fill_live", "fill_capacity",
    "server_apply_median_ns", "server_apply_mean_ns", "server_apply_min_ns",
    "server_apply_max_ns", "server_apply_stddev_ns",
    "client_apply_median_ns", "client_apply_mean_ns", "client_apply_min_ns",
    "client_apply_max_ns", "client_apply_stddev_ns",
    // resize:
    "resize_start_capacity", "resize_final_capacity", "resizes", "inserts",
    "setup_work_madds_total", "setup_s_total", "amortized_madds_per_insert",
    "nw", "amortized_ratio",
    // append-rows:
    "grow_start_capacity", "grow_old_rows", "grow_new_rows", "grow_server_ns",
    "grow_client_ns", "grow_bytes_appended", "grow_setup_work_madds", "hint_unchanged",
];

fn stats_fields_divided(s: &Stats, divisor: f64) -> [String; 5] {
    [
        (s.median_ns / divisor).to_string(),
        (s.mean_ns / divisor).to_string(),
        (s.min_ns / divisor).to_string(),
        (s.max_ns / divisor).to_string(),
        (s.stddev_ns / divisor).to_string(),
    ]
}

fn blanks(n: usize) -> Vec<String> {
    std::iter::repeat_with(String::new).take(n).collect()
}

/// One uniform value in `[0, bound)` via reject-then-modulo -- the same
/// technique used independently by `rrpir_lwe::sampler`,
/// `rrpir_bench::workload`, and `rrpir_bench::staleness_build`.
fn uniform_below<R: Rng + ?Sized>(rng: &mut R, bound: u32) -> u32 {
    debug_assert!(bound > 0, "uniform_below: bound must be positive");
    let zone = u32::MAX - (u32::MAX % bound);
    loop {
        let x = rng.next_u32();
        if x < zone {
            return x % bound;
        }
    }
}

/// A `w`-cell record with every cell drawn from `[1, p)` -- never zero, so
/// it can never be the reserved all-zero sentinel, and inserting or
/// deleting it always changes every one of its `w` cells (module docs).
fn nonzero_record<R: Rng + ?Sized>(rng: &mut R, w: u32, plaintext_bits: u32) -> Vec<u32> {
    let modulus = 1u32 << plaintext_bits;
    (0..w)
        .map(|_| 1 + uniform_below(rng, modulus - 1))
        .collect()
}

/// Bump every cell of `value` by one (mod `p`) -- guaranteed different
/// from its prior value at every cell, so a batch built this way changes
/// exactly `w` cells per op, never left to the chance that a random value
/// collides with the old one (`staleness_build`'s bump trick).
fn bump_record(value: &mut [u32], plaintext_bits: u32) {
    let modulus = 1u32 << plaintext_bits;
    for cell in value.iter_mut() {
        *cell = (*cell + 1) % modulus;
    }
}

/// Time `IncServer::apply` then the matching `IncClient::apply`, over
/// `batches` (already built so none of them can trigger a resize/grow):
/// the server pass applies one pre-built batch per repetition (including
/// warm-up) to the real, evolving server -- as `t1_staleness_ops`'s
/// DBMutation phase does; the client pass then folds the resulting
/// transcripts, in the same order, into the real client. Both passes use
/// `measure_sequential`, not the calibrating `measure`: each batch/
/// transcript is a distinct, pre-built input consumed exactly once (each
/// batch's own state -- occupancy, shadow values -- differs from every
/// other's), so calibration's "call `op` an unbounded number of times"
/// assumption does not hold here; `measure_sequential` makes exactly
/// `warmup + reps` calls instead, which is what `batches`/`collected` are
/// sized for. Two independent timers, so neither measurement includes the
/// other's cost. Returns `(server_stats, client_stats, entries_per_batch)`.
fn time_batches<S: LweScheme>(
    server: &mut IncServer<S>,
    client: &mut IncClient<S>,
    batches: Vec<Vec<IncOp>>,
    warmup: u32,
    reps: u32,
    rng: &mut ChaCha20Rng,
) -> (Stats, Stats, usize) {
    let mut batches = batches;
    batches.reverse();
    let mut collected: Vec<Transcript> = Vec::with_capacity(batches.len());
    let server_stats = measure_sequential(warmup, reps, || {
        let batch = batches.pop().expect("pool sized to warmup+reps");
        let outcome = server
            .apply(black_box(&batch), rng)
            .expect("apply at a self-checked, capacity-clamped config cannot fail");
        assert_eq!(
            outcome.items.len(),
            1,
            "a no-resize measurement's batch unexpectedly resized/grew"
        );
        match outcome.items.into_iter().next().unwrap() {
            StreamItem::Batch(trans) => {
                let entries = trans.len();
                collected.push(trans);
                entries
            }
            _ => unreachable!(
                "items.len() == 1 was just checked; the lone item is always Batch here"
            ),
        }
    });
    let entries_per_batch = collected[0].len();
    let mut collected = collected.into_iter();
    let client_stats = measure_sequential(warmup, reps, || {
        let trans = collected.next().expect("collected sized to warmup+reps");
        client
            .apply(black_box(&StreamItem::Batch(trans)))
            .expect("client fold of our own server's transcript cannot fail");
    });
    (server_stats, client_stats, entries_per_batch)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let common = cli.common;
    let cfg = by_name(&common.config)?;
    let tau = tau_for_config(&common.config, cli.tau);
    match cfg.scheme {
        SchemeKind::Frodo => run::<rrpir_lwe::Frodo>(cfg, &common, tau),
        SchemeKind::Simple => run::<rrpir_lwe::Simple>(cfg, &common, tau),
    }
}

fn run<S: LweScheme>(
    cfg: &PaperConfig,
    common: &CommonArgs,
    tau: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let (config, layout) = cfg.resolve(common.lwe_dim)?;
    let mut rng = seeded_rng(common.seed);
    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("t4_incremental", HEADER)?;
    let warmup = common.warmup;
    let reps = common.reps;

    let common_prefix = |reps_used: u32, warmup_used: u32, tau_used: u32| -> Vec<String> {
        vec![
            "t4_incremental".to_string(),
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
            reps_used.to_string(),
            warmup_used.to_string(),
            tau_used.to_string(),
        ]
    };

    // ==================================================================
    // Sub-experiment 1: op-kind throughput at 90% fill, no resize.
    // ==================================================================
    let n_records = layout.num_records();
    let w = layout.record_cells();
    let plaintext_bits = config.plaintext_bits();
    let live = ((f64::from(n_records)) * 0.9).round() as u32;
    let free = n_records - live;
    assert!(
        u64::from(tau) * 3 <= u64::from(live),
        "{}: tau={tau} too large relative to live={live} for disjoint update/delete blocks",
        cfg.name
    );

    let mut shadow: Vec<Vec<u32>> = (0..live)
        .map(|_| nonzero_record(&mut rng, w, plaintext_bits))
        .collect();
    let records: Vec<Option<Vec<u32>>> = (0..n_records)
        .map(|slot| {
            if slot < live {
                Some(shadow[slot as usize].clone())
            } else {
                None
            }
        })
        .collect();
    let (mut server, public) = IncServer::<S>::setup(
        config,
        n_records,
        w,
        &records,
        ResizeMode::Rebuild,
        Some(DEFAULT_KAPPA),
        &mut rng,
    )?;
    // `records` is fully copied into the store `setup` builds; `shadow`
    // (below) already tracks every live value this bench itself needs
    // afterward, so keeping `records` alive too would otherwise idle at the
    // database's own size for no further use (S8 finding F-A1).
    drop(records);
    let mut client = IncClient::<S>::new(&public, 0);
    assert_eq!(server.live(), live);
    assert_eq!(server.capacity(), n_records);

    let total_wanted = (warmup + reps) as usize;

    // insert: consumes genuinely-free slots [live, N) via the allocator's
    // own order, so the batches must fit the free 10% without a resize.
    // Rather than cut the repetition count (which left `frodo-16` with 4
    // timed reps at the default `tau`), each insert batch shrinks to
    // `insert_tau <= tau` ops so that `warmup + reps` of them fit; the
    // cost is reported per op, and the row records `insert_tau`. Only if
    // even one op per batch cannot give `warmup + reps` batches is the
    // repetition count clamped (module docs).
    let insert_tau = tau.min(((free as usize) / total_wanted).max(1) as u32);
    let cap_batches = ((free as usize) / (insert_tau as usize)).max(1);
    let insert_total = total_wanted.min(cap_batches);
    let insert_warmup = (warmup as usize).min(insert_total.saturating_sub(1));
    let insert_reps = (insert_total - insert_warmup).max(1);
    let insert_total = insert_warmup + insert_reps;
    let insert_batches: Vec<Vec<IncOp>> = (0..insert_total)
        .map(|_| {
            (0..insert_tau)
                .map(|_| IncOp::Insert {
                    value: nonzero_record(&mut rng, w, plaintext_bits),
                })
                .collect()
        })
        .collect();
    // The allocator assigns free slots smallest-first, and [live, N) is
    // entirely free before any insert -- so the very first op of the very
    // first (in original-build-order, see `time_batches`) batch always
    // lands at slot `live`, with exactly this value. Captured before
    // `time_batches` consumes the batches, for the self-check below.
    let first_inserted_value = match &insert_batches[0][0] {
        IncOp::Insert { value } => value.clone(),
        _ => unreachable!("insert_batches holds only IncOp::Insert"),
    };
    let (insert_server, insert_client, insert_entries) = time_batches(
        &mut server,
        &mut client,
        insert_batches,
        insert_warmup as u32,
        insert_reps as u32,
        &mut rng,
    );
    let insert_entries_per_op = insert_entries / insert_tau as usize;
    assert_eq!(
        insert_entries_per_op, w as usize,
        "insert entries-per-op must equal w exactly"
    );

    // Op-kind rows are written only after the op-kind self-check (below)
    // passes, so an abort never leaves rows in the append-only CSV.
    let mut op_rows: Vec<Vec<String>> = Vec::with_capacity(3);
    {
        let mut row = common_prefix(insert_reps as u32, insert_warmup as u32, insert_tau);
        row.push("op-kind".to_string());
        row.push("insert".to_string());
        row.push(insert_entries_per_op.to_string());
        row.push(live.to_string());
        row.push(n_records.to_string());
        row.extend(stats_fields_divided(&insert_server, f64::from(insert_tau)));
        row.extend(stats_fields_divided(&insert_client, insert_entries as f64));
        row.extend(blanks(9)); // resize
        row.extend(blanks(8)); // append-rows
        op_rows.push(row);
    }

    // update: a fixed block [0, tau) -- occupancy-neutral, so no distinct-
    // batch requirement, but the value is shadow-tracked so every op
    // still changes exactly w cells.
    let update_batches: Vec<Vec<IncOp>> = (0..total_wanted)
        .map(|_| {
            (0..tau)
                .map(|slot| {
                    bump_record(&mut shadow[slot as usize], plaintext_bits);
                    IncOp::Update {
                        slot,
                        value: shadow[slot as usize].clone(),
                    }
                })
                .collect()
        })
        .collect();
    let (update_server, update_client, update_entries) = time_batches(
        &mut server,
        &mut client,
        update_batches,
        warmup,
        reps,
        &mut rng,
    );
    let update_entries_per_op = update_entries / tau as usize;
    assert_eq!(
        update_entries_per_op, w as usize,
        "update entries-per-op must equal w exactly"
    );

    {
        let mut row = common_prefix(reps, warmup, tau);
        row.push("op-kind".to_string());
        row.push("update".to_string());
        row.push(update_entries_per_op.to_string());
        row.push(live.to_string());
        row.push(n_records.to_string());
        row.extend(stats_fields_divided(&update_server, f64::from(tau)));
        row.extend(stats_fields_divided(&update_client, update_entries as f64));
        row.extend(blanks(9));
        row.extend(blanks(8));
        op_rows.push(row);
    }

    // delete: a disjoint reserved block [live - total*tau, live), one
    // fresh tau-sized sub-range per repetition (a slot can only be
    // deleted once).
    let max_delete_total = ((live / tau).saturating_sub(1)).max(1) as usize;
    let delete_total = total_wanted.min(max_delete_total);
    let delete_base = live - (delete_total as u32) * tau;
    let delete_batches: Vec<Vec<IncOp>> = (0..delete_total)
        .map(|i| {
            let start = delete_base + (i as u32) * tau;
            (start..start + tau)
                .map(|slot| IncOp::Delete { slot })
                .collect()
        })
        .collect();
    let delete_warmup = (warmup as usize).min(delete_total.saturating_sub(1));
    let delete_reps = delete_total - delete_warmup;
    let (delete_server, delete_client, delete_entries) = time_batches(
        &mut server,
        &mut client,
        delete_batches,
        delete_warmup as u32,
        delete_reps as u32,
        &mut rng,
    );
    let delete_entries_per_op = delete_entries / tau as usize;
    assert_eq!(
        delete_entries_per_op, w as usize,
        "delete entries-per-op must equal w exactly"
    );

    {
        let mut row = common_prefix(delete_reps as u32, delete_warmup as u32, tau);
        row.push("op-kind".to_string());
        row.push("delete".to_string());
        row.push(delete_entries_per_op.to_string());
        row.push(live.to_string());
        row.push(n_records.to_string());
        row.extend(stats_fields_divided(&delete_server, f64::from(tau)));
        row.extend(stats_fields_divided(&delete_client, delete_entries as f64));
        row.extend(blanks(9));
        row.extend(blanks(8));
        op_rows.push(row);
    }

    // Self-check: one untouched original record (a live slot between
    // update's [0,tau) and delete's reserved block), one updated slot, one
    // deleted slot, and one inserted slot all decode correctly.
    assert!(
        delete_base > tau,
        "{}: not enough live records ({live}) to reserve a disjoint untouched slot between the update and delete blocks at tau={tau}",
        cfg.name
    );
    let untouched_slot = tau + (delete_base - tau) / 2;
    let inserted_slot = live; // the first slot insert's allocator took
    for (slot, expected) in [
        (0u32, Some(shadow[0].clone())),
        (
            untouched_slot,
            Some(shadow[untouched_slot as usize].clone()),
        ),
        (delete_base, None),
        (inserted_slot, Some(first_inserted_value.clone())),
    ] {
        let pending = client.query(slot, &mut rng)?;
        let ans = server.answer(pending.query())?;
        let decoded = client.finish(&pending, &ans)?;
        assert_eq!(
            decoded,
            expected,
            "{}/{}: op-kind self-check failed at slot {slot}",
            cfg.name,
            S::NAME
        );
    }
    for row in &op_rows {
        sink.row(row)?;
    }

    println!(
        "t4_incremental {}/{} op-kind: live={live}/{n_records} insert_reps={insert_reps} (warmup={insert_warmup}), entries_per_op={w}",
        cfg.name,
        S::NAME,
    );

    // ==================================================================
    // Sub-experiment 2: resizing run (Proposition 5.2).
    // ==================================================================
    let start_capacity = resize_start_capacity(&common.config);
    let target_capacity = start_capacity * 16;
    // Resolve plaintext_bits/w at the *final* (largest) row count the
    // whole 16x run will reach, not at the starting capacity: the noise
    // budget only gets tighter as rows grow (more terms summed), so a
    // `plaintext_bits` that only clears DEFAULT_KAPPA at `start_capacity`
    // can legitimately fail partway through the doublings
    // (`resize_respects_noise_budget`'s own test demonstrates exactly
    // this). `plaintext_bits`/`w` then stay fixed across every resize
    // (Rebuild only changes num_records/rows), so resolving once here,
    // safe for the largest row count, keeps every intermediate resize
    // within budget too.
    let (resize_config, resize_layout_at_target) = index_pir_params::<S>(
        config.lwe_dim(),
        target_capacity,
        cfg.record_bits,
        DEFAULT_KAPPA,
    )?;
    let resize_w = resize_layout_at_target.record_cells();
    let resize_pb = resize_config.plaintext_bits();
    let resize_records: Vec<Option<Vec<u32>>> = vec![None; start_capacity as usize];
    let (mut resize_server, resize_public) = IncServer::<S>::setup(
        resize_config,
        start_capacity,
        resize_w,
        &resize_records,
        ResizeMode::Rebuild,
        Some(DEFAULT_KAPPA),
        &mut rng,
    )?;
    let mut resize_client = IncClient::<S>::new(&resize_public, 0);

    let mut resizes = 0u32;
    let mut inserts = 0u64;
    let mut setup_work_madds_total = 0u64;
    let mut setup_s_total = 0f64;
    let mut sample_checks: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut first_batch = true;
    let mut last_sample: Option<(u32, Vec<u32>)> = None;

    while resize_server.capacity() < target_capacity {
        let batch: Vec<IncOp> = (0..tau)
            .map(|_| IncOp::Insert {
                value: nonzero_record(&mut rng, resize_w, resize_pb),
            })
            .collect();
        let t0 = Instant::now();
        let outcome = resize_server.apply(&batch, &mut rng)?;
        let dt = t0.elapsed();
        inserts += batch.len() as u64;
        setup_work_madds_total += outcome.setup_work;
        let resized_this_batch = outcome
            .items
            .iter()
            .any(|it| matches!(it, StreamItem::Resize { .. }));
        if resized_this_batch {
            resizes += 1;
            setup_s_total += dt.as_secs_f64();
        }
        for item in &outcome.items {
            resize_client.apply(item)?; // untimed: kept in lockstep for the final sampled self-check.
        }
        if first_batch || resized_this_batch {
            if let IncOp::Insert { value } = &batch[0] {
                sample_checks.push((outcome.assigned[0], value.clone()));
            }
            first_batch = false;
        }
        if let IncOp::Insert { value } = batch.last().unwrap() {
            last_sample = Some((*outcome.assigned.last().unwrap(), value.clone()));
        }
    }
    if let Some(s) = last_sample {
        sample_checks.push(s);
    }
    assert_eq!(
        resizes, 4,
        "16x growth by doubling from a small tau must be exactly 4 doublings"
    );
    assert_eq!(resize_server.capacity(), target_capacity);

    for (slot, expected) in &sample_checks {
        let pending = resize_client.query(*slot, &mut rng)?;
        let ans = resize_server.answer(pending.query())?;
        let decoded = resize_client.finish(&pending, &ans)?;
        assert_eq!(
            decoded,
            Some(expected.clone()),
            "{}/{}: resize run self-check failed at slot {slot}",
            cfg.name,
            S::NAME
        );
    }

    let nw = f64::from(resize_config.lwe_dim()) * f64::from(resize_w);
    let amortized_madds_per_insert = setup_work_madds_total as f64 / inserts as f64;
    let amortized_ratio = amortized_madds_per_insert / nw;

    {
        let mut row = common_prefix(1, 0, tau);
        row.push("resize".to_string());
        row.extend(blanks(4)); // op-kind identity columns
        row.extend(blanks(10)); // op-kind stats (5+5)
        row.push(start_capacity.to_string());
        row.push(resize_server.capacity().to_string());
        row.push(resizes.to_string());
        row.push(inserts.to_string());
        row.push(setup_work_madds_total.to_string());
        row.push(setup_s_total.to_string());
        row.push(amortized_madds_per_insert.to_string());
        row.push(nw.to_string());
        row.push(amortized_ratio.to_string());
        row.extend(blanks(8));
        sink.row(&row)?;
    }

    println!(
        "t4_incremental {}/{} resize: {start_capacity} -> {} in {resizes} resizes, {inserts} inserts, amortized={amortized_madds_per_insert:.1} (nw={nw:.0}, ratio={amortized_ratio:.2})",
        cfg.name,
        S::NAME,
        resize_server.capacity(),
    );

    // ==================================================================
    // Sub-experiment 3: append-rows run (Remark 5.3).
    // ==================================================================
    let grow_start_capacity = start_capacity;
    // As in the resize run above: resolve plaintext_bits/w at the capacity
    // this run will actually reach (one doubling), not at the starting
    // one, so the noise budget holds after the growth, not just before it.
    let (grow_config, grow_layout_at_target) = index_pir_params::<S>(
        config.lwe_dim(),
        grow_start_capacity * 2,
        cfg.record_bits,
        DEFAULT_KAPPA,
    )?;
    let grow_w = grow_layout_at_target.record_cells();
    let grow_pb = grow_config.plaintext_bits();
    // AppendRows keeps `ell` fixed at whatever the *deployed* (start-
    // capacity) layout has (Remark 5.3: it grows taller, never re-squares)
    // -- unlike `grow_layout_at_target` above, which computed a fresh,
    // re-squared `ell` for a from-scratch 2x-capacity layout. `max_rows`
    // must match `IncServer::apply`'s own `new_capacity.div_ceil(ell)`
    // using the *deployed* `ell`, so it is computed the same way here.
    let grow_start_layout = rrpir_lwe::Layout::for_scheme::<S>(grow_start_capacity, grow_w)?;
    let max_rows = (grow_start_capacity * 2).div_ceil(grow_start_layout.records_per_row());

    let grow_shadow: Vec<Vec<u32>> = (0..grow_start_capacity - 1)
        .map(|_| nonzero_record(&mut rng, grow_w, grow_pb))
        .collect();
    let grow_records: Vec<Option<Vec<u32>>> = (0..grow_start_capacity)
        .map(|slot| {
            if slot < grow_start_capacity - 1 {
                Some(grow_shadow[slot as usize].clone())
            } else {
                None
            }
        })
        .collect();
    let (mut grow_server, grow_public) = IncServer::<S>::setup(
        grow_config,
        grow_start_capacity,
        grow_w,
        &grow_records,
        ResizeMode::AppendRows { max_rows },
        Some(DEFAULT_KAPPA),
        &mut rng,
    )?;
    let mut grow_client = IncClient::<S>::new(&grow_public, 0);

    let hint_before = grow_client.inner().hint().clone();
    let old_rows = grow_server.params().layout().rows();
    let old_cols = grow_server.params().layout().cols();

    // Exactly one free slot exists; a 2-insert batch overflows it by 1,
    // forcing exactly one clean doubling.
    let insert_values: Vec<Vec<u32>> = (0..2)
        .map(|_| nonzero_record(&mut rng, grow_w, grow_pb))
        .collect();
    let batch: Vec<IncOp> = insert_values
        .iter()
        .cloned()
        .map(|value| IncOp::Insert { value })
        .collect();

    let t0 = Instant::now();
    let outcome = grow_server.apply(&batch, &mut rng)?;
    let grow_server_ns = t0.elapsed().as_nanos() as f64;
    assert_eq!(
        outcome.items.len(),
        2,
        "expected exactly one Grow item then one Batch item"
    );
    let grow_event = match outcome.items[0] {
        StreamItem::Grow(e) => e,
        _ => panic!("expected a Grow item first"),
    };
    let grow_setup_work_madds = outcome.setup_work;
    assert_eq!(
        grow_setup_work_madds, 0,
        "Remark 5.3: growth must spend no LWE multiply-add"
    );

    let t1 = Instant::now();
    grow_client.apply(&outcome.items[0])?;
    let grow_client_ns = t1.elapsed().as_nanos() as f64;
    grow_client.apply(&outcome.items[1])?; // untimed: folds the batch too, to stay in lockstep for the self-check.

    let new_rows = grow_event.rows;
    let grow_bytes_appended = u64::from(new_rows - old_rows) * u64::from(old_cols) * 4;
    let hint_after = grow_client.inner().hint().clone();
    let hint_unchanged = hint_before.as_slice() == hint_after.as_slice();
    assert!(
        hint_unchanged,
        "Remark 5.3: growth must not change the hint"
    );

    let old_live_slot = 0u32;
    let inserted_slot = outcome.assigned[0];
    let empty_slot = grow_start_capacity + 1;
    for (slot, expected) in [
        (old_live_slot, Some(grow_shadow[0].clone())),
        (inserted_slot, Some(insert_values[0].clone())),
        (empty_slot, None),
    ] {
        let pending = grow_client.query(slot, &mut rng)?;
        let ans = grow_server.answer(pending.query())?;
        let decoded = grow_client.finish(&pending, &ans)?;
        assert_eq!(
            decoded,
            expected,
            "{}/{}: append-rows self-check failed at slot {slot}",
            cfg.name,
            S::NAME
        );
    }

    {
        let mut row = common_prefix(1, 0, tau);
        row.push("append-rows".to_string());
        row.extend(blanks(4));
        row.extend(blanks(10));
        row.extend(blanks(9));
        row.push(grow_start_capacity.to_string());
        row.push(old_rows.to_string());
        row.push(new_rows.to_string());
        row.push(grow_server_ns.to_string());
        row.push(grow_client_ns.to_string());
        row.push(grow_bytes_appended.to_string());
        row.push(grow_setup_work_madds.to_string());
        row.push(hint_unchanged.to_string());
        sink.row(&row)?;
    }

    println!(
        "t4_incremental {}/{} append-rows: rows {old_rows} -> {new_rows}, {grow_bytes_appended}B appended, hint_unchanged={hint_unchanged}",
        cfg.name,
        S::NAME,
    );

    Ok(())
}
