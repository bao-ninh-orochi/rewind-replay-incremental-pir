//! `t1_staleness_ops` -- the staleness-update half of Table 1 (Sec. 8.1):
//! `DBMutation`, transcript entries/bytes, `StalenessUpdate`, `Rewind`
//! (client-full, client-restricted), `Replay`, and patch-per
//! -changed-cell costs (client move, server hint service, prepared-pair
//! repair). Paper config ID `T1` (`docs/paper-numbers.md`); the base
//! -scheme half is `t1_lwe_ops`.
//!
//! # What this measures
//!
//! Two independent phases, both starting from the *same* one-time `Setup`
//! (cloned per sub-run rather than recomputed -- `Setup`'s dominant
//! `Theta(rho*n*omega)` cost is paid exactly once per invocation):
//!
//! **Phase A (per-op / per-entry).** For each update kind, `full-record`
//! (`--tau` distinct records, every cell bumped) and `k-cells` (`--tau`
//! distinct records, `--k-cells` cells bumped each) built by
//! `rrpir_bench::staleness_build`: `DBMutation` (`Server::apply_batch`) is
//! measured with the usual warm-up-then-reps discipline, one pre-built
//! batch applied to the (progressively mutated) server per repetition --
//! unlike `t1_lwe_ops`'s `setup_s`, `apply_batch` is cheap enough to repeat
//! meaningfully, so it gets no single-sample exception. `encode` and
//! `decode` are each timed the same way, on one representative applied
//! transcript (every batch is the same kind/size by construction, so any
//! one of them stands in for the rest). `StalenessUpdate` is timed folding
//! one further real batch's transcript into a *populated* `F` -- the one a
//! client holds after every batch of the phase (its support is recorded in
//! `staleness_apply_into_support`) -- never into an empty `F`, which would
//! price only inserts into a fresh hash map.
//!
//! **Phase B (vs. staleness `c`).** The fixed grid `{10^2, 10^3, 10^4, 10^5,
//! 10^6}` (clamped to `N̂*w`, deduplicated after clamping), for both change
//! spreads (`uniform`, `records` -- both always run). `F` is grown
//! incrementally across the ascending grid
//! (`rrpir_bench::staleness_build::GrowingStaleness`), so the whole grid
//! costs `O(final c)` of `DBMutation` work. At each point: full and
//! restricted `Rewind` (+ per-cell), `Replay`, a client pin-move `Patch` (+
//! per-cell), the server hint service's incremental `patch_hint` on just
//! this grid point's own batch (+ per-cell), and a prepared-pair `repair`
//! on that same batch (+ per-cell-per-pair).
//!
//! # Timing discipline specifics
//!
//! Phase A's `apply_batch` measurement pre-builds `warm-up+reps` batches
//! against a scratch `Database` that mirrors the real server's own
//! trajectory one batch at a time (so every pre-built batch is a real,
//! correctly-sized change relative to whatever state the server will
//! actually be in when it later receives it), then applies one per
//! repetition to the real server, whose state drifts across reps -- the
//! per-op cost is stationary for random updates of a fixed kind, so this
//! is a fair repeated measurement, not `reps` copies of the same call
//! (unlike, say, `t1_lwe_ops`'s `answer_ns`, which reuses one fixed query).
//!
//! `rewind_full_ns`/`rewind_restricted_ns` each run `rrpir_bench::measure`
//! (not `measure_batched`) on one scratch `Answer`, cloned once outside the
//! timer and mutated in place across every repeated call: both `rewind`
//! calls perform the same count of multiply-adds regardless of the
//! buffer's current contents, so re-rewinding an already-rewound scratch
//! answer costs the same as the first call even as its values drift, under
//! wrapping arithmetic, into numbers with no decoding meaning by the end
//! of the run -- correctness is checked separately, never on this scratch
//! buffer (see "Self-checks", below). `restricted_ops` (the multiply-add
//! count `rewind_restricted` actually paid, kept in its own CSV column
//! -- see `rewind_restricted_ns_per_cell`'s own docs for why it is *not*
//! this column's denominator) is read from one further, untimed call on a
//! second scratch answer, since it is a deterministic function of
//! `staleness`/`index`, not a timed sample. `patch_ns` (the patch half of
//! `Client::move_pin_by_patch`: `H <- H + A*F`, `rrpir_lwe::patch_hint`) is
//! timed the same way: a fresh `Hint` clone sharing the one canonical
//! `PublicMatrix`, with this grid point's whole accumulated `F`
//! (`Staleness::to_cell_deltas`) built once, outside the timer --
//! **never** a pool of `warmup+reps` full `Client`s or `Hint`s held
//! simultaneously. Two distinct paper-scale runs in this crate's history
//! were corrupted by exactly that: a pool of full `Client`s (each owning
//! an *independent* `rho*n` matrix -- `frodo-18`: ~1.6 GB apiece) did not
//! fit in memory, caught by comparing this column against
//! `service_patch_ns_per_cell`; fixing that to a pool of `Hint` clones
//! still did not fit at `simple-20` scale (~167 MB apiece, ~2 GB for a
//! `warmup+reps`-sized pool, on top of the two full databases this bench
//! already keeps live), caught by `vm.swapusage` growing during that run.
//! `measure_batched` -- never a pool, for any input above a few KB -- is
//! the fix for both. A one-off, untimed self-check per grid point confirms
//! a real `Client::move_pin_by_patch` call lands on the same hint, bit for
//! bit, as this extracted computation. `service_patch_ns` and
//! `repair_ns` are measured against *this grid point's own batch* only
//! (not the accumulated total), mirroring how a real always-on hint
//! service or a queued prepared pair is kept in step batch by batch, never
//! left with a backlog; each still times a fresh, per-call copy of the
//! hint/prepared pair from just before this batch, so the *canonical*
//! running hint/queue this bench itself tracks (for the next grid point)
//! is advanced exactly once, untimed, outside the timed calls.
//!
//! **Server-side Rewind has no column of its own.** `Server::answer_rewound`
//! runs the identical `rewind` call (full, over the server's tracked
//! `Staleness`) after an `Answer` that is excluded from this section, so a
//! "server Rewind" column would be a second copy of `rewind_full_*`; the
//! earlier `rewind_server_*` columns were exactly that and are gone. Read the
//! server's Rewind off `rewind_full_*`.
//!
//! **The lazy form.** `recover_lazy` (the secret-side correction of N1 R1: no
//! `Rewind`, no `Replay`) is timed as its own quantity, full (every cell of
//! `F` handed in) and restricted (only `index`'s residue class), next to
//! plain `recover` on the same query; `lazy_*_ns_per_cell` is the increment
//! over `recover` per changed cell `c` (the same denominator as the Rewind
//! columns). `theta_time_*` is `ceil(patch_ns_per_cell / rewind_ns_per_cell)`
//! per spread and grid point, the threshold `theta` of the per-cell rule for
//! that rewind variant (and for the lazy form), so the report needs no second
//! source for the rule's price ratio.
//!
//! # Self-checks
//!
//! Phase B also decodes the current record through `recover_lazy` (full and
//! restricted) at every grid point and asserts it equals the live database.
//!
//! Phase A: after applying the batch, a fresh `Client` folds the same
//! transcript and its `version()` matches the server's. Phase B: at every
//! grid point, a real (unpooled) `Client::move_pin_by_patch` call's
//! resulting hint is checked against `patch_hint` applied to the same
//! deltas, bit for bit (see `patch_ns` above); at the largest achieved `c`
//! for each spread, the full `Rewind`+`Recover`+`Replay` pipeline
//! reproduces the live database's value at the queried index bit for bit.
//!
//! # Expected wall-clock
//!
//! Phase B's `patch_ns_per_cell` and `service_patch_ns_per_cell` each time
//! a `patch_hint` call of `Theta(n*c)` (Prop 4.6's fixed cost per changed
//! cell); at the grid's top end (`c=10^6`) and a paper-scale `n`
//! (1275/1566), that one grid point alone runs `Theta(n*c)` several times
//! over (`--reps`/`--warmup` repetitions, two separate patch measurements),
//! so a paper-config run of this bench can take low minutes, dominated by
//! this term -- not a hang; `dev-frodo`/`dev-simple` (`scripts/smoke.sh`)
//! finish in well under a second, since `c` there is capped by a much
//! smaller `N̂*w`.
//!
//! # Peak memory
//!
//! Two live `Database`+`PublicMatrix`+`Hint` sets at once (`base`, kept for
//! the whole run, and one `cloned` per spread, the server's own mutable
//! copy) dominate: `rho*omega*4` bytes per database, `rho*n*4` per matrix.
//! `simple-20` is the largest (`rho=omega=2^15`: ~4 GiB per database, ~167
//! MB per matrix, twice over); `frodo-18` has the largest single matrix
//! (`rho=2^18`: ~1.6 GB, transient, only during the once-per-grid-point
//! self-check) but a far smaller database (`omega=1024`). Every pooled
//! measurement now costs only one extra input at a time
//! (`measure_batched`), not `warmup+reps` of them. See
//! `REPRODUCIBILITY.md` for the measured peak per config.

