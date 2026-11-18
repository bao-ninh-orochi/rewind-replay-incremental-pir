//! `f1_epoch` -- client work over an epoch vs the number of queries `Q`
//! (Sec. 2.3, Sec. 4.5, Sec. 8.2). Paper config ID `F1`
//! (`docs/paper-numbers.md`).
//!
//! # What this measures
//!
//! One *epoch* of `B = 64` batches of `tau = 256` `k`-cell updates (`k =
//! 8`), with `Q` queries spread evenly over it, under these strategies
//! (column `strategy`, plus `theta` for the per-cell rule):
//!
//! - `patch-every-batch`: prior work as it would really be written -- each
//!   batch's canonical transcript entries go straight to `rrpir_lwe::patch_hint`
//!   on a bare `Hint`, with no `Staleness`, no `Client::apply_transcript`, no
//!   `to_cell_deltas`; a query decodes with plain `recover`. It does not pay
//!   for `F` (audit 6.1), so it is the baseline every ratio divides by.
//! - `patch-every-batch-via-f`: the old variant, the library's `EveryBatch`
//!   policy through `Client` (maintain `F`, then `move_pin_by_patch`), kept
//!   under its own name to show what the detour costs.
//! - `patch-before-query` (`BeforeEachQuery`): deferred patching, through `F`.
//! - `rewind-fixed-pin` (`Never`) and `rewind-break-even` (`BreakEven`): the
//!   whole-state rules.
//! - `per-cell-be` (`theta = n`, and `theta = --theta`, the `theta_time` T1
//!   measures): the per-cell rule `BE(theta)` (N1 R2), run by the library
//!   (`Client::set_settle_rule` + `finish_counted`), touch model `--touch`.
//!
//! Every count (`rewind_ops`, `patch_ops`, `settled_cells`) is read off the
//! library: `finish_counted`'s `FinishCounts` and `move_pin_by_patch`'s return
//! value, never re-derived here. `settled_cells` counts cells folded into the
//! hint by moves and rule settles (the closing move is `close_ops`).
//!
//! `Q` sweeps `{1, 4, 16, 64, 256, 1024}` plus the three points the paper's
//! claims turn on, `n-1`, `2n`, `4n` (`n` = the config's LWE dimension):
//! §2.3/§4.5's "cheaper whenever `Q < n-1`" (in multiply-adds) and §8.2's
//! break-even rule, which "never fires before `n` queries" and "fires after
//! about `2n`" when the support only grows.
//!
//! Three workloads (`uniform` and `hotset` have `C = B*tau*k = 131 072`
//! transcript entries per epoch; `zipf` at most that, since a popular cell
//! collapses to one entry within a batch):
//!
//! - `uniform`: every op picks `k` random cells of a random record
//!   (`staleness_build::k_cells_batch`), so a cell almost never changes
//!   twice and `c ≈ C` -- the "until the pin moves" case of §2.3.
//! - `hotset`: every op picks `k` of the first `16` cells of one of `1024`
//!   fixed hot records (`staleness_build::hot_k_cells_batch`), so at most
//!   `16 384` distinct cells ever change and each changes about 8 times --
//!   §4.5's `c << C` case, and the one where deferred patching pays `n` per
//!   repeat change while Rewind does not.
//! - `zipf`: `tau*k` cells per batch drawn from a Zipf law (exponent 1.0) over
//!   all `N*w` cells (`staleness_build::ZipfCells`, ranks scattered by a
//!   fixed bijection), so a few cells change in nearly every batch and most
//!   change once: the skewed middle between `uniform` and `hotset`.
//!
//! Every strategy ends the epoch with a *closing* pin move (a patch of
//! whatever `F` is left, timed and counted separately as `close_*`), so the
//! `*_with_close_*` columns compare whole epochs -- §4.5's "moving the pin
//! by a patch then adds `nc`" -- while the plain columns compare the epoch
//! "until the pin moves" (§2.3).
//!
//! # Timing discipline
//!
//! Timed, per epoch and summed: `Client::apply_transcript` (maintenance of
//! `F`, every batch, every strategy that keeps `F`), every
//! `Client::move_pin_by_patch` the policy triggers, and
//! `Client::finish_counted` (rule settles, `Rewind`+`Recover`+`Replay`) for
//! every query -- or, for `patch-every-batch`, `patch_hint` per batch and
//! `recover` per query; the closing move separately. Everything else is untimed.
//!
//! `Client::query` and the server's `Answer` are identical for every
//! strategy and every repetition (the batch and query streams come from two
//! fixed-seed RNGs), so they are computed **once** per `(workload, Q)` in an
//! untimed precompute pass, and every timed epoch replays the stored
//! transcripts and `(query, answer, expected record)` triples. Before each
//! timed `finish`, a [`CacheEvictor`] rewrites a 64 MiB buffer (untimed):
//! in a real deployment a client's `finish` runs right after its own
//! `Query`, which streams the whole `ρ×n` public matrix through the cache,
//! so `finish` meets cold caches -- as it did when this bench still ran
//! `Query`/`Answer` inline, only now without paying `Θ(Q·ρ·(n+ω))` of
//! untimed work per epoch.
//!
//! A whole epoch is run `--warmup` times (discarded) then `--reps` times;
//! for `Q > 1024` both are capped (`LARGE_Q_WARMUP`, `LARGE_Q_REPS`), since
//! one epoch there sums thousands of timed calls and its median is already
//! stable. Each row records the `reps`/`warmup` it actually used. Exact op
//! counts are deterministic and read off the last repetition.
//!
//! `client_total_ns = maintain + patch + finish`; `strategy_ns = maintain +
//! patch`; `close_ns` is the closing move alone. Op counts: `maintain_ops`
//! (additions into `F`), `rewind_ops` (restricted-Rewind multiply-adds, the
//! client's real path, from `finish_counted`), `patch_ops` (`n` per patched or
//! settled cell), `settled_cells`, `close_ops`.
//! `ratio_vs_patch_every_batch` divides medians of `client_total_ns`;
//! `op_ratio_vs_patch_every_batch` divides `maintain+rewind+patch` op
//! counts -- the unit the paper's `(Q+1)/n` bound (§2.3) is stated in, so
//! only this column is comparable with `paper_bound_q_plus_1_over_n`.
//!
//! # Self-check
//!
//! Every timed `finish` result is checked against the database's value at
//! that point of the stream (recorded in the precompute pass from the live
//! server), for every strategy, `Q`, and repetition -- aborting on mismatch.
//! Rows are written only after every epoch of a `(workload, Q)` passed.
//!
//! # Expected wall-clock
//!
//! Dominated by the precompute pass (`Σ Q ≈ 12 300` queries per workload at
//! `frodo-16`, `≈ 10 300` at `simple-18`, each one `Query` + `Answer`) and
//! by the per-`finish` eviction (a few ms each). Roughly half an hour per
//! paper config on a server core. `dev-*` configs use a small epoch, a
//! short `Q` list, a small hot set and a small eviction buffer, and finish
//! in seconds.

