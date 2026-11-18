//! `t6_eth` -- the private `eth_getBalance` application (paper §9),
//! measured instead of projected. Paper config ID `T6`
//! (`docs/paper-numbers.md`).
//!
//! # What this measures
//!
//! The CANS 2026 deployment answers `eth_getBalance` at the current block
//! only: a KV-SCF with `(d,z) = (2,4)`, keyed by address, one `SimplePIR`
//! instance per segment. Composed with time travel (§7), each finalized
//! block is one batch and `eth_getBalance(a,t)` becomes the as-of keyword
//! query of `(a,t)`. This bench builds that deployment
//! (`rrpir_keyword::{KeywordServer, KeywordClient}`), replays the
//! deployment's own 959-block mainnet window
//! (`crates/rrpir-bench/data/cans2026-mainnet-window.csv`, provenance in
//! that file's own `PROVENANCE.md`) over synthetic addresses and balances
//! (`rrpir_keyword::workload`), and reports, per block, the transcript
//! entries/bytes this repository produces next to the deployment's own
//! reported `touched_cells`/`delta_bytes` for the same block -- turning
//! §9's "10.8 kB and 433 changed accounts per block" projection into a
//! measurement. The geometry (`f=64`, a 112-bit value: balance 96 bits ‖ a
//! 16-bit integrity checksum) is `rrpir-keyword`'s equivalent-but-simpler
//! route to the deployment's own 32-bit fingerprint plus in-value key tag
//! (`crates/rrpir-keyword/CLAUDE.md`, `docs/keyword.md`); at `pb=8` (the
//! deployment scale resolves to this automatically, never hardcoded here
//! -- see "Scale" below) both give the same 22 cells/slot and the same
//! `2^-64` collision bound.
//!
//! # Balance model
//!
//! The mainnet trace carries per-block operation *counts* only, never
//! real balances or per-account deltas, so every insert/update balance
//! this bench replays comes from
//! `rrpir_keyword::workload::BalanceModel` -- a fresh, roughly-log-uniform
//! balance on insert, and a small, log-uniform-magnitude, signed delta on
//! update (a real balance change is a transfer or a gas fee relative to
//! an account's total, not an unrelated fresh number), calibrated so this
//! bench's own measured entries/bytes per block are the right order of
//! magnitude next to the deployment's own `touched_cells`/`delta_bytes`
//! -- see that type's own module docs for the model and the calibration
//! run. The `balance_model` column of both CSVs records exactly which
//! parameters produced a given row.
//!
//! # Scale
//!
//! The deployment's own store holds `2.05e8` accounts in `2^28` slots (a
//! `76.4%` fill, `2.05e8 / 2^28`), a 23.6 GB store that does not fit a
//! 16 GiB development machine. `--slots` sets this bench's own total slot
//! capacity (`num_buckets * bucket_size`): **2^22 by default**, scaled
//! down from the deployment's `2^28`. `--fill` overrides the initial
//! occupancy fraction (default: the deployment's own measured fill,
//! computed from the two cited figures above, never hand-typed as
//! "0.76"). A `dev-`-prefixed `--config` name (as `scripts/smoke.sh`
//! always passes) selects a much smaller preset instead -- `2^14` slots,
//! the first 32 trace blocks -- exactly as `t5_pin_policy` shrinks its own
//! per-trace query count for a `dev-*` name; explicit `--slots`/`--blocks`
//! always win over either default.
//!
//! **What does and does not depend on the store size.** The per-block
//! transcript entries/bytes and the client's per-block apply cost do not:
//! a block only ever touches the `O(1)` buckets its own ops land in,
//! whatever the store's total size. The as-of keyword query's size and
//! time, and the hint size, do scale with the store (`Θ(Nw)`/`Θ(nω)`) --
//! this bench prints both kinds of number so a reader does not compare a
//! store-size-dependent figure across two different `--slots` runs by
//! mistake.
//!
//! `--config` is accepted, like every bench in this crate, for uniformity
//! with `scripts/smoke.sh` (which calls every declared target the same
//! way) but, exactly as in `t5_pin_policy`, only its resolved scheme and
//! LWE dimension matter here -- this bench's own KV-SCF geometry does not
//! depend on any `PaperConfig`'s `num_records`/`record_bits`.
//!
//! # The initial fill is version `0`, not a batch
//!
//! `KeywordServer::new(config, pairs, rng)` builds a store already
//! populated from `pairs`, with one `Setup` per segment run directly
//! against the filled store -- so the fill is baked into version `0`
//! rather than paid twice (an empty-store `Setup` plus an `O(fill)`
//! incremental replay would be strictly worse and is not what this bench
//! does). The `--blocks` trace rows therefore become versions
//! `1..=blocks`, matching the trace's own "one row = one finalized block =
//! one version" convention (`data/PROVENANCE.md`).
//!
//! # Timing discipline
//!
//! **Per block (single sample, no warm-up/reps).** `server_apply_ns`
//! (`KeywordServer::apply_block` alone) and `client_apply_ns`
//! (`KeywordClient::apply` alone) are each one plain `Instant` sample --
//! generating the block's ops (`WorkloadGenerator::generate_block`) is
//! outside both timers. Every block has a different op mix and a
//! different starting state, so "repeating block *b*" would not repeat
//! the same work the way a fixed synthetic operation does elsewhere in
//! this crate; this mirrors `t1_staleness_ops`'/T4's own single-sample
//! treatment of a non-repeatable, state-advancing operation. One row per
//! replayed block goes to `results/t6_eth_blocks.csv`.
//!
//! **Summary (`--warmup`/`--reps`, `results/t6_eth.csv`).** One keyword
//! query, for the address touched most often by the replayed blocks, is
//! drawn once and reused for every finishing call (query/answer content
//! does not depend on the target version -- the same "one fixed
//! (Pending, Answer) pair" convention `t3_timetravel`'s own plan uses):
//! `query_ns`/`server_answer_ns` (repeated draws/answers of that one
//! query), `finish_as_of_ns` at `t ∈ {k, k−min(100, k/3), floor}`, and
//! `history_ns`.
//! Sizes (`query_bytes`, `answer_bytes`, `hint_bytes`) are computed once
//! via `rrpir_lwe::size`.
//!
//! # Self-checks
//!
//! `KeywordServer`/`KeywordClient` expose no "current value of a key"
//! accessor (unlike `rrpir_uipir::Server`, which `t3_timetravel` reads
//! directly) -- there is nothing server-side to snapshot. This bench
//! instead builds its own reference from the exact ops it generates: a
//! per-address list of `(version, value-or-deleted)` touches, recorded as
//! each block's ops are produced (the fill's own initial values seed this
//! at version `0`). Every `finish_as_of(t)` result for the probed address
//! is checked against this reference's value at `t`
//! (`(version, value).partition_point`, the same step-function idiom
//! `KeywordClient::history` itself uses); every `(t, value)` pair
//! `history()` returns is checked the same way, pointwise, rather than
//! against a matching list of versions -- a bucket-mate key's own change
//! can make the probed key's *bucket* (and hence `history()`'s raw
//! version list) change at a version where the probed key's own value did
//! not, which is correct, not a bug (`docs/keyword.md`). Every block also
//! checks `client.version() == server.version()`. Any mismatch panics.
//! `history_versions >= 2` is asserted as a non-vacuity floor -- with
//! millions of live addresses and a few hundred updates per block chosen
//! uniformly at random, "the address with the most changes" is whatever
//! naturally emerges from this run's own randomness, not an engineered
//! number, and is reported as measured.
//!
//! Also self-checked, in the loop: `KeywordServer::apply_block` never
//! returns `KeywordItem::Rebuild` (the fill plus every block's net
//! inserts stay far under `--slots`' capacity at both scales) -- a
//! rebuild here would silently invalidate the whole per-block comparison,
//! so it is a hard panic, not a warning.
//!
//! # Expected wall-clock
//!
//! `KeywordServer::new` calls plain (never parallel) `rrpir_lwe::setup`
//! once per segment -- no API builds a `KeywordServer` from a pre-built,
//! `setup_parallel`-computed `Setup` (the same situation `t4_incremental`'s
//! own plan records for `IncServer::setup`). This one-time, untimed store
//! build is the dominant cost of a default-scale run (two serial `Setup`s
//! over a `2^22`-slot store) and can take several minutes -- not a hang;
//! this bench prints its own wall-clock for that step. Replaying the
//! trace itself is fast at any scale (each block touches only the `O(1)`
//! buckets its own ops land in); the `dev` preset (`2^14` slots, 32
//! blocks) finishes in well under a second end to end.

