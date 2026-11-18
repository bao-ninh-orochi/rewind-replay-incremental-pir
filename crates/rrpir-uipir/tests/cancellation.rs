//! The break-even rule across cancellation: the stale-until-settled model.
//!
//! A reviewer's family of sequences: one cell keeps leaving and re-entering
//! `F` (its net change cancels to zero, then it changes again) with a few
//! touches in between. If the rule restarted a cell's count whenever its `F`
//! entry cancelled, such a cell would be rented for ever and never settled,
//! while a schedule that settles it once pays a constant. The rule counts
//! from the cell's first change after its last settle or retirement, through
//! any number of cancellations, and a cell is rented at most `θ − 1` times
//! per count.

mod common;

use common::Oracle;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Database, Layout, LweConfig, Simple, setup};
use rrpir_uipir::{Client, Server, SettleRule, TouchModel, Update};

const PB: u32 = 8;
const W: u32 = 2;
const N_REC: u32 = 18; // Simple: l = 3
const LWE_DIM: u32 = 40;
/// The record whose cell 0 alternates; query it so that its residue class is
/// the one touched in the restricted model.
const REC: u32 = 3;

struct Fixture {
    server: Server<Simple>,
    client: Client<Simple>,
    oracle: Oracle,
    rng: ChaCha20Rng,
}

fn fixture(rule: SettleRule) -> Fixture {
    let initial: Vec<u32> = (0..N_REC * W).map(|i| (i * 11 + 5) % 200).collect();
    let layout = Layout::for_scheme::<Simple>(N_REC, W).unwrap();
    let db = Database::from_records(layout, &initial, PB).unwrap();
    let built = setup::<Simple>(LweConfig::new(LWE_DIM, PB).unwrap(), db, [7; 32]).unwrap();
    let (server, public) = Server::new(built, 0);
    let mut client = Client::<Simple>::new(&public, 0);
    client.set_settle_rule(Some(rule));
    Fixture {
        server,
        client,
        oracle: Oracle::new(&initial, N_REC, W),
        rng: ChaCha20Rng::from_seed([9; 32]),
    }
}

impl Fixture {
    /// Set cell 0 of `REC` to `value` (cell 1 untouched).
    fn set_cell0(&mut self, value: u32) {
        let mut record = self.oracle.get(REC).to_vec();
        record[0] = value;
        let batch = [Update {
            index: REC,
            value: record,
        }];
        self.oracle.apply(&batch);
        let t = self.server.apply_batch(&batch).unwrap();
        self.client.apply_transcript(&t).unwrap();
    }

    /// One query of `REC` through the rule: `(rent, settled)`.
    fn query(&mut self) -> (usize, usize) {
        let mut pending = self.client.query(REC, &mut self.rng).unwrap();
        let ans = self.server.answer(pending.query()).unwrap();
        let done = self.client.finish_counted(&mut pending, &ans).unwrap();
        assert_eq!(done.record, self.oracle.get(REC), "decode");
        (done.counts.rewind_madds, done.counts.settled_cells)
    }
}

/// Drive `rounds` rounds of: the cell enters `F`; `in_f` queries while it is
/// in `F`; it cancels back to zero; `out_f` queries while it is clean.
/// Returns `(total rent, settles)` and checks, at every settle, that the
/// rent paid since the previous one (the count) is at most `θ − 1`.
fn alternate(
    theta: u64,
    touch: TouchModel,
    rounds: usize,
    in_f: usize,
    out_f: usize,
) -> (usize, usize) {
    let mut fx = fixture(SettleRule::new(theta, touch));
    let home = fx.oracle.get(REC)[0];
    // The value the hint holds for the cell (what `F` is measured against).
    let mut baseline = home;
    let (mut total_rent, mut settles, mut rent_this_count) = (0, 0, 0);
    for round in 0..rounds {
        let away = if baseline == home { home + 1 } else { home };
        fx.set_cell0(away); // enters F (or re-enters)
        for _ in 0..in_f {
            let (rent, settled) = fx.query();
            total_rent += rent;
            rent_this_count += rent;
            if settled > 0 {
                baseline = away; // settled: the hint now holds `away`
                settles += settled;
                assert!(
                    rent_this_count < theta as usize,
                    "round {round}: {rent_this_count} rents in one count (theta {theta})"
                );
                rent_this_count = 0;
            }
        }
        if baseline != away {
            fx.set_cell0(baseline); // cancels: F is empty again
        }
        assert!(fx.client.staleness().is_empty());
        for _ in 0..out_f {
            let (rent, settled) = fx.query();
            assert_eq!((rent, settled), (0, 0), "nothing in F: nothing to pay");
        }
    }
    (total_rent, settles)
}

/// Every touch lands while the cell is in `F`: it is rented `θ − 1` times and
/// bought on the `θ`-th, every time, however often it cancels in between.
/// (Restarting on cancellation: rent `rounds`, no settle, ever.)
#[test]
fn a_cell_that_keeps_leaving_f_is_settled_by_its_theta_th_touch() {
    for touch in [TouchModel::Full, TouchModel::Restricted] {
        for theta in [2u64, 3, 4, 7] {
            let rounds = 60;
            let (rent, settles) = alternate(theta, touch, rounds, 1, 0);
            assert_eq!(
                settles,
                rounds / theta as usize,
                "{touch:?} theta {theta}: one settle per theta touches"
            );
            assert_eq!(
                rent,
                settles * (theta as usize - 1) + rounds % theta as usize,
                "{touch:?} theta {theta}: theta - 1 rents per settle"
            );
        }
    }
}

/// Touches also land while the cell is clean (cancelled): the model counts
/// them, so with two touches per round (one in `F`, one clean) an odd `θ`
/// falls due on a touch in `F` within a few rounds and the cell is settled,
/// although it left `F` every round in between. (Restarting on cancellation:
/// never settled.) Rent per count stays below `θ`; the counts are as many as
/// the touches allow, `⌈touches / θ⌉`.
#[test]
fn touches_while_cancelled_count_towards_the_threshold() {
    for touch in [TouchModel::Full, TouchModel::Restricted] {
        for theta in [3u64, 5, 7] {
            let rounds = 60;
            let (rent, settles) = alternate(theta, touch, rounds, 1, 1);
            assert!(settles > 0, "{touch:?} theta {theta}: never settled");
            let counts = (2 * rounds).div_ceil(theta as usize);
            assert!(
                rent <= (theta as usize - 1) * counts,
                "{touch:?} theta {theta}: rent {rent} over {counts} counts"
            );
        }
    }
}