use clap::Parser;
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::{PaperConfig, SchemeKind, by_name};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::measure::{Stats, measure, measure_batched};
use rrpir_bench::staleness_build::{GrowingStaleness, Spread, full_record_batch, k_cells_batch};
use rrpir_bench::workload::{random_records, seeded_rng};
use rrpir_lwe::{
    CellDelta, Database, Frodo, Hint, LweScheme, Setup, Simple, patch_hint, prepare, query,
    random_seed, recover, recover_lazy, repair_prepared, setup_parallel,
};
use rrpir_uipir::{
    Client, Server, Staleness, TranscriptBounds, decode, encode, entry_bits, replay, rewind,
    rewind_restricted,
};
use std::hint::black_box;
use std::time::Instant;

#[derive(Parser)]
#[command(
    about = "T1 (staleness half): DBMutation, StalenessUpdate, Rewind, Replay, and patch costs (Sec. 8.1)."
)]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    /// Operations per batch in Phase A (per-op/per-entry section).
    #[arg(long, default_value_t = 1000)]
    tau: u32,

    /// Cells changed per operation for the `k-cells` update kind.
    #[arg(long, default_value_t = 8)]
    k_cells: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateKind {
    FullRecord,
    KCells,
}

impl UpdateKind {
    fn name(self) -> &'static str {
        match self {
            UpdateKind::FullRecord => "full-record",
            UpdateKind::KCells => "k-cells",
        }
    }
}