use clap::Parser;
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::{PaperConfig, SchemeKind, by_name};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::eth_trace::parse_trace_comparisons;
use rrpir_bench::measure::{Stats, measure};
use rrpir_bench::workload::seeded_rng;
use rrpir_keyword::workload::{WorkloadGenerator, parse_block_counts};
use rrpir_keyword::{
    KeywordAnswer, KeywordClient, KeywordConfig, KeywordItem, KeywordOp, KeywordPending,
    KeywordServer,
};
use rrpir_lwe::size::{answer_byte_size, hint_byte_size, query_byte_size};
use rrpir_lwe::{Frodo, Layout, LweConfig, LweScheme, Simple};
use rrpir_uipir::{TranscriptBounds, encode};
use segmented_cuckoo::Segmented2aryScheme;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Instant;

/// KV-SCF arity `d` (paper §9: the deployment's own `(d,z)=(2,4)`). Fixed,
/// not a CLI flag: this repo's `eth_getBalance` geometry is one specific,
/// paper-cited shape, not a sweep.
const ARITY: u32 = 2;
/// Bucket size `z`.
const BUCKET_SIZE: u32 = 4;
/// Fingerprint width `f` in bits (see the module docs for why this
/// differs from, but is equivalent to, the deployment's own choice).
const FINGERPRINT_BITS: u32 = 64;
/// Value width in bits: balance (96) ‖ checksum (16) --
/// `rrpir_keyword::workload::value::VALUE_BYTES * 8`.
const VALUE_BITS: u32 = 112;
/// Combined correctness/security parameter (Theorem 7.1).
const KAPPA: u32 = 40;
/// Bits per bucket record before packing into plaintext-sized cells --
/// this bench's own analogue of `PaperConfig::record_bits`.
const RECORD_BITS: u32 = BUCKET_SIZE * (FINGERPRINT_BITS + VALUE_BITS);