use clap::Parser;
use rand::RngExt;
use rrpir_bench::cli::CommonArgs;
use rrpir_bench::configs::{PaperConfig, SchemeKind, by_name};
use rrpir_bench::csv::CsvSink;
use rrpir_bench::env::RunMeta;
use rrpir_bench::measure::{CacheEvictor, Stats, measure};
use rrpir_bench::staleness_build::{
    HotSet, Spread, ZipfCells, hot_k_cells_batch, k_cells_batch, zipf_cells_batch,
};
use rrpir_bench::workload::{random_records, seeded_rng};
use rrpir_lwe::{
    Database, Hint, Layout, LweConfig, LweScheme, QueryState, Setup, patch_hint, random_seed,
    recover, setup_parallel,
};
use rrpir_uipir::{
    BeforeEachQuery, BreakEven, Client, Decision, EveryBatch, Never, Pending, PinPolicy,
    PolicyEvent, Server, ServerAnswer, SettleRule, SetupPublic, TouchModel, Transcript,
};
use std::hint::black_box;
use std::time::Instant;

/// Batches per epoch (paper scale).
const NUM_BATCHES: u32 = 64;
/// Operations per batch (paper scale).
const TAU: u32 = 256;
/// Cells changed per operation.
const K_CELLS: u32 = 8;
/// Hot records of the `hotset` workload (paper scale).
const HOT_RECORDS: u32 = 1024;
/// Hot cells per hot record (paper scale).
const HOT_CELLS_PER_RECORD: u32 = 16;
/// Query counts swept per paper config, before the `n`-derived points.
const Q_VALUES_BASE: &[u32] = &[1, 4, 16, 64, 256, 1024];
/// Query counts swept per `dev-*` config (`scripts/smoke.sh`).
const Q_VALUES_DEV: &[u32] = &[1, 4, 16];
/// Above this `Q`, repetitions are capped (module docs).
const LARGE_Q: u32 = 1024;
/// Timed repetitions for `Q > LARGE_Q`.
const LARGE_Q_REPS: u32 = 3;
/// Warm-up repetitions for `Q > LARGE_Q`.
const LARGE_Q_WARMUP: u32 = 1;
/// Eviction buffer for a `dev-*` config (the paper configs use
/// [`CacheEvictor::DEFAULT_BYTES`]).
const DEV_EVICT_BYTES: usize = 1 << 20;