const T1_C_GRID: &[usize] = &[100, 1_000, 10_000, 100_000, 1_000_000];

#[rustfmt::skip]
const HEADER: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build", "reps", "warmup", "tau", "k_cells",
    // Phase A (empty for a Phase B row):
    "update_kind", "entries_per_op",
    "apply_batch_median_ns", "apply_batch_mean_ns", "apply_batch_min_ns",
    "apply_batch_max_ns", "apply_batch_stddev_ns",
    "codec_bytes_per_entry", "fixed_width_bits_per_entry",
    "encode_median_ns", "encode_mean_ns", "encode_min_ns", "encode_max_ns", "encode_stddev_ns",
    "decode_median_ns", "decode_mean_ns", "decode_min_ns", "decode_max_ns", "decode_stddev_ns",
    "staleness_apply_median_ns", "staleness_apply_mean_ns", "staleness_apply_min_ns",
    "staleness_apply_max_ns", "staleness_apply_stddev_ns", "staleness_apply_into_support",
    // Phase B (empty for a Phase A row):
    "spread", "c",
    "rewind_full_median_ns", "rewind_full_mean_ns", "rewind_full_min_ns", "rewind_full_max_ns",
    "rewind_full_stddev_ns", "rewind_full_ns_per_cell",
    "rewind_restricted_median_ns", "rewind_restricted_mean_ns", "rewind_restricted_min_ns",
    "rewind_restricted_max_ns", "rewind_restricted_stddev_ns", "rewind_restricted_ns_per_cell",
    "restricted_ops",
    "replay_median_ns", "replay_mean_ns", "replay_min_ns", "replay_max_ns", "replay_stddev_ns",
    "patch_ns_per_cell", "service_patch_ns_per_cell", "repair_ns_per_cell_per_pair",
    // The lazy (secret-side) form of the correction, `recover_lazy`: no
    // Rewind, no Replay. `recover_base_*` is plain `recover` on the same
    // query (the n*w part the lazy form shares), `lazy_*` the whole lazy
    // decode, so `lazy_*_ns_per_cell` = (lazy median - recover median) / c.
    "recover_base_median_ns",
    "lazy_full_median_ns", "lazy_full_mean_ns", "lazy_full_min_ns", "lazy_full_max_ns",
    "lazy_full_stddev_ns", "lazy_full_ns_per_cell",
    "lazy_restricted_median_ns", "lazy_restricted_mean_ns", "lazy_restricted_min_ns",
    "lazy_restricted_max_ns", "lazy_restricted_stddev_ns", "lazy_restricted_ns_per_cell",
    "lazy_restricted_cells",
    // The price ratios BE(theta) needs, theta = ceil(patch / rewind) per cell.
    "theta_time_full", "theta_time_restricted", "theta_time_lazy_full",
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

/// `theta_time = ceil(patch_ns_per_cell / rewind_ns_per_cell)`: the
/// threshold of the per-cell rule `BE(theta)` (N1 R2) for these two measured
/// per-cell prices; `-` if the denominator is not a positive finite number
/// (a lazy per-cell cost measured as a difference can be noise-sized).
fn theta_time(patch_ns_per_cell: f64, rewind_ns_per_cell: f64) -> String {
    if rewind_ns_per_cell.is_finite() && rewind_ns_per_cell > 0.0 && patch_ns_per_cell.is_finite() {
        ((patch_ns_per_cell / rewind_ns_per_cell).ceil() as u64).to_string()
    } else {
        "-".to_string()
    }
}

fn na5() -> [String; 5] {
    std::array::from_fn(|_| String::new())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let common = cli.common;
    let cfg = by_name(&common.config)?;
    match cfg.scheme {
        SchemeKind::Frodo => run::<Frodo>(cfg, &common, cli.tau, cli.k_cells),
        SchemeKind::Simple => run::<Simple>(cfg, &common, cli.tau, cli.k_cells),
    }
}