/// Default total slot capacity (`num_buckets * bucket_size`) at
/// default/paper scale: `2^22`, scaled down from the deployment's `2^28`
/// (module docs: "Scale").
const DEFAULT_SLOTS_PAPER: u32 = 1 << 22;
/// Default total slot capacity for a `dev-*` config (`scripts/smoke.sh`).
const DEFAULT_SLOTS_DEV: u32 = 1 << 14;
/// Default number of trace rows to replay for a `dev-*` config.
const DEFAULT_BLOCKS_DEV: usize = 32;

/// The CANS 2026 deployment's own total slot capacity (paper §9), used
/// only to derive the default fill fraction and as the `scaled_from_slots`
/// CSV column -- never copied as a rounded percentage.
const DEPLOYMENT_SLOTS: f64 = 268_435_456.0; // 2^28
/// The CANS 2026 deployment's own reported account count (paper §9: "a
/// 23.6 GB store of `2.05 * 10^8` accounts").
const DEPLOYMENT_ACCOUNTS: f64 = 2.05e8;
/// Blocks per day (paper §9: "7,200 blocks a day").
const BLOCKS_PER_DAY: f64 = 7200.0;

/// The workspace's canonical trace file, resolved at compile time so this
/// binary finds it regardless of the caller's working directory.
const DEFAULT_TRACE_CSV: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/data/cans2026-mainnet-window.csv"
);

#[derive(Parser)]
#[command(about = "T6: the private eth_getBalance application, measured (Sec. 9).")]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    /// Total KV-SCF slot capacity (`num_buckets * bucket_size`), must be a
    /// multiple of `bucket_size * arity` (8). Default: 2^14 for a `dev-*`
    /// config, else 2^22 (module docs: "Scale").
    #[arg(long)]
    slots: Option<u32>,

    /// How many rows of `--trace` to replay. Default: 32 for a `dev-*`
    /// config, else every row of the trace file.
    #[arg(long)]
    blocks: Option<usize>,

    /// Initial occupancy as a fraction of `--slots`, before any block is
    /// replayed. Default: the CANS 2026 deployment's own measured fill.
    #[arg(long)]
    fill: Option<f64>,

    /// Path to the mainnet trace CSV (`block,inserts,updates,deletes,
    /// ...`). Default: the workspace's canonical
    /// `crates/rrpir-bench/data/cans2026-mainnet-window.csv`.
    #[arg(long)]
    trace: Option<PathBuf>,
}