fn is_dev(name: &str) -> bool {
    name.starts_with("dev-")
}

/// The `Q` values for one config: the fixed base list plus `n-1`, `2n`,
/// `4n`, sorted and deduplicated (paper configs only).
fn q_values_for_config(name: &str, n: u32) -> Vec<u32> {
    if is_dev(name) {
        return Q_VALUES_DEV.to_vec();
    }
    let mut qs: Vec<u32> = Q_VALUES_BASE.to_vec();
    qs.extend([n - 1, 2 * n, 4 * n]);
    qs.sort_unstable();
    qs.dedup();
    qs
}

/// The epoch's batch shape and hot-set size. `n` is always the deployed
/// LWE dimension (`--config` only changes the database shape), so a `dev-*`
/// config needs its own, much smaller epoch to stay fast.
#[derive(Clone, Copy, Debug)]
struct EpochShape {
    num_batches: u32,
    tau: u32,
    k_cells: u32,
    hot_records: u32,
    hot_cells_per_record: u32,
}

impl EpochShape {
    fn for_config(name: &str) -> Self {
        if is_dev(name) {
            Self {
                num_batches: 4,
                tau: 8,
                k_cells: 2,
                hot_records: 16,
                hot_cells_per_record: 4,
            }
        } else {
            Self {
                num_batches: NUM_BATCHES,
                tau: TAU,
                k_cells: K_CELLS,
                hot_records: HOT_RECORDS,
                hot_cells_per_record: HOT_CELLS_PER_RECORD,
            }
        }
    }
}

#[derive(Parser)]
#[command(about = "F1: client work over an epoch vs the number of queries Q (Sec. 2.3, 4.5, 8.2).")]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    /// Run only these `Q` values (comma-separated) instead of the config's
    /// default sweep -- for splitting a long run or a targeted probe.
    #[arg(long, value_delimiter = ',')]
    q_values: Option<Vec<u32>>,

    /// Run only these workloads (comma-separated: `uniform`, `hotset`,
    /// `zipf`).
    #[arg(long, value_delimiter = ',')]
    workloads: Option<Vec<String>>,

    /// Second threshold `theta` of the per-cell rule `BE(theta)` (next to
    /// `theta = n`): `ceil(patch_ns_per_cell / rewind_ns_per_cell)`, as T1
    /// records it in `theta_time_restricted` (`scripts/f1-epoch.sh` reads it
    /// from T1's CSV when present). Absent: only `theta = n` runs.
    #[arg(long)]
    theta: Option<u64>,

    /// Which stale cells a query touches under the per-cell rule:
    /// `restricted` (the client's real restricted Rewind; default) or
    /// `full`.
    #[arg(long, default_value = "restricted")]
    touch: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Workload {
    Uniform,
    HotSet,
    Zipf,
}

impl Workload {
    const ALL: [Workload; 3] = [Workload::Uniform, Workload::HotSet, Workload::Zipf];

    fn name(self) -> &'static str {
        match self {
            Workload::Uniform => "uniform",
            Workload::HotSet => "hotset",
            Workload::Zipf => "zipf",
        }
    }

    /// Salt for this workload's two RNG streams, so the two workloads draw
    /// different batches and queries while each stays identical across
    /// every `Q`, strategy, and repetition.
    fn salt(self) -> u64 {
        match self {
            Workload::Uniform => 0x5EED_0001,
            Workload::HotSet => 0x5EED_0002,
            Workload::Zipf => 0x5EED_0003,
        }
    }
}

/// The strategies compared. `EagerDirect` is prior work as it would really
/// be written: the transcript's entries go straight to `patch_hint`, with no
/// `Staleness` and no `to_cell_deltas` (audit 6.1); `EveryBatchViaF` is the
/// old variant, the library's `EveryBatch` policy through `F`, kept under its
/// own name because it is cheap to run and shows what the detour costs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrategyKind {
    Never,
    BreakEven,
    EagerDirect,
    EveryBatchViaF,
    BeforeEachQuery,
    /// The per-cell rule `BE(theta)` (`Client::set_settle_rule`).
    CellBreakEven(u64),
}

impl StrategyKind {
    fn name(self) -> &'static str {
        match self {
            StrategyKind::Never => "rewind-fixed-pin",
            StrategyKind::BreakEven => "rewind-break-even",
            StrategyKind::EagerDirect => "patch-every-batch",
            StrategyKind::EveryBatchViaF => "patch-every-batch-via-f",
            StrategyKind::BeforeEachQuery => "patch-before-query",
            StrategyKind::CellBreakEven(_) => "per-cell-be",
        }
    }

    fn theta(self) -> Option<u64> {
        match self {
            StrategyKind::CellBreakEven(t) => Some(t),
            _ => None,
        }
    }
}

