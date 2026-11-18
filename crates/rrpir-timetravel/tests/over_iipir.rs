//! Theorem 6.1 over the incremental index PIR (paper §6: "the construction
//! of §4, or the IIPIR of §5 over it"): `TimeTravelClient<rrpir_iipir::IncClient<S>>`
//! decodes `⊥` correctly at every retained version, survives inserts,
//! deletes, and re-inserts into freed slots, and keeps working across a
//! resize (Proposition 5.2) or an append-rows growth (Remark 5.3) inside
//! the window -- through exactly the same `TimeTravelClient` code
//! `tests/theorem_6_1.rs` already exercises against `rrpir-uipir::Client`,
//! never a special case for the incremental construction.
//!
//! Reference model: [`Oracle`] below keeps every version's full
//! `Vec<Option<Vec<u32>>>` (`None` for `⊥`), grown lazily by the same
//! smallest-free-slot rule `IncServer::apply` uses (mirrors
//! `rrpir_iipir`'s own test `Oracle`), plus one snapshot per version (as
//! `rrpir-timetravel`'s own `tests/common::Oracle` does for the plain
//! construction). A slot a later resize/growth makes addressable, but this
//! model has never touched, reads back as `None` at any version -- which is
//! also what the real system computes: no transcript entry can reference a
//! slot that did not exist yet, so the archive index has no history for it
//! before the resize, and the freshly resized/grown deployment's own hint
//! encodes exactly `⊥` there (see `resize_inside_window` below).

mod common;

use common::random_records;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_iipir::{IncClient, IncOp, IncServer, MutationOutcome, ResizeMode, StreamItem};
use rrpir_lwe::{DEFAULT_KAPPA, Frodo, LweConfig, LweScheme, Simple};
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{IndexReader, SetupPublic};

// ---- reference model ----------------------------------------------------

/// Plain-Rust, per-version reference model for an IIPIR deployment (see
/// this file's module docs). Allocates `Insert`s by the same
/// smallest-free-slot rule as `IncServer::apply`.
struct Oracle {
    slots: Vec<Option<Vec<u32>>>,
    snapshots: Vec<Vec<Option<Vec<u32>>>>,
}

impl Oracle {
    fn new(initial: Vec<Option<Vec<u32>>>) -> Self {
        let snapshots = vec![initial.clone()];
        Self {
            slots: initial,
            snapshots,
        }
    }

    fn apply_one(&mut self, op: &IncOp) {
        match op {
            IncOp::Insert { value } => {
                let slot = self
                    .slots
                    .iter()
                    .position(Option::is_none)
                    .unwrap_or(self.slots.len());
                if slot == self.slots.len() {
                    self.slots.push(None);
                }
                self.slots[slot] = Some(value.clone());
            }
            IncOp::InsertAt { slot, value } => {
                while self.slots.len() <= *slot as usize {
                    self.slots.push(None);
                }
                assert!(
                    self.slots[*slot as usize].is_none(),
                    "test bug: InsertAt onto an occupied slot"
                );
                self.slots[*slot as usize] = Some(value.clone());
            }
            IncOp::Update { slot, value } => {
                assert!(
                    self.slots[*slot as usize].is_some(),
                    "test bug: Update on an empty slot"
                );
                self.slots[*slot as usize] = Some(value.clone());
            }
            IncOp::Delete { slot } => {
                assert!(
                    self.slots[*slot as usize].is_some(),
                    "test bug: Delete on an empty slot"
                );
                self.slots[*slot as usize] = None;
            }
        }
    }

    /// Apply a whole batch (one version) and snapshot the result.
    fn apply_batch(&mut self, batch: &[IncOp]) {
        for op in batch {
            self.apply_one(op);
        }
        self.snapshots.push(self.slots.clone());
    }

    /// `slot`'s value as of version `t`: `None` both for a genuinely empty
    /// slot and for one that did not exist in this model yet at `t` (see
    /// this file's module docs for why that matches the real system too).
    fn at(&self, t: u32, slot: u32) -> Option<Vec<u32>> {
        self.snapshots[t as usize]
            .get(slot as usize)
            .cloned()
            .flatten()
    }