#[rustfmt::skip]
const COMMON_HEADER: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build", "reps", "warmup",
];

#[rustfmt::skip]
const BLOCKS_HEADER: &[&str] = &[
    "store_slots", "fill_fraction", "balance_model", "mainnet_block", "version",
    "inserts", "updates", "deletes",
    "entries", "codec_bytes", "fixed_width_bytes",
    "touched_cells_cans", "delta_bytes_cans",
    "server_apply_ns", "client_apply_ns",
];

#[rustfmt::skip]
const SUMMARY_HEADER: &[&str] = &[
    "store_slots", "scaled_from_slots", "fill_fraction", "balance_model", "blocks_replayed",
    "mean_entries_per_block", "mean_codec_bytes_per_block", "mean_fixed_width_bytes_per_block",
    "mean_touched_cells_cans_per_block", "mean_delta_bytes_cans_per_block",
    "entries_ratio_vs_cans", "bytes_ratio_vs_cans",
    "mean_server_apply_ns_per_block", "mean_client_apply_ns_per_block",
    "archive_codec_bytes_1day", "archive_codec_bytes_1week", "archive_codec_bytes_30days",
    "archive_fixed_width_bytes_1day", "archive_fixed_width_bytes_1week", "archive_fixed_width_bytes_30days",
    "hint_bytes",
    "query_median_ns", "query_mean_ns", "query_min_ns", "query_max_ns", "query_stddev_ns",
    "server_answer_median_ns", "server_answer_mean_ns", "server_answer_min_ns",
    "server_answer_max_ns", "server_answer_stddev_ns",
    "query_bytes", "answer_bytes",
    "t_k", "finish_as_of_k_median_ns", "finish_as_of_k_mean_ns", "finish_as_of_k_min_ns",
    "finish_as_of_k_max_ns", "finish_as_of_k_stddev_ns",
    "t_k_minus_100", "finish_as_of_k_minus_100_median_ns", "finish_as_of_k_minus_100_mean_ns",
    "finish_as_of_k_minus_100_min_ns", "finish_as_of_k_minus_100_max_ns",
    "finish_as_of_k_minus_100_stddev_ns",
    "t_floor", "finish_as_of_floor_median_ns", "finish_as_of_floor_mean_ns",
    "finish_as_of_floor_min_ns", "finish_as_of_floor_max_ns", "finish_as_of_floor_stddev_ns",
    "history_median_ns", "history_mean_ns", "history_min_ns", "history_max_ns",
    "history_stddev_ns", "history_versions",
];

/// One oracle entry: the version at which the probed address's value
/// became `value` (or `None`, deleted) -- see [`value_at`].
type OracleEntry = (u32, Option<Vec<u8>>);
/// Per-address oracle history, built as this bench generates its own ops
/// (module docs, "Self-checks").
type AddressHistory = HashMap<Vec<u8>, Vec<OracleEntry>>;

fn stats_fields(s: &Stats) -> [String; 5] {
    [
        s.median_ns.to_string(),
        s.mean_ns.to_string(),
        s.min_ns.to_string(),
        s.max_ns.to_string(),
        s.stddev_ns.to_string(),
    ]
}

/// The common 14 columns plus `reps`/`warmup`, shared by every row of both
/// CSVs this bench writes.
fn common_prefix<S: LweScheme>(
    layout: Layout,
    seg_config: LweConfig,
    common: &CommonArgs,
    meta: &RunMeta,
) -> Vec<String> {
    vec![
        "t6_eth".to_string(),
        common.config.clone(),
        S::NAME.to_string(),
        layout.num_records().to_string(),
        RECORD_BITS.to_string(),
        layout.record_cells().to_string(),
        seg_config.plaintext_bits().to_string(),
        seg_config.lwe_dim().to_string(),
        layout.rows().to_string(),
        layout.cols().to_string(),
        layout.records_per_row().to_string(),
        common.seed.to_string(),
        meta.git_commit.clone(),
        meta.machine.clone(),
        meta.build.clone(),
        common.reps.to_string(),
        common.warmup.to_string(),
    ]
}