/// The strategy list for a run: the baselines, then `BE(n)` and, if given,
/// `BE(theta_time)` (skipped when equal to `n`).
fn strategies(n: u32, theta_time: Option<u64>) -> Vec<StrategyKind> {
    let mut v = vec![
        StrategyKind::Never,
        StrategyKind::BreakEven,
        StrategyKind::EagerDirect,
        StrategyKind::EveryBatchViaF,
        StrategyKind::BeforeEachQuery,
        StrategyKind::CellBreakEven(u64::from(n)),
    ];
    if let Some(t) = theta_time
        && t != u64::from(n)
    {
        v.push(StrategyKind::CellBreakEven(t));
    }
    v
}

/// The decode material of one precomputed query: a client `Pending` (all
/// strategies that run a `Client`) or the bare LWE `QueryState` (the direct
/// eager patcher, which has no `Client`).
enum Secret {
    Client(Box<Pending>),
    Direct(Box<QueryState>),
}

/// One precomputed query of the stream: which batch it follows, the query
/// and the server's answer to it, and the record's true value at that point.
struct QueryItem {
    batch: usize,
    index: u32,
    secret: Secret,
    answer: ServerAnswer,
    expected: Vec<u32>,
}

/// Everything one `(workload, Q)` epoch replays: the batch transcripts and
/// the query stream, both fixed.
struct EpochStream {
    transcripts: Vec<Transcript>,
    queries: Vec<QueryItem>,
    hot_cells: usize,
}

/// Exact op counts and the timed totals for one whole-epoch run.
#[derive(Clone, Copy, Debug, Default)]
struct EpochResult {
    maintain_ns: f64,
    patch_ns: f64,
    finish_ns: f64,
    close_ns: f64,
    maintain_ops: u64,
    rewind_ops: u64,
    patch_ops: u64,
    close_ops: u64,
    pin_moves: u32,
    /// Cells folded into the hint by moves and rule settles (not the
    /// closing move).
    settled_cells: u64,
}