    fn live_slots(&self) -> Vec<u32> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.is_some().then_some(i as u32))
            .collect()
    }

    fn version(&self) -> u32 {
        (self.snapshots.len() - 1) as u32
    }
}

// ---- shared helpers -------------------------------------------------------

/// Fold every `StreamItem` one `IncServer::apply` call produced into `tt`,
/// in order: a resize or growth never advances the tracked version (only
/// the batch does), so it goes through
/// `TimeTravelClient::apply_layout_event`; the batch is the one item that
/// does, so it goes through `TimeTravelClient::apply_transcript`, which
/// keeps the archive index in lockstep with it
/// (`rrpir_timetravel::client`'s module docs).
fn apply_outcome<S: LweScheme>(
    tt: &mut TimeTravelClient<IncClient<S>>,
    outcome: &MutationOutcome<S>,
) {
    for item in &outcome.items {
        match item.clone().into_layout_event() {
            Ok(event) => tt.apply_layout_event(&event).unwrap(),
            Err(trans) => tt.apply_transcript(&trans).unwrap(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn deploy_iipir<S: LweScheme>(
    lwe_dim: u32,
    capacity: u32,
    record_cells: u32,
    plaintext_bits: u32,
    initial: &[Option<Vec<u32>>],
    mode: ResizeMode,
    budget: Option<u32>,
    seed: [u8; 32],
) -> (IncServer<S>, SetupPublic<S>) {
    let config = LweConfig::new(lwe_dim, plaintext_bits).unwrap();
    let mut rng = ChaCha20Rng::from_seed(seed);
    IncServer::<S>::setup(
        config,
        capacity,
        record_cells,
        initial,
        mode,
        budget,
        &mut rng,
    )
    .unwrap()
}

/// A fresh, non-all-zero initial slot assignment: `live_count` filled slots
/// via [`common::random_records`], padded with `None` up to `capacity`.
fn initial_records(
    live_count: u32,
    capacity: u32,
    record_cells: u32,
    plaintext_bits: u32,
    seed: u64,
) -> Vec<Option<Vec<u32>>> {
    let flat = random_records(live_count * record_cells, plaintext_bits, seed);
    let mut out: Vec<Option<Vec<u32>>> = flat
        .chunks(record_cells as usize)
        .map(|cells| {
            let mut v = cells.to_vec();
            if v.iter().all(|&c| c == 0) {
                v[0] = 1;
            }
            Some(v)
        })
        .collect();
    out.resize(capacity as usize, None);
    out
}

/// A never-all-zero value for round `round`, keyed by `salt` (a slot index
/// for an update, or a distinct offset for a fresh insert) -- the same
/// bijective-ish formula `theorem_6_1.rs`'s `dense_batch` uses, so a given
/// `(salt, cell)` pair is (almost certainly) never repeated, which is what
/// makes the non-vacuity assertions below meaningful.
fn dense_value(round: u32, salt: u32, record_cells: u32, plaintext_bits: u32) -> Vec<u32> {
    let modulus = 1u32 << plaintext_bits;
    let value: Vec<u32> = (0..record_cells)
        .map(|cell| {
            (round.wrapping_mul(37) + salt.wrapping_mul(11) + cell)
                .wrapping_mul(13)
                .wrapping_add(5)
                % modulus
        })
        .collect();
    if value.iter().all(|&c| c == 0) {
        let mut v = value;
        v[0] = 1;
        v
    } else {
        value
    }
}

#[derive(Default)]
struct Coverage {
    checked: u32,
    differing: u32,
    bottom_then_live: u32,
    live_then_bottom: u32,
}

impl Coverage {
    fn merge(&mut self, other: Coverage) {
        self.checked += other.checked;
        self.differing += other.differing;
        self.bottom_then_live += other.bottom_then_live;
        self.live_then_bottom += other.live_then_bottom;
    }
}

/// Query every slot up to `num_slots` once, check `finish_as_of` against
/// `oracle` for every version in `tt`'s reach, and tally coverage.
fn check_all_slots_and_versions<S: LweScheme>(
    tt: &mut TimeTravelClient<IncClient<S>>,
    server: &IncServer<S>,
    rng: &mut ChaCha20Rng,
    oracle: &Oracle,
    num_slots: u32,
) -> Coverage {
    let cur = tt.inner().version();
    let mut cov = Coverage::default();
    for slot in 0..num_slots {
        let pending = tt.query(slot, rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let at_cur = oracle.at(cur, slot);
        for t in *tt.reach().start()..=*tt.reach().end() {
            let got = tt.finish_as_of(&pending, &ans, t).unwrap();
            let want = oracle.at(t, slot);
            assert_eq!(got, want, "slot={slot} t={t}");
            cov.checked += 1;
            if want != at_cur {
                cov.differing += 1;
            }
            if want.is_none() && at_cur.is_some() {
                cov.bottom_then_live += 1;
            }
            if want.is_some() && at_cur.is_none() {
                cov.live_then_bottom += 1;
            }
        }
    }
    cov
}

fn assert_non_vacuous(cov: &Coverage, threshold: f64, context: &str) {
    assert!(cov.checked > 0, "{context}: nothing was checked at all");
    let fraction = f64::from(cov.differing) / f64::from(cov.checked);
    assert!(
        fraction >= threshold,
        "{context}: only {}/{} = {fraction:.3} checked pairs differ from cur \
         (need >= {threshold}) -- a sign error in the as-of combination would go \
         undetected on data this static",
        cov.differing,
        cov.checked
    );
    assert!(
        cov.bottom_then_live > 0,
        "{context}: no checked (slot, t) pair was bottom at t but live at cur"
    );
    assert!(
        cov.live_then_bottom > 0,
        "{context}: no checked (slot, t) pair was live at t but bottom at cur"
    );
}

// ---- theorem_6_1_over_iipir_every_version --------------------------------

/// Round `round`'s batch, decided from the oracle's *current* state (so
/// every generated op is already valid): dense-update every live slot but
/// one, which every 4th round is deleted instead (once at least 3 slots are
/// live); on a round with no delete, every 3rd round instead brings a fresh
/// record in via an allocating `Insert` -- which may land on a slot an
/// earlier round's delete freed (a re-insert into a freed slot) or on one
/// of the deployment's originally empty slots. Delete and insert never
/// coincide in the same round, so no batch ever targets one slot twice.
fn round_batch(round: u32, oracle: &Oracle, record_cells: u32, plaintext_bits: u32) -> Vec<IncOp> {
    let live = oracle.live_slots();
    let delete_slot =
        (live.len() > 2 && round % 4 == 2).then(|| live[(round as usize / 4) % live.len()]);

    let mut batch: Vec<IncOp> = live
        .iter()
        .filter(|&&slot| Some(slot) != delete_slot)
        .map(|&slot| IncOp::Update {
            slot,
            value: dense_value(round, slot, record_cells, plaintext_bits),
        })
        .collect();
    if let Some(slot) = delete_slot {
        batch.push(IncOp::Delete { slot });
    } else if round.is_multiple_of(3) {
        batch.push(IncOp::Insert {
            value: dense_value(round, 900 + round, record_cells, plaintext_bits),
        });
    }
    batch
}

/// Like [`round_batch`], but for `theorem_6_1_over_iipir_every_version`
/// specifically: on top of the same general churn (delete/allocating-insert
/// cycling among the "free" slots), it *guarantees* both non-vacuity
/// directions the plan requires by reserving two slots for one-shot,
/// never-repeated transitions instead of leaving them to chance --
/// `round_batch`'s generic allocating `Insert` can resurrect *any* freed
/// slot given enough rounds, which made the general mechanism alone
/// flaky about ever leaving one permanently `⊥` by `cur`:
///
/// - slot `0` (originally live) is deleted at `die_round` and never
///   touched again (excluded from every later op, including the generic
///   allocating `Insert`, so it can never be reallocated) -- "live at `t`,
///   bottom at `cur`" for every `t < die_round`.
/// - slot `capacity/2` (originally empty) is `InsertAt`-ed at `born_round`
///   and densely updated every round after -- "bottom at `t`, live at
///   `cur`" for every `t < born_round`.
fn dense_round_batch(
    round: u32,
    die_round: u32,
    born_round: u32,
    oracle: &Oracle,
    capacity: u32,
    record_cells: u32,
    plaintext_bits: u32,
) -> Vec<IncOp> {
    let sacrifice = 0u32;
    let born = capacity / 2;
    let live = oracle.live_slots();

    let churn_candidates: Vec<u32> = live
        .iter()
        .copied()
        .filter(|&s| s != sacrifice && s != born)
        .collect();
    let delete_slot = (round < die_round && round % 4 == 2 && churn_candidates.len() > 1)
        .then(|| churn_candidates[(round as usize / 4) % churn_candidates.len()]);

    let mut batch: Vec<IncOp> = live
        .iter()
        .copied()
        .filter(|&slot| {
            slot != born && Some(slot) != delete_slot && !(slot == sacrifice && round >= die_round)
        })
        .map(|slot| IncOp::Update {
            slot,
            value: dense_value(round, slot, record_cells, plaintext_bits),
        })
        .collect();

    if let Some(slot) = delete_slot {
        batch.push(IncOp::Delete { slot });
    } else if round < die_round && round.is_multiple_of(3) {
        // Only before the sacrifice dies: afterward, an allocating Insert
        // would take slot 0 right back (smallest free), undoing the
        // guarantee above.
        batch.push(IncOp::Insert {
            value: dense_value(round, 900 + round, record_cells, plaintext_bits),
        });
    }
    if round == die_round {
        batch.push(IncOp::Delete { slot: sacrifice });
    }
    if round == born_round {
        batch.push(IncOp::InsertAt {
            slot: born,
            value: dense_value(round, born, record_cells, plaintext_bits),
        });
    } else if round > born_round {
        batch.push(IncOp::Update {
            slot: born,
            value: dense_value(round, born, record_cells, plaintext_bits),
        });
    }
    batch
}

#[allow(clippy::too_many_arguments)]
fn run_theorem_6_1<S: LweScheme>(
    lwe_dim: u32,
    capacity: u32,
    record_cells: u32,
    plaintext_bits: u32,
    rounds: u32,
    budget: Option<u32>,
    scheme_tag: u8,
) -> Coverage {
    let initial = initial_records(
        capacity / 2,
        capacity,
        record_cells,
        plaintext_bits,
        u64::from(scheme_tag) ^ 0xC0FF_EE00,
    );
    let mut oracle = Oracle::new(initial.clone());
    let (mut server, public) = deploy_iipir::<S>(
        lwe_dim,
        capacity,
        record_cells,
        plaintext_bits,
        &initial,
        ResizeMode::Rebuild,
        budget,
        [scheme_tag; 32],
    );
    let client = IncClient::<S>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut apply_rng = ChaCha20Rng::from_seed([scheme_tag ^ 0x5A; 32]);

    // `die_round`/`born_round` couple the two reserved slots' one-shot
    // transitions (`dense_round_batch`'s doc comment above) to the length
    // of this run's own batch schedule, `rounds`, so the guarantee holds
    // regardless of how many rounds a particular caller uses: `die_round`
    // lands around a third of the way through (`.max(1)` keeps it at
    // least round 1, so the sacrifice is live for at least one round
    // before it dies), and `born_round` around two-thirds through
    // (`.max(die_round + 1)` keeps it strictly after `die_round`, so the
    // two one-shot events never collide and there is always a non-empty
    // middle window in which the sacrifice is already bottom and the
    // newborn slot is not yet live). Both callers below (`ROUNDS = 16` and
    // `8`) leave rounds both before `die_round` and after `born_round`, so
    // `check_all_slots_and_versions` observes both non-vacuity directions
    // `assert_non_vacuous` checks for.
    let die_round = (rounds / 3).max(1);
    let born_round = ((2 * rounds) / 3).max(die_round + 1);
    for round in 1..=rounds {
        let batch = dense_round_batch(
            round,
            die_round,
            born_round,
            &oracle,
            capacity,
            record_cells,
            plaintext_bits,
        );
        oracle.apply_batch(&batch);
        let outcome = server.apply(&batch, &mut apply_rng).unwrap();
        apply_outcome(&mut tt, &outcome);
    }
    assert_eq!(
        server.capacity(),
        capacity,
        "this schedule is sized to stay within the initial capacity -- \
         resize/growth mid-window are covered by their own dedicated tests below"
    );

    let mut query_rng = ChaCha20Rng::from_seed([scheme_tag ^ 0xA5; 32]);
    check_all_slots_and_versions(&mut tt, &server, &mut query_rng, &oracle, capacity)
}

#[test]
fn theorem_6_1_over_iipir_every_version() {
    const CAPACITY: u32 = 8;
    const RECORD_CELLS: u32 = 3;
    const PLAINTEXT_BITS: u32 = 8;
    const TOY_LWE_DIM: u32 = 32;
    const ROUNDS: u32 = 16;

    let mut coverage = Coverage::default();
    coverage.merge(run_theorem_6_1::<Frodo>(
        TOY_LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        ROUNDS,
        None,
        81,
    ));
    coverage.merge(run_theorem_6_1::<Simple>(
        TOY_LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        ROUNDS,
        None,
        82,
    ));
    assert_non_vacuous(&coverage, 0.4, "theorem_6_1_over_iipir_every_version");
}

/// The deployed-`n` gate (carried over from the plain construction's own
/// tests, `tests/theorem_6_1.rs`): the same claim once at each scheme's
/// real LWE dimension, not just at toy dimensions,
/// with a real noise budget (`DEFAULT_KAPPA`) checked at every resize this
/// schedule does *not* trigger.
#[test]
fn theorem_6_1_over_iipir_every_version_deployed_n() {
    const CAPACITY: u32 = 8;
    const RECORD_CELLS: u32 = 4;
    const PLAINTEXT_BITS: u32 = 8;
    const ROUNDS: u32 = 8;

    let mut coverage = Coverage::default();
    coverage.merge(run_theorem_6_1::<Frodo>(
        Frodo::DEFAULT_LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        ROUNDS,
        Some(DEFAULT_KAPPA),
        91,
    ));
    coverage.merge(run_theorem_6_1::<Simple>(
        Simple::DEFAULT_LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        ROUNDS,
        Some(DEFAULT_KAPPA),
        92,
    ));
    assert_non_vacuous(
        &coverage,
        0.35,
        "theorem_6_1_over_iipir_every_version_deployed_n",
    );
}

// ---- resize / growth inside the window -----------------------------------

/// A batch that forces a `Rebuild` resize mid-window (Proposition 5.2): the
/// client applies the resulting `Resize` via `apply_layout_event`, then continues;
/// as-of queries for versions before, at, and after the resize all match
/// the reference, and the pin becomes the resize's version (paper §6.3: "a
/// resize is such a scheduled move for every client").
#[test]
fn resize_inside_window() {
    const CAPACITY: u32 = 4;
    const RECORD_CELLS: u32 = 2;
    const PLAINTEXT_BITS: u32 = 8;
    const LWE_DIM: u32 = 32;

    let initial = initial_records(2, CAPACITY, RECORD_CELLS, PLAINTEXT_BITS, 0xABCD);
    let mut oracle = Oracle::new(initial.clone());
    let (mut server, public) = deploy_iipir::<Frodo>(
        LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        None,
        [61u8; 32],
    );
    let client = IncClient::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([62u8; 32]);

    // A couple of ordinary in-capacity rounds first, so "before the resize"
    // is a real window, not just version 0.
    for round in 1..=2 {
        let batch = round_batch(round, &oracle, RECORD_CELLS, PLAINTEXT_BITS);
        oracle.apply_batch(&batch);
        let outcome = server.apply(&batch, &mut rng).unwrap();
        apply_outcome(&mut tt, &outcome);
    }
    let version_before_resize = oracle.version();

    // 3 inserts against this capacity-4 deployment's 2 free slots overflow
    // by 1 (R=5), forcing a resize to capacity 8 (least m: 4*2^1=8>=5).
    let overflow_batch: Vec<IncOp> = (0..3)
        .map(|i| IncOp::Insert {
            value: dense_value(100, 900 + i, RECORD_CELLS, PLAINTEXT_BITS),
        })
        .collect();
    oracle.apply_batch(&overflow_batch);
    let outcome = server.apply(&overflow_batch, &mut rng).unwrap();
    assert!(
        matches!(outcome.items[0], StreamItem::Resize { .. }),
        "3 inserts against 2 free slots must force a resize"
    );
    assert_eq!(outcome.assigned, vec![2, 3, 4]);
    apply_outcome(&mut tt, &outcome);

    assert_eq!(
        tt.inner().pin(),
        Some(version_before_resize),
        "a resize's pin is the version it happened at (paper §6.3)"
    );

    // A couple more rounds after the resize, so "after" is checked at more
    // than one version too.
    for round in 1..=2 {
        let batch = round_batch(100 + round, &oracle, RECORD_CELLS, PLAINTEXT_BITS);
        oracle.apply_batch(&batch);
        let outcome = server.apply(&batch, &mut rng).unwrap();
        apply_outcome(&mut tt, &outcome);
    }

    assert!(
        *tt.reach().start() < version_before_resize && version_before_resize < *tt.reach().end(),
        "sanity: the resize must sit strictly inside the checked window"
    );
    let mut query_rng = ChaCha20Rng::from_seed([63u8; 32]);
    let cov =
        check_all_slots_and_versions(&mut tt, &server, &mut query_rng, &oracle, server.capacity());
    assert!(cov.checked > 0);
}

/// The same mid-window overflow, but in `ResizeMode::AppendRows` (Remark
/// 5.3): the hint is bit-identical across the growth and the pin does not
/// move, and as-of queries before/at/after it still match the reference.
#[test]
fn growth_inside_window() {
    const CAPACITY: u32 = 4;
    const RECORD_CELLS: u32 = 2;
    const PLAINTEXT_BITS: u32 = 8;
    const LWE_DIM: u32 = 32;

    let initial = initial_records(2, CAPACITY, RECORD_CELLS, PLAINTEXT_BITS, 0xBEEF);
    let mut oracle = Oracle::new(initial.clone());
    let (mut server, public) = deploy_iipir::<Frodo>(
        LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::AppendRows { max_rows: 32 },
        None,
        [64u8; 32],
    );
    let client = IncClient::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([65u8; 32]);

    for round in 1..=2 {
        let batch = round_batch(round, &oracle, RECORD_CELLS, PLAINTEXT_BITS);
        oracle.apply_batch(&batch);
        let outcome = server.apply(&batch, &mut rng).unwrap();
        apply_outcome(&mut tt, &outcome);
    }

    let hint_before = tt.inner().inner().hint().as_slice().to_vec();
    let pin_before = tt.inner().pin();
    let version_before_growth = oracle.version();

    let overflow_batch: Vec<IncOp> = (0..3)
        .map(|i| IncOp::Insert {
            value: dense_value(200, 900 + i, RECORD_CELLS, PLAINTEXT_BITS),
        })
        .collect();
    oracle.apply_batch(&overflow_batch);
    let outcome = server.apply(&overflow_batch, &mut rng).unwrap();
    assert!(matches!(outcome.items[0], StreamItem::Grow(_)));
    apply_outcome(&mut tt, &outcome);

    assert_eq!(
        tt.inner().inner().hint().as_slice(),
        hint_before.as_slice(),
        "Remark 5.3: growth must not change the hint"
    );
    assert_eq!(
        tt.inner().pin(),
        pin_before,
        "Remark 5.3: growth must not move the pin"
    );

    for round in 1..=2 {
        let batch = round_batch(200 + round, &oracle, RECORD_CELLS, PLAINTEXT_BITS);
        oracle.apply_batch(&batch);
        let outcome = server.apply(&batch, &mut rng).unwrap();
        apply_outcome(&mut tt, &outcome);
    }

    assert!(
        *tt.reach().start() < version_before_growth && version_before_growth < *tt.reach().end(),
        "sanity: the growth must sit strictly inside the checked window"
    );
    let mut query_rng = ChaCha20Rng::from_seed([66u8; 32]);
    let cov =
        check_all_slots_and_versions(&mut tt, &server, &mut query_rng, &oracle, server.capacity());
    assert!(cov.checked > 0);
}

// ---- ⊥ before/after, and history's bottom intervals ----------------------

/// §6.3: a `delete` is just a public mutation like any other, so its
/// transcript entry carries the old value -- an as-of query strictly before
/// an IIPIR delete still returns it, even though the client decodes `⊥` at
/// and after it (this is a real `⊥`, not an agreed sentinel, unlike the
/// base construction's own `deleted_value_readable_inside_window`).
#[test]
fn deleted_value_readable_before_its_deletion_over_iipir() {
    const CAPACITY: u32 = 4;
    const RECORD_CELLS: u32 = 2;
    const PLAINTEXT_BITS: u32 = 8;
    const LWE_DIM: u32 = 32;

    let initial: Vec<Option<Vec<u32>>> = vec![Some(vec![5, 5]), Some(vec![6, 6]), None, None];
    let mut oracle = Oracle::new(initial.clone());
    let (mut server, public) = deploy_iipir::<Frodo>(
        LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        None,
        [67u8; 32],
    );
    let client = IncClient::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([68u8; 32]);

    for (slot, value) in [(0u32, vec![7u32, 7]), (1, vec![8, 8])] {
        let batch = vec![IncOp::Update { slot, value }];
        oracle.apply_batch(&batch);
        let outcome = server.apply(&batch, &mut rng).unwrap();
        apply_outcome(&mut tt, &outcome);
    }
    let value_before_delete = oracle.at(oracle.version(), 0).unwrap();
    let delete_version = oracle.version();

    let batch = vec![IncOp::Delete { slot: 0 }];
    oracle.apply_batch(&batch);
    let outcome = server.apply(&batch, &mut rng).unwrap();
    apply_outcome(&mut tt, &outcome);

    let pending = tt.query(0, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();

    assert_eq!(
        tt.finish_current(&pending, &ans).unwrap(),
        None,
        "the deleted slot decodes to bottom at cur"
    );
    assert_eq!(
        tt.finish_as_of(&pending, &ans, delete_version).unwrap(),
        Some(value_before_delete),
        "an as-of query from before the delete still returns the old value: no erasure (paper §6.3)"
    );
}

/// The mirror image: a slot that starts `⊥` reads as `⊥` at every version
/// before an `Insert` lands on it, and as the inserted value at and after.
#[test]
fn bottom_before_insert_value_after() {
    const CAPACITY: u32 = 4;
    const RECORD_CELLS: u32 = 2;
    const PLAINTEXT_BITS: u32 = 8;
    const LWE_DIM: u32 = 32;

    let initial: Vec<Option<Vec<u32>>> = vec![Some(vec![1u32, 1]), None, None, None];
    let mut oracle = Oracle::new(initial.clone());
    let (mut server, public) = deploy_iipir::<Frodo>(
        LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        None,
        [69u8; 32],
    );
    let client = IncClient::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([70u8; 32]);

    let batch0 = vec![IncOp::Update {
        slot: 0,
        value: vec![2, 2],
    }];
    oracle.apply_batch(&batch0);
    let outcome0 = server.apply(&batch0, &mut rng).unwrap();
    apply_outcome(&mut tt, &outcome0);
    let still_bottom_version = oracle.version();

    let insert_batch = vec![IncOp::Insert { value: vec![9, 9] }];
    oracle.apply_batch(&insert_batch);
    let outcome1 = server.apply(&insert_batch, &mut rng).unwrap();
    assert_eq!(outcome1.assigned, vec![1], "smallest free slot is 1");
    apply_outcome(&mut tt, &outcome1);

    let pending = tt.query(1, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();

    for t in [0u32, still_bottom_version] {
        assert_eq!(
            tt.finish_as_of(&pending, &ans, t).unwrap(),
            None,
            "slot 1 is bottom before its insert, t={t}"
        );
    }
    assert_eq!(tt.finish_current(&pending, &ans).unwrap(), Some(vec![9, 9]));
}

/// The §6.1 footnote's history, over the IIPIR: `history` reports `None`
/// for the retained versions where the slot was `⊥` (here, between a
/// delete and the re-insert that follows it), not just live values.
#[test]
fn history_over_iipir_includes_bottom_intervals() {
    const CAPACITY: u32 = 4;
    const RECORD_CELLS: u32 = 2;
    const PLAINTEXT_BITS: u32 = 8;
    const LWE_DIM: u32 = 32;

    let initial: Vec<Option<Vec<u32>>> = vec![Some(vec![1u32, 1]), None, None, None];
    let mut oracle = Oracle::new(initial.clone());
    let (mut server, public) = deploy_iipir::<Frodo>(
        LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        None,
        [71u8; 32],
    );
    let client = IncClient::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([72u8; 32]);

    let target = 0u32;
    let steps: [Vec<IncOp>; 4] = [
        vec![IncOp::Update {
            slot: target,
            value: vec![2, 2],
        }],
        vec![IncOp::Delete { slot: target }],
        vec![IncOp::InsertAt {
            slot: target,
            value: vec![3, 3],
        }],
        vec![IncOp::Update {
            slot: target,
            value: vec![4, 4],
        }],
    ];
    for batch in &steps {
        oracle.apply_batch(batch);
        let outcome = server.apply(batch, &mut rng).unwrap();
        apply_outcome(&mut tt, &outcome);
    }

    let pending = tt.query(target, &mut rng).unwrap();
    let ans = server.answer(pending.query()).unwrap();
    let history = tt.history(&pending, &ans).unwrap();

    let floor = *tt.reach().start();
    let mut expected = vec![(floor, oracle.at(floor, target))];
    for v in (floor + 1)..=oracle.version() {
        if oracle.at(v, target) != oracle.at(v - 1, target) {
            expected.push((v, oracle.at(v, target)));
        }
    }
    assert_eq!(history, expected);
    assert!(
        expected.iter().any(|(_, v)| v.is_none()),
        "history must include a bottom interval for the delete-to-reinsert gap"
    );
}

/// Server-side `Rewind` through the IIPIR (`IncServer::track_pin` /
/// `answer_rewound`): `finish_as_of_rewound` / `finish_current_rewound` /
/// `history_rewound` read `⊥` and live values correctly at every version,
/// agreeing with the client-rewind path; the wrong placement is rejected.
#[test]
fn server_rewound_as_of_over_iipir_decodes_bottom_at_every_version() {
    const CAPACITY: u32 = 4;
    const RECORD_CELLS: u32 = 2;
    const PLAINTEXT_BITS: u32 = 8;
    const LWE_DIM: u32 = 32;

    let initial: Vec<Option<Vec<u32>>> = vec![Some(vec![5, 5]), None, Some(vec![6, 6]), None];
    let mut oracle = Oracle::new(initial.clone());
    let (mut server, public) = deploy_iipir::<Frodo>(
        LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        None,
        [91u8; 32],
    );
    let mut tt = TimeTravelClient::new(IncClient::<Frodo>::new(&public, 0));
    server.track_pin(0).unwrap();
    let mut rng = ChaCha20Rng::from_seed([92u8; 32]);

    for batch in [
        vec![IncOp::Delete { slot: 0 }],
        vec![IncOp::Insert { value: vec![9, 9] }], // fills slot 0 again
        vec![IncOp::Update {
            slot: 2,
            value: vec![1, 2],
        }],
    ] {
        oracle.apply_batch(&batch);
        let outcome = server.apply(&batch, &mut rng).unwrap();
        apply_outcome(&mut tt, &outcome);
    }

    for slot in [0u32, 1, 2] {
        let pending = tt.query(slot, &mut rng).unwrap();
        let rewound = server.answer_rewound(pending.query(), 0).unwrap();
        let plain = server.answer(pending.query()).unwrap();
        for t in tt.reach() {
            assert_eq!(
                tt.finish_as_of_rewound(&pending, &rewound, t).unwrap(),
                oracle.at(t, slot),
                "slot={slot} t={t}"
            );
        }
        assert_eq!(
            tt.finish_current_rewound(&pending, &rewound).unwrap(),
            oracle.at(oracle.version(), slot)
        );
        assert_eq!(
            tt.history_rewound(&pending, &rewound).unwrap(),
            tt.history(&pending, &plain).unwrap(),
            "slot={slot}"
        );
        // Wrong placement is a typed error on this reader too.
        assert!(tt.finish_current(&pending, &rewound).is_err());
        assert!(tt.finish_current_rewound(&pending, &plain).is_err());
    }
}