/// The value in effect at version `t`, per a sorted `(version,
/// value-or-deleted)` oracle this bench built from the ops it generated
/// itself (module docs, "Self-checks"): `None` before the oracle's first
/// entry (the key is not live yet) or once a `Delete` (`value = None`) is
/// the latest entry at or before `t` -- the same step-function idiom
/// `KeywordClient::history` uses internally.
fn value_at(oracle: &[OracleEntry], t: u32) -> Option<Vec<u8>> {
    let idx = oracle.partition_point(|&(v, _)| v <= t);
    if idx == 0 {
        None
    } else {
        oracle[idx - 1].1.clone()
    }
}

/// Self-check `finish_as_of(pending, answer, t)` against `oracle`'s value
/// at `t`, then measure it (warm-up/reps) -- the shared body of the three
/// `t` probes (`k`, `k-100`, `floor`).
#[allow(clippy::too_many_arguments)]
fn probe_finish_as_of<S: LweScheme>(
    client: &KeywordClient<S>,
    pending: &KeywordPending,
    answer: &KeywordAnswer,
    oracle: &[OracleEntry],
    t: u32,
    warmup: u32,
    reps: u32,
) -> Result<Stats, Box<dyn std::error::Error>> {
    let got = client.finish_as_of(pending, answer, t)?;
    let expected = value_at(oracle, t);
    assert_eq!(
        got, expected,
        "t6_eth: finish_as_of mismatch at t={t} for the probed address"
    );
    Ok(measure(warmup, reps, || {
        client
            .finish_as_of(pending, answer, t)
            .expect("checked against the oracle just above")
    }))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let cfg = by_name(&cli.common.config)?;
    match cfg.scheme {
        SchemeKind::Frodo => run::<Frodo>(cfg, &cli),
        SchemeKind::Simple => run::<Simple>(cfg, &cli),
    }
}