impl EpochResult {
    fn total_ops(&self) -> u64 {
        self.maintain_ops + self.rewind_ops + self.patch_ops
    }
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

/// The untimed precompute pass: apply the workload's batches to a fresh
/// server and, at each query point, draw the query and compute the server's
/// answer and the record's true value. With `direct`, queries come from
/// `rrpir_lwe::query` (their `QueryState` goes to the direct eager patcher,
/// which has no `Client`); otherwise through a probe `Client`. Both passes
/// draw the same batches, the same query indices and the same expected
/// records (separate RNG streams), only the query randomness differs.
#[allow(clippy::too_many_arguments)]
fn precompute<S: LweScheme>(
    base: &Setup<S>,
    public: &SetupPublic<S>,
    layout: Layout,
    config: LweConfig,
    shape: EpochShape,
    workload: Workload,
    q: u32,
    seed: u64,
    direct: bool,
) -> Result<EpochStream, Box<dyn std::error::Error>> {
    let cloned = Setup {
        params: base.params.clone(),
        matrix: base.matrix.clone(),
        db: base.db.clone(),
        hint: base.hint.clone(),
    };
    let (mut server, _) = Server::new(cloned, 0);
    // The probe client expands the whole public matrix: only build it when
    // this pass draws queries through a client.
    let mut probe = (!direct).then(|| Client::<S>::new_parallel(public, 0));
    let mut rng_batches = seeded_rng(seed ^ workload.salt());
    let mut rng_indices = seeded_rng(seed ^ workload.salt() ^ 0xF1F1_0000_0000_F1F1);
    let mut rng_secrets = seeded_rng(seed ^ workload.salt() ^ 0x5EC2_E75E_C2E7_5EC2);

    let hot = match workload {
        Workload::HotSet => Some(HotSet::draw(
            layout,
            shape.hot_records,
            shape.hot_cells_per_record,
            &mut rng_batches,
        )),
        Workload::Uniform | Workload::Zipf => None,
    };
    let zipf = ZipfCells::new(layout);

    let mut transcripts = Vec::with_capacity(shape.num_batches as usize);
    let mut queries = Vec::with_capacity(q as usize);
    for (b, &num_queries) in queries_per_batch(shape.num_batches, q).iter().enumerate() {
        let batch = match (&hot, workload) {
            (Some(hot), _) => hot_k_cells_batch(
                server.db(),
                config.plaintext_bits(),
                shape.tau,
                shape.k_cells,
                hot,
                &mut rng_batches,
            ),
            (None, Workload::Zipf) => zipf_cells_batch(
                server.db(),
                config.plaintext_bits(),
                shape.tau,
                shape.k_cells,
                &zipf,
                &mut rng_batches,
            ),
            (None, _) => k_cells_batch(
                server.db(),
                layout,
                config.plaintext_bits(),
                shape.tau,
                shape.k_cells,
                Spread::Uniform,
                &mut rng_batches,
            ),
        };
        transcripts.push(server.apply_batch(&batch)?);
        for _ in 0..num_queries {
            let index = rng_indices.random_range(0..layout.num_records());
            let (secret, answer) = if direct {
                let (query, state) =
                    rrpir_lwe::query::<S, _>(&base.params, &base.matrix, index, &mut rng_secrets)?;
                let answer = server.answer(&query)?;
                (Secret::Direct(Box::new(state)), answer)
            } else {
                let pending = probe
                    .as_mut()
                    .expect("a client pass has a probe client")
                    .query(index, &mut rng_secrets)?;
                let answer = server.answer(pending.query())?;
                (Secret::Client(Box::new(pending)), answer)
            };
            let expected = server.db().record(index).to_vec();
            queries.push(QueryItem {
                batch: b,
                index,
                secret,
                answer,
                expected,
            });
        }
    }

    Ok(EpochStream {
        transcripts,
        queries,
        hot_cells: hot.map_or(0, |h| h.cells()),
    })
}

/// Move the pin, timed, folding the cost into `result`.
fn timed_move<S: LweScheme>(
    client: &mut Client<S>,
    policy: &mut impl PinPolicy,
    result: &mut EpochResult,
) -> Result<(), Box<dyn std::error::Error>> {
    let n = u64::from(client.params().config().lwe_dim());
    let t0 = Instant::now();
    let ops = client.move_pin_by_patch()?;
    result.patch_ns += t0.elapsed().as_nanos() as f64;
    result.patch_ops += ops as u64;
    result.settled_cells += ops as u64 / n;
    result.pin_moves += 1;
    policy.pin_moved();
    Ok(())
}

/// One whole timed epoch over a precomputed stream through a `Client`,
/// driven by `policy` (which may never move) and, if `rule` is set, by the
/// per-cell rule inside `Client::finish_counted`, ending with a closing pin
/// move (timed separately). Every count comes from the library:
/// `finish_counted`'s `FinishCounts` (rewind and settle multiply-adds,
/// settled cells) and `move_pin_by_patch`'s return value. Self-checks every
/// decode against the stream's recorded value.
fn run_epoch<S: LweScheme, P: PinPolicy + Default>(
    public: &SetupPublic<S>,
    stream: &mut EpochStream,
    evictor: &mut CacheEvictor,
    rule: Option<SettleRule>,
) -> Result<EpochResult, Box<dyn std::error::Error>> {
    let mut client = Client::<S>::new_parallel(public, 0);
    client.set_settle_rule(rule);
    let mut policy = P::default();
    let mut result = EpochResult::default();
    let mut next_query = 0usize;
    let n = u64::from(client.params().config().lwe_dim());

    for (b, trans) in stream.transcripts.iter().enumerate() {
        let t0 = Instant::now();
        client.apply_transcript(trans)?;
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

        while next_query < stream.queries.len() && stream.queries[next_query].batch == b {
            let item = &mut stream.queries[next_query];
            next_query += 1;

            let before = policy.observe(PolicyEvent::BeforeQuery, client.public_staleness());
            if before == Decision::MovePin {
                timed_move(&mut client, &mut policy, &mut result)?;
            }

            let Secret::Client(pending) = &mut item.secret else {
                return Err("client epoch over a direct stream".into());
            };
            evictor.evict();
            let t0 = Instant::now();
            let finished = client.finish_counted(black_box(pending), black_box(&item.answer))?;
            result.finish_ns += t0.elapsed().as_nanos() as f64;
            assert_eq!(
                finished.record, item.expected,
                "batch={b} index={}: Client::finish_counted mismatch against the recorded database value",
                item.index
            );
            result.rewind_ops += finished.counts.rewind_madds as u64;
            result.patch_ops += finished.counts.settle_madds as u64;
            result.settled_cells += finished.counts.settled_cells as u64;
            debug_assert_eq!(
                finished.counts.settle_madds as u64,
                n * finished.counts.settled_cells as u64
            );

            let after = policy.observe(PolicyEvent::AfterQuery, client.public_staleness());
            if after == Decision::MovePin {
                timed_move(&mut client, &mut policy, &mut result)?;
            }
        }
    }

    // Closing move: every strategy ends the epoch with its pin at the
    // current version, so the `*_with_close_*` columns compare whole epochs.
    if !client.staleness().is_empty() {
        let t0 = Instant::now();
        let ops = client.move_pin_by_patch()?;
        result.close_ns = t0.elapsed().as_nanos() as f64;
        result.close_ops = ops as u64;
    }

    Ok(result)
}

/// One whole timed epoch of prior work written directly: every batch's
/// canonical entries go straight to `patch_hint` on a bare `Hint`, with no
/// `Staleness` (so no maintenance, no `to_cell_deltas`, no sort) and no
/// `Rewind`; a query decodes with plain `recover` against the always-current
/// hint. The hint is current at the end, so there is no closing move.
fn run_epoch_direct<S: LweScheme>(
    base: &Setup<S>,
    stream: &EpochStream,
    evictor: &mut CacheEvictor,
) -> Result<EpochResult, Box<dyn std::error::Error>> {
    let mut hint: Hint = base.hint.clone();
    let n = u64::from(base.params.config().lwe_dim());
    let mut result = EpochResult::default();
    let mut next_query = 0usize;

    for (b, trans) in stream.transcripts.iter().enumerate() {
        if !trans.is_empty() {
            let t0 = Instant::now();
            patch_hint(
                black_box(&base.params),
                black_box(&base.matrix),
                &mut hint,
                black_box(trans.entries()),
            )?;
            result.patch_ns += t0.elapsed().as_nanos() as f64;
            black_box(&hint);
            result.patch_ops += n * trans.len() as u64;
            result.settled_cells += trans.len() as u64;
            result.pin_moves += 1;
        }

        while next_query < stream.queries.len() && stream.queries[next_query].batch == b {
            let item = &stream.queries[next_query];
            next_query += 1;
            let Secret::Direct(state) = &item.secret else {
                return Err("direct epoch over a client stream".into());
            };
            evictor.evict();
            let t0 = Instant::now();
            let decoded = recover::<S>(
                black_box(&base.params),
                black_box(&hint),
                black_box(state),
                black_box(&item.answer.answer),
            )?;
            result.finish_ns += t0.elapsed().as_nanos() as f64;
            assert_eq!(
                decoded, item.expected,
                "batch={b} index={}: direct eager decode mismatch against the recorded database value",
                item.index
            );
        }
    }
    Ok(result)
}

/// Run `warmup+reps` whole epochs of one strategy over one stream.
#[allow(clippy::too_many_arguments)]
fn run_strategy<S: LweScheme>(
    kind: StrategyKind,
    base: &Setup<S>,
    public: &SetupPublic<S>,
    stream: &mut EpochStream,
    evictor: &mut CacheEvictor,
    touch: TouchModel,
    warmup: u32,
    reps: u32,
) -> Result<(Stats, Stats, Stats, EpochResult), Box<dyn std::error::Error>> {
    let mut client_total = Vec::with_capacity(reps as usize);
    let mut strategy = Vec::with_capacity(reps as usize);
    let mut close = Vec::with_capacity(reps as usize);
    let mut last = EpochResult::default();

    for i in 0..(warmup + reps) {
        let result = match kind {
            StrategyKind::Never => run_epoch::<S, Never>(public, stream, evictor, None)?,
            StrategyKind::BreakEven => run_epoch::<S, BreakEven>(public, stream, evictor, None)?,
            StrategyKind::EagerDirect => run_epoch_direct::<S>(base, stream, evictor)?,
            StrategyKind::EveryBatchViaF => {
                run_epoch::<S, EveryBatch>(public, stream, evictor, None)?
            }
            StrategyKind::BeforeEachQuery => {
                run_epoch::<S, BeforeEachQuery>(public, stream, evictor, None)?
            }
            StrategyKind::CellBreakEven(theta) => {
                run_epoch::<S, Never>(public, stream, evictor, Some(SettleRule::new(theta, touch)))?
            }
        };
        if i >= warmup {
            client_total.push(result.maintain_ns + result.patch_ns + result.finish_ns);
            strategy.push(result.maintain_ns + result.patch_ns);
            close.push(result.close_ns);
        }
        last = result;
    }

    Ok((
        Stats::from_samples(&client_total),
        Stats::from_samples(&strategy),
        Stats::from_samples(&close),
        last,
    ))
}

#[rustfmt::skip]
const HEADER: &[&str] = &[
    "bench", "config", "backend", "num_records", "record_bits", "record_cells",
    "plaintext_bits", "lwe_dim", "rows", "cols", "records_per_row", "seed",
    "git_commit", "machine", "build", "reps", "warmup", "num_batches", "tau", "k_cells",
    "workload", "hot_cells", "evict_bytes",
    "strategy", "theta", "q",
    "query_median_ns", "query_mean_ns", "query_min_ns", "query_max_ns", "query_stddev_ns",
    "answer_median_ns", "answer_mean_ns", "answer_min_ns", "answer_max_ns", "answer_stddev_ns",
    "client_total_median_ns", "client_total_mean_ns", "client_total_min_ns",
    "client_total_max_ns", "client_total_stddev_ns",
    "strategy_median_ns", "strategy_mean_ns", "strategy_min_ns", "strategy_max_ns",
    "strategy_stddev_ns",
    "close_median_ns", "close_mean_ns", "close_min_ns", "close_max_ns", "close_stddev_ns",
    "pin_moves", "count_maintain", "count_rewind", "count_patch",
    "maintain_ops", "rewind_ops", "patch_ops", "close_ops", "settled_cells",
    "ratio_vs_patch_every_batch", "ratio_with_close_vs_patch_every_batch",
    "op_ratio_vs_patch_every_batch", "op_ratio_with_close_vs_patch_every_batch",
    "paper_bound_q_plus_1_over_n",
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
    let workloads = match &cli.workloads {
        None => Workload::ALL.to_vec(),
        Some(names) => names
            .iter()
            .map(|name| {
                Workload::ALL
                    .into_iter()
                    .find(|w| w.name() == name)
                    .ok_or_else(|| {
                        format!("unknown workload '{name}' (known: uniform, hotset, zipf)")
                    })
            })
            .collect::<Result<Vec<_>, _>>()?,
    };
    let q_override = cli.q_values.as_deref();
    let touch = rrpir_bench::cell_sim::parse_touch(&cli.touch)
        .ok_or("--touch must be `full` or `restricted`")?;
    let opts = RunOpts {
        theta: cli.theta,
        touch,
    };
    match cfg.scheme {
        SchemeKind::Frodo => run::<rrpir_lwe::Frodo>(cfg, &common, &workloads, q_override, opts),
        SchemeKind::Simple => run::<rrpir_lwe::Simple>(cfg, &common, &workloads, q_override, opts),
    }
}

/// The per-cell rule's options.
#[derive(Clone, Copy)]
struct RunOpts {
    theta: Option<u64>,
    touch: TouchModel,
}

fn run<S: LweScheme>(
    cfg: &PaperConfig,
    common: &CommonArgs,
    workloads: &[Workload],
    q_override: Option<&[u32]>,
    opts: RunOpts,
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
    // `records` is fully copied into `db`; keeping it alive would idle at
    // the database's own size for no further use (S8 finding F-A1).
    drop(records);
    let seed = random_seed(&mut rng);
    // Untimed preamble: never measured by this bench, so the parallel,
    // bit-identical path is exactly the case it exists for.
    let base = setup_parallel::<S>(config, db, seed)?;

    let n = config.lwe_dim();
    let shape = EpochShape::for_config(&common.config);
    let mut evictor = CacheEvictor::new(if is_dev(&common.config) {
        DEV_EVICT_BYTES
    } else {
        CacheEvictor::DEFAULT_BYTES
    });

    // query_ns / answer_ns: identical across every strategy, measured once
    // on a throwaway client/server pair and copied into every row. The
    // probe client's prepared queue is never populated, so every call takes
    // the fresh path -- genuinely repeatable, as `measure` requires.
    let (public, query_stats, answer_stats) = {
        let cloned = Setup {
            params: base.params.clone(),
            matrix: base.matrix.clone(),
            db: base.db.clone(),
            hint: base.hint.clone(),
        };
        let (server, public) = Server::new(cloned, 0);
        let mut client = Client::<S>::new_parallel(&public, 0);
        let mut rng2 = seeded_rng(common.seed ^ 0xF1F1_F1F1_F1F1_F1F1);
        let index = layout.num_records() / 2;
        let query_stats = measure(common.warmup, common.reps, || {
            client
                .query(index, &mut rng2)
                .expect("query at a self-checked config cannot fail")
        });
        let pending = client.query(index, &mut rng2)?;
        let answer_stats = measure(common.warmup, common.reps, || {
            server
                .answer(black_box(pending.query()))
                .expect("answer at a self-checked config cannot fail")
        });
        (public, query_stats, answer_stats)
    };

    let meta = RunMeta::from_env();
    let mut sink = CsvSink::open("f1_epoch", HEADER)?;
    let bound_denominator = f64::from(n);

    let q_values = match q_override {
        Some(qs) => qs.to_vec(),
        None => q_values_for_config(&common.config, n),
    };
    for &workload in workloads {
        for &q in &q_values {
            let (warmup, reps) = if q > LARGE_Q {
                (
                    common.warmup.min(LARGE_Q_WARMUP),
                    common.reps.clamp(1, LARGE_Q_REPS),
                )
            } else {
                (common.warmup, common.reps)
            };

            // Two streams over the same batches and query indices: one with
            // `Client` pendings (every strategy that runs a client), one with
            // bare query states (the direct eager patcher). Built and dropped
            // one after the other so peak memory stays one stream.
            let kinds = strategies(n, opts.theta);
            let mut per_strategy = Vec::with_capacity(kinds.len());
            let mut hot_cells = 0usize;
            for direct in [false, true] {
                let mut stream = precompute::<S>(
                    &base,
                    &public,
                    layout,
                    config,
                    shape,
                    workload,
                    q,
                    common.seed,
                    direct,
                )?;
                hot_cells = stream.hot_cells;
                for &kind in kinds
                    .iter()
                    .filter(|k| (**k == StrategyKind::EagerDirect) == direct)
                {
                    let (client_total, strategy_stats, close_stats, last) = run_strategy::<S>(
                        kind,
                        &base,
                        &public,
                        &mut stream,
                        &mut evictor,
                        opts.touch,
                        warmup,
                        reps,
                    )?;
                    per_strategy.push((kind, client_total, strategy_stats, close_stats, last));
                }
            }
            // Keep the strategy list's own order in the CSV.
            per_strategy.sort_by_key(|(kind, ..)| kinds.iter().position(|k| k == kind));

            let (eb_total, eb_close, eb_last) = per_strategy
                .iter()
                .find(|(kind, ..)| matches!(kind, StrategyKind::EagerDirect))
                .map(|(_, total, _, close, last)| (total.median_ns, close.median_ns, *last))
                .expect("EagerDirect is always among the strategies");
            let eb_ops = eb_last.total_ops() as f64;
            let eb_ops_with_close = (eb_last.total_ops() + eb_last.close_ops) as f64;

            // Every epoch above passed its self-checks; only now write rows.
            for (kind, client_total, strategy_stats, close_stats, last) in &per_strategy {
                let mut row = vec![
                    "f1_epoch".to_string(),
                    cfg.name.to_string(),
                    S::NAME.to_string(),
                    layout.num_records().to_string(),
                    cfg.record_bits.to_string(),
                    layout.record_cells().to_string(),
                    config.plaintext_bits().to_string(),
                    n.to_string(),
                    layout.rows().to_string(),
                    layout.cols().to_string(),
                    layout.records_per_row().to_string(),
                    common.seed.to_string(),
                    meta.git_commit.clone(),
                    meta.machine.clone(),
                    meta.build.clone(),
                    reps.to_string(),
                    warmup.to_string(),
                    shape.num_batches.to_string(),
                    shape.tau.to_string(),
                    shape.k_cells.to_string(),
                    workload.name().to_string(),
                    hot_cells.to_string(),
                    evictor.bytes().to_string(),
                    kind.name().to_string(),
                    kind.theta()
                        .map_or_else(|| "-".to_string(), |t| t.to_string()),
                    q.to_string(),
                ];
                row.extend(stats_fields(&query_stats));
                row.extend(stats_fields(&answer_stats));
                row.extend(stats_fields(client_total));
                row.extend(stats_fields(strategy_stats));
                row.extend(stats_fields(close_stats));
                row.push(last.pin_moves.to_string());
                // count_maintain: every strategy that keeps `F` folds every
                // batch; the direct eager patcher keeps none.
                row.push(
                    if *kind == StrategyKind::EagerDirect {
                        0
                    } else {
                        shape.num_batches
                    }
                    .to_string(),
                );
                row.push(q.to_string()); // count_rewind: one Rewind per query.
                row.push(last.pin_moves.to_string()); // count_patch: one patch per move.
                row.push(last.maintain_ops.to_string());
                row.push(last.rewind_ops.to_string());
                row.push(last.patch_ops.to_string());
                row.push(last.close_ops.to_string());
                row.push(last.settled_cells.to_string());
                row.push((client_total.median_ns / eb_total).to_string());
                row.push(
                    ((client_total.median_ns + close_stats.median_ns) / (eb_total + eb_close))
                        .to_string(),
                );
                row.push((last.total_ops() as f64 / eb_ops).to_string());
                row.push(
                    ((last.total_ops() + last.close_ops) as f64 / eb_ops_with_close).to_string(),
                );
                row.push(((f64::from(q) + 1.0) / bound_denominator).to_string());
                sink.row(&row)?;
            }

            println!(
                "f1_epoch {}/{} workload={} q={q}: {} strategies written (patch-every-batch client_total median = {:.0}ns, reps={reps})",
                cfg.name,
                S::NAME,
                workload.name(),
                per_strategy.len(),
                eb_total,
            );
        }
    }

    Ok(())
}