/// Common row prefix (the shared columns every row of this bench carries).
#[allow(clippy::too_many_arguments)]
fn common_prefix<S: LweScheme>(
    cfg: &PaperConfig,
    config: rrpir_lwe::LweConfig,
    layout: rrpir_lwe::Layout,
    common: &CommonArgs,
    meta: &RunMeta,
    tau: u32,
    k_cells: u32,
) -> Vec<String> {
    vec![
        "t1_staleness_ops".to_string(),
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
        common.reps.to_string(),
        common.warmup.to_string(),
        tau.to_string(),
        k_cells.to_string(),
    ]
}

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
    // further use (S8 finding F-A1 -- the same dead-buffer pattern
    // `t1_lwe_ops` surfaced, here too).
    drop(records);
    let seed = random_seed(&mut rng);
    // setup_parallel: this bench never times Setup itself (unlike
    // t1_lwe_ops), so the multi-threaded, bit-identical path is exactly the
    // "bench preamble" it exists for -- and meaningfully speeds up the
    // paper-scale configs, which every phase below clones from once.
    let base = setup_parallel::<S>(config, db, seed)?;

    let bounds = TranscriptBounds {
        num_records: layout.num_records(),
        record_cells: layout.record_cells(),
        plaintext_bits: config.plaintext_bits(),
    };

    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("t1_staleness_ops", HEADER)?;
    let warmup = common.warmup;
    let reps = common.reps;
    let total = (warmup + reps) as usize;

    // ---- Phase A: per-op / per-entry, one update kind at a time --------
    for kind in [UpdateKind::FullRecord, UpdateKind::KCells] {
        let cloned = Setup {
            params: base.params.clone(),
            matrix: base.matrix.clone(),
            db: base.db.clone(),
            hint: base.hint.clone(),
        };
        let (mut server, public) = Server::new(cloned, 0);
        let num_ops = tau.min(layout.num_records());

        // DBMutation: measured over warm-up + reps, like every other column
        // (apply_batch is cheap, unlike t1_lwe_ops's setup_s, whose
        // single-sample exception does not apply here). `total` fresh
        // batches of the same kind/size are built up front, outside the
        // timer, against a scratch Database that mirrors the server's own
        // trajectory one batch at a time -- so every pre-built batch is a
        // real, correctly-sized change relative to whatever state the
        // server will actually be in when it later receives it, even
        // though none of them touch the real server yet.
        let mut scratch = server.db().clone();
        let mut batches = Vec::with_capacity(total);
        for _ in 0..total {
            let batch = match kind {
                UpdateKind::FullRecord => full_record_batch(
                    &scratch,
                    layout,
                    config.plaintext_bits(),
                    num_ops,
                    Spread::Uniform,
                    &mut rng,
                ),
                UpdateKind::KCells => k_cells_batch(
                    &scratch,
                    layout,
                    config.plaintext_bits(),
                    num_ops,
                    k_cells,
                    Spread::Uniform,
                    &mut rng,
                ),
            };
            for u in &batch {
                scratch.record_mut(u.index).copy_from_slice(&u.value);
            }
            batches.push(batch);
        }

        // Timed: apply one pre-built batch per repetition to the real
        // server -- its state drifts across reps (matching `scratch`'s
        // already-computed trajectory), which is fine because the per-op
        // cost is stationary for random updates of a fixed kind, not
        // `reps` copies of literally the same call. A running client folds
        // every applied transcript (warm-up included), so the self-check
        // below covers the whole sequence, not just the timed reps.
        let mut check_client = Client::<S>::new(&public, 0);
        let mut apply_batch_samples = Vec::with_capacity(reps as usize);
        let mut entries_total = 0u64;
        let mut last_trans: Option<rrpir_uipir::Transcript> = None;
        for (i, batch) in batches.into_iter().enumerate() {
            let t0 = Instant::now();
            let trans = server.apply_batch(black_box(&batch))?;
            let dt = t0.elapsed();
            let trans = black_box(trans);
            check_client.apply_transcript(&trans)?;
            if i >= warmup as usize {
                apply_batch_samples.push(dt.as_nanos() as f64);
                entries_total += trans.len() as u64;
            }
            last_trans = Some(trans);
        }
        let trans = last_trans.expect("total = warmup + reps >= 1");

        assert_eq!(
            check_client.version(),
            server.version(),
            "{}/{}: {}: client/server version mismatch after DBMutation",
            cfg.name,
            S::NAME,
            kind.name()
        );

        let apply_batch_stats = Stats::from_samples(&apply_batch_samples);
        let entries_per_op = (entries_total as f64 / reps as f64) / num_ops as f64;
        // codec/fixed-width/encode/decode below read the *last* applied
        // transcript -- every batch is the same kind/size by construction,
        // so any one of them is representative.
        let entries = trans.len();

        // StalenessUpdate is timed into a *populated* `F` -- the one
        // `check_client` holds after every batch above -- never into an
        // empty one, which would price only hash-map inserts into a fresh
        // table: a real client folds each batch into an `F` that already
        // holds everything since its pin. The folded transcript is one more
        // real batch of the same kind (built against `scratch`, which
        // mirrors the server), so every resulting sum is a true `D_k -
        // D_pin` entry and stays in `(-p,p)` by construction.
        let next_batch = match kind {
            UpdateKind::FullRecord => full_record_batch(
                &scratch,
                layout,
                config.plaintext_bits(),
                num_ops,
                Spread::Uniform,
                &mut rng,
            ),
            UpdateKind::KCells => k_cells_batch(
                &scratch,
                layout,
                config.plaintext_bits(),
                num_ops,
                k_cells,
                Spread::Uniform,
                &mut rng,
            ),
        };
        let next_trans = server.apply_batch(&next_batch)?;
        drop(next_batch);
        let populated = check_client.staleness().clone();
        let populated_support = populated.support();
        let next_entries = next_trans.len();

        let codec_bytes = encode(&trans).len();
        let fixed_width_bits = entry_bits(
            bounds.num_records,
            bounds.record_cells,
            bounds.plaintext_bits,
        );

        let encode_stats = measure(warmup, reps, || black_box(encode(black_box(&trans))));

        let encoded = encode(&trans);
        let decode_stats = measure(warmup, reps, || {
            decode(black_box(&encoded), black_box(&bounds))
                .expect("decode of our own encoding cannot fail")
        });

        // The closure returns the scratch `f` itself (rather than the `()`
        // its `.expect()` call would otherwise yield) so its drop happens
        // where every other measurement's does, outside the timer -- F-A4:
        // dropping a populated `Staleness` here is real (non-trivial) work,
        // and doing it inside the closure's body would time that drop
        // alongside `apply` itself.
        let staleness_apply_stats = measure_batched(
            warmup,
            reps,
            || populated.clone(),
            |mut f| {
                f.apply(black_box(&next_trans), black_box(&bounds))
                    .expect("apply of a transcript this server just produced cannot fail");
                f
            },
        );
        drop(populated);

        let mut row = common_prefix::<S>(cfg, config, layout, common, &meta, tau, k_cells);
        row.push(kind.name().to_string());
        row.push(entries_per_op.to_string());
        row.extend(
            stats_fields(&apply_batch_stats)
                .map(|s| (s.parse::<f64>().unwrap() / num_ops as f64).to_string()),
        );
        row.push((codec_bytes as f64 / entries.max(1) as f64).to_string());
        row.push(fixed_width_bits.to_string());
        row.extend(
            stats_fields(&encode_stats)
                .map(|s| (s.parse::<f64>().unwrap() / entries.max(1) as f64).to_string()),
        );
        row.extend(
            stats_fields(&decode_stats)
                .map(|s| (s.parse::<f64>().unwrap() / entries.max(1) as f64).to_string()),
        );
        row.extend(
            stats_fields(&staleness_apply_stats)
                .map(|s| (s.parse::<f64>().unwrap() / next_entries.max(1) as f64).to_string()),
        );
        row.push(populated_support.to_string());
        // Phase B columns: not applicable.
        row.push(String::new()); // spread
        row.push(String::new()); // c
        row.extend(na5()); // rewind_full
        row.push(String::new());
        row.extend(na5()); // rewind_restricted
        row.push(String::new());
        row.push(String::new()); // restricted_ops
        row.extend(na5()); // replay
        row.push(String::new()); // patch_ns_per_cell
        row.push(String::new()); // service_patch_ns_per_cell
        row.push(String::new()); // repair_ns_per_cell_per_pair
        row.push(String::new()); // recover_base_median_ns
        row.extend(na5()); // lazy_full
        row.push(String::new());
        row.extend(na5()); // lazy_restricted
        row.push(String::new());
        row.push(String::new()); // lazy_restricted_cells
        row.push(String::new()); // theta_time_full
        row.push(String::new()); // theta_time_restricted
        row.push(String::new()); // theta_time_lazy_full
        sink.row(&row)?;

        println!(
            "t1_staleness_ops {}/{} phase A {}: {entries} entries/{num_ops} ops, apply_batch_median={:.0}ns/op, codec={:.1}B/entry",
            cfg.name,
            S::NAME,
            kind.name(),
            apply_batch_stats.median_ns / num_ops as f64,
            codec_bytes as f64 / entries.max(1) as f64,
        );
    }

    // ---- Phase B: vs staleness c, both spreads ---------------------------
    let index = layout.num_records() / 2;
    let nhatw = layout.num_records() as usize * layout.record_cells() as usize;
    let n = config.lwe_dim() as usize;
    let ell = layout.records_per_row();

    let mut grid: Vec<usize> = T1_C_GRID.iter().map(|&c| c.min(nhatw)).collect();
    grid.sort_unstable();
    grid.dedup();

    for spread in [Spread::Uniform, Spread::Records] {
        let cloned = Setup {
            params: base.params.clone(),
            matrix: base.matrix.clone(),
            db: base.db.clone(),
            hint: base.hint.clone(),
        };
        let (mut server, public) = Server::new(cloned, 0);
        let mut growth = GrowingStaleness::new();
        let mut growth_transcripts: Vec<rrpir_uipir::Transcript> = Vec::new();
        let mut service_hint: Hint = base.hint.clone();
        let mut last_c = 0usize;
        // Rows are written only after this spread's end-to-end self-check
        // (below) passes, so an abort never leaves rows in the append-only
        // CSV.
        let mut spread_rows: Vec<Vec<String>> = Vec::new();

        for &c_target in &grid {
            let delta = c_target.saturating_sub(growth.touched_len());
            if delta == 0 {
                continue;
            }
            let (updates, _added) = growth.grow(
                server.db(),
                layout,
                config.plaintext_bits(),
                delta,
                spread,
                &mut rng,
            );
            if updates.is_empty() {
                continue;
            }
            let trans = server.apply_batch(&updates)?;
            // Dead from here on: at `simple-20`, `c=10^6` this is ~600K full
            // record copies (~2.5 GB) that would otherwise stay alive through
            // every timed measurement of this grid point.
            drop(updates);
            let c = growth.touched_len();
            last_c = c;

            // -- service_patch_ns_per_cell: this batch's own deltas only,
            // measured on a fresh copy of the hint (from just before this
            // batch) built immediately before each timed call
            // (`measure_batched`) -- never a pool of `warmup+reps` copies
            // held simultaneously: at `simple-20` scale one `Hint` clone is
            // ~167 MB, and this crate's history includes a paper-scale run
            // where pools exactly like that (this one and `patch_stats`'s,
            // below) did not fit in memory and corrupted both measurements
            // with swap I/O. The canonical `service_hint` then advances
            // exactly once, untimed.
            let deltas: &[CellDelta] = trans.entries();
            let hint_before = service_hint.clone();
            patch_hint(&base.params, &base.matrix, &mut service_hint, deltas)?;
            let service_patch_stats = measure_batched(
                warmup,
                reps,
                || hint_before.clone(),
                |mut h| {
                    patch_hint(
                        black_box(&base.params),
                        black_box(&base.matrix),
                        &mut h,
                        black_box(deltas),
                    )
                    .expect("patch_hint on our own deltas cannot fail");
                    black_box(h)
                },
            );
            let service_patch_ns_per_cell = service_patch_stats.median_ns / deltas.len() as f64;

            // -- repair_ns_per_cell_per_pair: same batch's deltas, a fresh
            // prepared pair built immediately before each timed call.
            let repair_stats = measure_batched(
                warmup,
                reps,
                || prepare::<S, _>(&base.params, &base.matrix, &base.hint, &mut rng),
                |mut p| {
                    repair_prepared::<S>(black_box(&base.params), &mut p, black_box(deltas));
                    black_box(p)
                },
            );
            let repair_ns_per_cell_per_pair = repair_stats.median_ns / deltas.len() as f64;

            growth_transcripts.push(trans);

            // -- Build the accumulated Staleness (for rewind/replay) by
            // replaying every kept transcript into a scratch Staleness.
            let mut staleness = Staleness::new();
            for t in &growth_transcripts {
                staleness.apply(t, &bounds)?;
            }
            debug_assert_eq!(staleness.support(), c);

            let (query_obj, query_state) =
                query::<S, _>(&base.params, &base.matrix, index, &mut rng)?;
            let ans_current = server.answer(&query_obj)?;

            // One scratch `Answer` each, mutated in place across every
            // call (`measure`, not `measure_batched`: D2/S8) -- never a
            // fresh clone per repetition. `rewind`/`rewind_restricted`
            // perform the same |supp F| (or |supp F ∩ cols(i)|)
            // multiply-adds regardless of the buffer's current contents,
            // so re-rewinding an already-rewound scratch answer costs the
            // same as the first call, even though its values drift under
            // wrapping arithmetic into numbers with no decoding meaning;
            // correctness is checked separately, on a freshly rewound copy
            // (`ans_at_pin`, below) and by the self-check at the end of
            // each spread. Neither `rewind` nor `rewind_restricted`'s
            // return value (a multiply-add count) depends on the scratch
            // buffer's contents, so it alone would not stop the optimizer
            // from proving the mutation dead; each closure `black_box`es
            // the buffer itself after mutating it to prevent that.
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

            // restricted_ops (kept for its own CSV column, D3): one
            // untimed call on its own scratch answer, never derived from
            // the timed samples above/below -- it is a deterministic
            // function of `staleness`/`index`, not a per-call measurement.
            let mut restricted_ops_scratch = ans_current.answer.clone();
            let restricted_ops = rewind_restricted(
                &layout,
                query_obj.as_slice(),
                &staleness,
                restricted_ops_scratch.as_mut_slice(),
                index,
            )
            .expect("rewind_restricted at a self-checked config cannot fail");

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

            let mut ans_at_pin = ans_current.answer.clone();
            rewind_restricted(
                &layout,
                query_obj.as_slice(),
                &staleness,
                ans_at_pin.as_mut_slice(),
                index,
            )?;
            let v_at_pin = recover::<S>(&base.params, &base.hint, &query_state, &ans_at_pin)?;
            let delta_i = staleness.record(index);
            let replay_stats = measure(warmup, reps, || {
                replay(
                    black_box(&v_at_pin),
                    black_box(delta_i),
                    config.plaintext_bits(),
                )
            });

            // -- The lazy (secret-side) form: `recover_lazy` subtracts
            // `gamma * (sA)[row]` per stale cell from `s*H`'s column, so there
            // is no Rewind and no Replay. `recover_base` is plain `recover`
            // on the same query and answer (the `n*w` part the lazy decode
            // shares); the per-cell lazy cost is the difference over `c`.
            // Inputs are prebuilt outside the timers: the full form is handed
            // every cell of `F` (entries outside `cols(i)` cost an O(1)
            // check each), the restricted form only the cells of `index`'s
            // residue class, as the client does (`read_current_lazy`).
            let all_cells = staleness.to_cell_deltas();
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
            let (lazy_record, lazy_madds) = recover_lazy::<S, _>(
                &base.params,
                &base.hint,
                &query_state,
                &ans_current.answer,
                all_cells.iter().copied(),
            )?;
            assert_eq!(
                lazy_record,
                server.db().record(index),
                "{}/{}: spread={spread:?} c={c}: recover_lazy (full) does not decode the current record",
                cfg.name,
                S::NAME
            );
            assert_eq!(
                recover_lazy::<S, _>(
                    &base.params,
                    &base.hint,
                    &query_state,
                    &ans_current.answer,
                    class_cells.iter().copied(),
                )?
                .0,
                lazy_record,
                "{}/{}: spread={spread:?} c={c}: restricted and full lazy decodes differ",
                cfg.name,
                S::NAME
            );
            debug_assert_eq!(lazy_madds, class_cells.len());
            let recover_base_stats = measure(warmup, reps, || {
                recover::<S>(
                    black_box(&base.params),
                    black_box(&base.hint),
                    black_box(&query_state),
                    black_box(&ans_current.answer),
                )
                .expect("recover on our own answer cannot fail")
            });
            let lazy_full_stats = measure(warmup, reps, || {
                recover_lazy::<S, _>(
                    black_box(&base.params),
                    black_box(&base.hint),
                    black_box(&query_state),
                    black_box(&ans_current.answer),
                    black_box(&all_cells).iter().copied(),
                )
                .expect("recover_lazy on our own answer cannot fail")
            });
            let lazy_restricted_stats = measure(warmup, reps, || {
                recover_lazy::<S, _>(
                    black_box(&base.params),
                    black_box(&base.hint),
                    black_box(&query_state),
                    black_box(&ans_current.answer),
                    black_box(&class_cells).iter().copied(),
                )
                .expect("recover_lazy on our own answer cannot fail")
            });
            let lazy_full_ns_per_cell =
                (lazy_full_stats.median_ns - recover_base_stats.median_ns) / c as f64;
            let lazy_restricted_ns_per_cell =
                (lazy_restricted_stats.median_ns - recover_base_stats.median_ns) / c as f64;

            // -- patch_ns_per_cell: the patch half of Client::move_pin_by_patch
            // (H <- H + A*F, rrpir_lwe::patch_hint) timed directly, on a fresh
            // Hint clone sharing ONE PublicMatrix, built immediately before
            // each timed call (`measure_batched`) -- never a pool of `total`
            // full Clients (each would expand and own an *independent*
            // rho*n matrix: frodo-18, ~1.6 GB apiece) NOR a pool of `total`
            // Hint clones held simultaneously (simple-20: ~167 MB apiece,
            // ~2 GB for a `warmup+reps`-sized pool) -- this crate's history
            // includes a paper-scale run corrupted by each of those in turn,
            // the first found by comparing this column against
            // `service_patch_ns_per_cell` (which already used a shared
            // matrix), the second by `vm.swapusage` growing during a
            // `simple-20` run even after the first fix. `patch_deltas`
            // (this grid point's whole accumulated F, sorted) is built once,
            // outside the timer, from the same `staleness` this grid
            // point's Rewind/Replay measurements above already computed --
            // exactly the value `Client::move_pin_by_patch` itself would
            // compute via `Staleness::to_cell_deltas`.
            let patch_deltas = staleness.to_cell_deltas();
            let patch_hint_before = base.hint.clone();
            let patch_stats = measure_batched(
                warmup,
                reps,
                || patch_hint_before.clone(),
                |mut h| {
                    patch_hint(
                        black_box(&base.params),
                        black_box(&base.matrix),
                        &mut h,
                        black_box(&patch_deltas),
                    )
                    .expect("patch_hint on our own deltas cannot fail");
                    black_box(h)
                },
            );
            let patch_ops = n * patch_deltas.len();
            debug_assert_eq!(patch_ops, n * c);

            // Self-check (untimed, once per grid point): a real Client's
            // move_pin_by_patch -- the actual production code path, never
            // pooled -- lands on the same hint, bit for bit, as the extracted
            // computation just timed above. Confirms the timed computation is
            // faithful to what a client actually does, not merely to what
            // this bench assumes it does.
            {
                let mut real_client = Client::<S>::new_parallel(&public, 0);
                for t in &growth_transcripts {
                    real_client
                        .apply_transcript(t)
                        .expect("replaying our own transcripts cannot fail");
                }
                real_client
                    .move_pin_by_patch()
                    .expect("patch at a self-checked config cannot fail");
                let mut expected_hint = patch_hint_before.clone();
                patch_hint(
                    &base.params,
                    &base.matrix,
                    &mut expected_hint,
                    &patch_deltas,
                )
                .expect("patch_hint on our own deltas cannot fail");
                assert_eq!(
                    real_client.hint(),
                    &expected_hint,
                    "{}/{}: spread={spread:?} c={c}: Client::move_pin_by_patch's hint differs \
                     from patch_hint applied to the same deltas -- the timed measurement above \
                     would not be measuring the real code path",
                    cfg.name,
                    S::NAME
                );
            }

            let mut row = common_prefix::<S>(cfg, config, layout, common, &meta, tau, k_cells);
            row.push(String::new()); // update_kind
            row.push(String::new()); // entries_per_op
            row.extend(na5()); // apply_batch
            row.push(String::new()); // codec_bytes_per_entry
            row.push(String::new()); // fixed_width_bits_per_entry
            row.extend(na5()); // encode
            row.extend(na5()); // decode
            row.extend(na5()); // staleness_apply
            row.push(String::new()); // staleness_apply_into_support
            row.push(
                (if spread == Spread::Uniform {
                    "uniform"
                } else {
                    "records"
                })
                .to_string(),
            );
            row.push(c.to_string());
            row.extend(stats_fields(&rewind_full_stats));
            row.push((rewind_full_stats.median_ns / c as f64).to_string());
            row.extend(stats_fields(&rewind_restricted_stats));
            // Per changed cell `c` of `F`, the same denominator as
            // `rewind_full_ns_per_cell` -- never `restricted_ops`, the
            // index-dependent op count `rewind_restricted` actually paid
            // (S8 finding F-A3: `rewind_restricted` scans every record of
            // `F`, so its time is not proportional to `restricted_ops`;
            // see `rrpir_uipir::rewind`'s module docs). `restricted_ops` is
            // still recorded in its own column, below, for reference.
            row.push((rewind_restricted_stats.median_ns / c as f64).to_string());
            row.push(restricted_ops.to_string());
            row.extend(stats_fields(&replay_stats));
            let patch_ns_per_cell = patch_stats.median_ns / c as f64;
            row.push(patch_ns_per_cell.to_string());
            row.push(service_patch_ns_per_cell.to_string());
            row.push(repair_ns_per_cell_per_pair.to_string());
            row.push(recover_base_stats.median_ns.to_string());
            row.extend(stats_fields(&lazy_full_stats));
            row.push(lazy_full_ns_per_cell.to_string());
            row.extend(stats_fields(&lazy_restricted_stats));
            row.push(lazy_restricted_ns_per_cell.to_string());
            row.push(class_cells.len().to_string());
            row.push(theta_time(
                patch_ns_per_cell,
                rewind_full_stats.median_ns / c as f64,
            ));
            row.push(theta_time(
                patch_ns_per_cell,
                rewind_restricted_stats.median_ns / c as f64,
            ));
            row.push(theta_time(patch_ns_per_cell, lazy_full_ns_per_cell));
            spread_rows.push(row);
        }

        // Self-check: at the largest achieved c, the full pipeline
        // reproduces the live database's current value.
        let mut staleness = Staleness::new();
        for t in &growth_transcripts {
            staleness.apply(t, &bounds)?;
        }
        let (query_obj, query_state) = query::<S, _>(&base.params, &base.matrix, index, &mut rng)?;
        let mut ans = server.answer(&query_obj)?.answer;
        rewind_restricted(
            &layout,
            query_obj.as_slice(),
            &staleness,
            ans.as_mut_slice(),
            index,
        )?;
        let v = recover::<S>(&base.params, &base.hint, &query_state, &ans)?;
        let decoded = replay(&v, staleness.record(index), config.plaintext_bits());
        assert_eq!(
            decoded,
            server.db().record(index),
            "{}/{}: spread={spread:?} c={last_c}: rewind+recover+replay mismatch at max c",
            cfg.name,
            S::NAME
        );
        for row in &spread_rows {
            sink.row(row)?;
        }

        println!(
            "t1_staleness_ops {}/{} phase B spread={spread:?}: {} grid points, max c={last_c} (ell={ell})",
            cfg.name,
            S::NAME,
            grid.len(),
        );
    }

    Ok(())
}