fn run<S: LweScheme>(cfg: &PaperConfig, cli: &Cli) -> Result<(), Box<dyn std::error::Error>> {
    let common = &cli.common;
    let is_dev = common.config.starts_with("dev-");

    let (resolved_config, _resolved_layout) = cfg.resolve(common.lwe_dim)?;
    let n = resolved_config.lwe_dim();

    let slots = cli.slots.unwrap_or(if is_dev {
        DEFAULT_SLOTS_DEV
    } else {
        DEFAULT_SLOTS_PAPER
    });
    if !slots.is_multiple_of(BUCKET_SIZE * ARITY) {
        return Err(format!(
            "--slots ({slots}) must be a multiple of bucket_size*arity ({})",
            BUCKET_SIZE * ARITY
        )
        .into());
    }
    let fill_fraction = cli.fill.unwrap_or(DEPLOYMENT_ACCOUNTS / DEPLOYMENT_SLOTS);
    let fill_count = (f64::from(slots) * fill_fraction).round() as usize;

    println!(
        "t6_eth: store scaled to {slots} slots ({fill_count} initial accounts, {:.1}% fill) \
         -- the CANS 2026 deployment's own 2^28 slots do not fit a 16 GiB machine (paper Sec. 9); \
         pass --slots to change.",
        fill_fraction * 100.0
    );
    println!(
        "t6_eth: store-size independent: transcript entries/bytes per block, client apply per \
         block. store-size dependent: query/answer size and time, hint bytes."
    );

    let trace_path = cli
        .trace
        .clone()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_TRACE_CSV));
    println!("t6_eth: loading trace from {}", trace_path.display());
    let csv_text = std::fs::read_to_string(&trace_path)?;
    let block_counts = parse_block_counts(&csv_text)?;
    let comparisons = parse_trace_comparisons(&csv_text)?;
    assert_eq!(
        block_counts.len(),
        comparisons.len(),
        "t6_eth: parse_block_counts and parse_trace_comparisons disagree on row count for {}",
        trace_path.display()
    );
    let available = block_counts.len();
    let blocks_to_replay = cli
        .blocks
        .unwrap_or(if is_dev {
            DEFAULT_BLOCKS_DEV
        } else {
            available
        })
        .min(available);

    let num_buckets = slots / BUCKET_SIZE;
    let config = KeywordConfig {
        num_buckets,
        bucket_size: BUCKET_SIZE,
        fingerprint_bits: FINGERPRINT_BITS,
        value_bits: VALUE_BITS,
        lwe_dim: n,
        kappa: KAPPA,
    };

    let mut rng = seeded_rng(common.seed);
    let mut generator = WorkloadGenerator::new();
    let model = generator.balance_model();
    let balance_model_desc = format!(
        "insert_2^{}-2^{}_delta_2^{}-2^{}",
        model.insert_exp_low, model.insert_exp_high, model.delta_exp_low, model.delta_exp_high
    );
    let seed_ops = generator.seed(fill_count, &mut rng);
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = seed_ops
        .iter()
        .map(|op| match op {
            KeywordOp::Insert { key, value } => (key.clone(), value.clone()),
            _ => unreachable!("WorkloadGenerator::seed only ever mints Insert ops"),
        })
        .collect();

    // The per-address reference for the as-of/history self-checks (module
    // docs, "Self-checks"): seed every fill address's value at version 0
    // before `pairs` is moved into `KeywordServer::new` below.
    let mut history_by_addr: AddressHistory = HashMap::new();
    for (key, value) in &pairs {
        history_by_addr
            .entry(key.clone())
            .or_default()
            .push((0, Some(value.clone())));
    }

    println!(
        "t6_eth: building the store ({num_buckets} buckets / {ARITY} segments) -- a one-time, \
         untimed, serial Setup per segment (no parallel path exists at the keyword layer); this \
         typically takes several minutes at the default scaled store, please be patient."
    );
    let build_t0 = Instant::now();
    let (mut server, public) =
        KeywordServer::<Segmented2aryScheme, S>::new(config, pairs, &mut rng)?;
    println!(
        "t6_eth: store built in {:.1}s",
        build_t0.elapsed().as_secs_f64()
    );
    let mut client = KeywordClient::<S>::new(&public);

    let layout = public.segments[0].params.layout();
    let seg_config = public.segments[0].params.config();
    let bounds = TranscriptBounds {
        num_records: layout.num_records(),
        record_cells: layout.record_cells(),
        plaintext_bits: seg_config.plaintext_bits(),
    };

    let meta = RunMeta::from_env();
    let mut blocks_sink = CsvSink::open("t6_eth_blocks", &[COMMON_HEADER, BLOCKS_HEADER].concat())?;
    let mut summary_sink = CsvSink::open("t6_eth", &[COMMON_HEADER, SUMMARY_HEADER].concat())?;

    let mut touch_count: BTreeMap<Vec<u8>, u32> = BTreeMap::new();
    let mut sum_entries: u64 = 0;
    let mut sum_codec_bytes: u64 = 0;
    let mut sum_fixed_width_bits: u64 = 0;
    let mut sum_touched_cells_cans: u64 = 0;
    let mut sum_delta_bytes_cans: u64 = 0;
    let mut sum_server_apply_ns: f64 = 0.0;
    let mut sum_client_apply_ns: f64 = 0.0;

    for (i, (counts, cmp)) in block_counts
        .iter()
        .zip(comparisons.iter())
        .take(blocks_to_replay)
        .enumerate()
    {
        // Untimed: generating this block's ops (module docs, "Timing
        // discipline").
        let ops = generator.generate_block(*counts, &mut rng);

        let t0 = Instant::now();
        let item = server.apply_block(std::hint::black_box(&ops), &mut rng)?;
        let server_apply_ns = t0.elapsed().as_nanos() as f64;
        let item = std::hint::black_box(item);

        let KeywordItem::Block {
            version,
            transcripts,
        } = &item
        else {
            panic!(
                "t6_eth: unexpected filter rebuild at block {i} -- the fill+trace population \
                 should never reach the configured slot capacity (see the module docs)"
            );
        };
        let version = *version;

        // Untimed: oracle bookkeeping and item-derived byte/entry counts.
        for op in &ops {
            let key = op.key().to_vec();
            *touch_count.entry(key.clone()).or_insert(0) += 1;
            let value_entry = match op {
                KeywordOp::Insert { value, .. } | KeywordOp::Update { value, .. } => {
                    Some(value.clone())
                }
                KeywordOp::Delete { .. } => None,
            };
            history_by_addr
                .entry(key)
                .or_default()
                .push((version, value_entry));
        }
        let entries: usize = transcripts.iter().map(|t| t.len()).sum();
        let codec_bytes: usize = transcripts.iter().map(|t| encode(t).len()).sum();
        let fixed_width_bits: u64 = transcripts
            .iter()
            .map(|t| t.fixed_width_bits(&bounds))
            .sum();

        let t1 = Instant::now();
        client.apply(std::hint::black_box(&item))?;
        let client_apply_ns = t1.elapsed().as_nanos() as f64;

        assert_eq!(
            client.version(),
            version,
            "t6_eth: client/server version mismatch after block {i}"
        );

        sum_entries += entries as u64;
        sum_codec_bytes += codec_bytes as u64;
        sum_fixed_width_bits += fixed_width_bits;
        sum_touched_cells_cans += u64::from(cmp.touched_cells);
        sum_delta_bytes_cans += u64::from(cmp.delta_bytes);
        sum_server_apply_ns += server_apply_ns;
        sum_client_apply_ns += client_apply_ns;

        let mut row = common_prefix::<S>(layout, seg_config, common, &meta);
        row.push(slots.to_string());
        row.push(fill_fraction.to_string());
        row.push(balance_model_desc.clone());
        row.push(cmp.block.to_string());
        row.push(version.to_string());
        row.push(counts.inserts.to_string());
        row.push(counts.updates.to_string());
        row.push(counts.deletes.to_string());
        row.push(entries.to_string());
        row.push(codec_bytes.to_string());
        row.push(fixed_width_bits.div_ceil(8).to_string());
        row.push(cmp.touched_cells.to_string());
        row.push(cmp.delta_bytes.to_string());
        row.push(server_apply_ns.to_string());
        row.push(client_apply_ns.to_string());
        blocks_sink.row(&row)?;

        if (i + 1) % 200 == 0 || i + 1 == blocks_to_replay {
            println!(
                "t6_eth: replayed {}/{blocks_to_replay} blocks (version {version})",
                i + 1
            );
        }
    }

    let k = server.version();
    assert_eq!(
        k, blocks_to_replay as u32,
        "t6_eth: version drift after replay"
    );

    // Ties -> lexicographically smallest key: BTreeMap iterates addresses
    // in ascending order and `best` is only replaced on a strict `>`.
    let mut busiest: Option<(Vec<u8>, u32)> = None;
    for (addr, &count) in &touch_count {
        if busiest
            .as_ref()
            .is_none_or(|(_, best_count)| count > *best_count)
        {
            busiest = Some((addr.clone(), count));
        }
    }
    let (busiest_addr, busiest_touches) =
        busiest.expect("at least one op was generated over a nonempty replayed window");
    println!("t6_eth: probing address {busiest_addr:02x?} ({busiest_touches} touches)");

    let mut oracle = history_by_addr.remove(&busiest_addr).unwrap_or_default();
    oracle.sort_by_key(|(v, _)| *v);

    let t_k = k;
    // At paper scale (k in the hundreds/thousands) k/3 always
    // exceeds 100, so this is exactly k-100, unchanged. At the dev preset's
    // small default window (k=32 blocks) a literal k-100 would floor to 0
    // and collide with t_floor (also 0, since this bench never prunes
    // retention) -- three probes reporting the same number either means
    // the middle probe cost the same as the floor, or that the collision
    // hid it. Shrinking the offset to at most a third of the window keeps
    // the three probes distinct whenever the window has room for them.
    let t_k_minus_100 = k.saturating_sub(100.min(k / 3));
    let t_floor = *client.reach().start();

    let warmup = common.warmup;
    let reps = common.reps;
    let mut probe_rng = seeded_rng(common.seed ^ 0x7E37_0000_ADD5_5EED);
    let pending = client.query(&busiest_addr, &mut probe_rng)?;
    let query_msg = pending.to_query();
    let answer = server.answer(&query_msg)?;

    let query_bytes: usize = query_msg.queries.iter().map(query_byte_size).sum();
    let answer_bytes: usize = answer
        .answers
        .iter()
        .map(|sa| answer_byte_size(&sa.answer))
        .sum();
    let hint_bytes: usize = public
        .segments
        .iter()
        .map(|sp| hint_byte_size(&sp.hint))
        .sum();

    let query_stats = measure(warmup, reps, || {
        client
            .query(&busiest_addr, &mut probe_rng)
            .expect("query at a self-checked config cannot fail")
    });
    let server_answer_stats = measure(warmup, reps, || {
        server
            .answer(std::hint::black_box(&query_msg))
            .expect("answer at a self-checked config cannot fail")
    });

    let finish_as_of_k_stats =
        probe_finish_as_of(&client, &pending, &answer, &oracle, t_k, warmup, reps)?;
    let finish_as_of_k_minus_100_stats = probe_finish_as_of(
        &client,
        &pending,
        &answer,
        &oracle,
        t_k_minus_100,
        warmup,
        reps,
    )?;
    let finish_as_of_floor_stats =
        probe_finish_as_of(&client, &pending, &answer, &oracle, t_floor, warmup, reps)?;

    let history = client.history(&pending, &answer)?;
    for &(t, ref value) in &history {
        let expected = value_at(&oracle, t);
        assert_eq!(
            *value, expected,
            "t6_eth: history mismatch at version {t} for the probed address"
        );
    }
    assert!(
        history.len() >= 2,
        "t6_eth: probed address's history has only {} entry/entries -- expected at least the \
         initial fill value plus one later change",
        history.len()
    );
    let history_versions = history.len();
    let history_stats = measure(warmup, reps, || {
        client
            .history(&pending, &answer)
            .expect("checked against the oracle just above")
    });

    let n_blocks = blocks_to_replay as f64;
    let mean_entries = sum_entries as f64 / n_blocks;
    let mean_codec_bytes = sum_codec_bytes as f64 / n_blocks;
    let mean_fixed_width_bytes = (sum_fixed_width_bits as f64 / 8.0) / n_blocks;
    let mean_touched_cells_cans = sum_touched_cells_cans as f64 / n_blocks;
    let mean_delta_bytes_cans = sum_delta_bytes_cans as f64 / n_blocks;
    let entries_ratio = mean_entries / mean_touched_cells_cans.max(f64::MIN_POSITIVE);
    let bytes_ratio = mean_codec_bytes / mean_delta_bytes_cans.max(f64::MIN_POSITIVE);
    let mean_server_apply_ns = sum_server_apply_ns / n_blocks;
    let mean_client_apply_ns = sum_client_apply_ns / n_blocks;
    let archive = |per_block: f64, days: f64| per_block * BLOCKS_PER_DAY * days;

    let mut row = common_prefix::<S>(layout, seg_config, common, &meta);
    row.push(slots.to_string());
    row.push((DEPLOYMENT_SLOTS as u64).to_string());
    row.push(fill_fraction.to_string());
    row.push(balance_model_desc.clone());
    row.push(blocks_to_replay.to_string());
    row.push(mean_entries.to_string());
    row.push(mean_codec_bytes.to_string());
    row.push(mean_fixed_width_bytes.to_string());
    row.push(mean_touched_cells_cans.to_string());
    row.push(mean_delta_bytes_cans.to_string());
    row.push(entries_ratio.to_string());
    row.push(bytes_ratio.to_string());
    row.push(mean_server_apply_ns.to_string());
    row.push(mean_client_apply_ns.to_string());
    row.push(archive(mean_codec_bytes, 1.0).to_string());
    row.push(archive(mean_codec_bytes, 7.0).to_string());
    row.push(archive(mean_codec_bytes, 30.0).to_string());
    row.push(archive(mean_fixed_width_bytes, 1.0).to_string());
    row.push(archive(mean_fixed_width_bytes, 7.0).to_string());
    row.push(archive(mean_fixed_width_bytes, 30.0).to_string());
    row.push(hint_bytes.to_string());
    row.extend(stats_fields(&query_stats));
    row.extend(stats_fields(&server_answer_stats));
    row.push(query_bytes.to_string());
    row.push(answer_bytes.to_string());
    row.push(t_k.to_string());
    row.extend(stats_fields(&finish_as_of_k_stats));
    row.push(t_k_minus_100.to_string());
    row.extend(stats_fields(&finish_as_of_k_minus_100_stats));
    row.push(t_floor.to_string());
    row.extend(stats_fields(&finish_as_of_floor_stats));
    row.extend(stats_fields(&history_stats));
    row.push(history_versions.to_string());
    summary_sink.row(&row)?;

    println!(
        "t6_eth {}/{}: {blocks_to_replay} blocks replayed -- mean entries/block={mean_entries:.1} \
         (CANS {mean_touched_cells_cans:.1}, ratio {entries_ratio:.3}), mean codec bytes/block=\
         {mean_codec_bytes:.1} (CANS {mean_delta_bytes_cans:.1}, ratio {bytes_ratio:.3}); \
         query_bytes={query_bytes}, answer_bytes={answer_bytes}, hint_bytes={hint_bytes}, \
         history_versions={history_versions}",
        common.config,
        S::NAME,
    );

    Ok(())
}
