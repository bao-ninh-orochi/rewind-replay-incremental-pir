//! §8.2 (moving the pin): the break-even rule's stated bounds, the
//! baseline policies' exact schedules, and that a policy's decisions are
//! a pure function of the public staleness stream (never per-record
//! content).

mod common;

use proptest::prelude::*;
use rrpir_lwe::Frodo;
use rrpir_uipir::{
    BeforeEachQuery, BreakEven, Client, Decision, EveryBatch, Periodic, PinPolicy, PolicyEvent,
    PublicStaleness, Update,
};

const NUM_RECORDS: u32 = 20;
const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 8;

proptest! {
    /// §8.2: "The rule never fires before `n` queries while no changed
    /// cell returns to its pinned value" — checked for any non-decreasing
    /// support trace (a proxy for "no cancellation").
    #[test]
    fn break_even_never_fires_before_n_queries_if_no_cell_returns(
        lwe_dim in 2u32..12,
        increments in prop::collection::vec(0usize..5, 1..30),
    ) {
        let n = lwe_dim as usize;
        let mut policy = BreakEven::new();
        let mut support = 1usize; // start with at least one changed cell
        for (query_number, inc) in increments.into_iter().enumerate() {
            support += inc;
            let decision = policy.observe(
                PolicyEvent::AfterQuery,
                PublicStaleness { support, lwe_dim, batches_since_pin: 0 },
            );
            if query_number + 1 < n {
                prop_assert_eq!(decision, Decision::Keep, "fired before n queries at query {}", query_number + 1);
            }
        }
    }

    /// §8.2: "fires after about `2n` when one new cell changes per
    /// query" — exactly `2n-1` queries when `support` grows by one each
    /// time from the very first query.
    #[test]
    fn break_even_fires_after_2n_minus_1_with_one_new_cell_per_query(lwe_dim in 1u32..15) {
        let n = lwe_dim as usize;
        let mut policy = BreakEven::new();
        let mut fired_at: Option<usize> = None;
        for query_number in 1..=(2 * n + 2) {
            let decision = policy.observe(
                PolicyEvent::AfterQuery,
                PublicStaleness { support: query_number, lwe_dim, batches_since_pin: 0 },
            );
            if decision == Decision::MovePin && fired_at.is_none() {
                fired_at = Some(query_number);
            }
        }
        prop_assert_eq!(fired_at, Some(2 * n - 1));
    }

    /// §8.2: "For a single changed cell the rule is 2-competitive":
    /// simulated total cost (rent paid, plus a patch when it fires) is
    /// at most twice the offline optimum `min(Q, n)`.
    #[test]
    fn break_even_is_2_competitive_for_a_single_cell(lwe_dim in 1u32..20, total_queries in 1u32..60) {
        let n = u64::from(lwe_dim);
        let mut policy = BreakEven::new();
        let mut moved = false;
        let mut policy_cost = 0u64;
        for _ in 0..total_queries {
            let support = if moved { 0 } else { 1 };
            let decision = policy.observe(
                PolicyEvent::AfterQuery,
                PublicStaleness { support, lwe_dim, batches_since_pin: 0 },
            );
            policy_cost += support as u64;
            if decision == Decision::MovePin && !moved {
                policy_cost += n * support as u64;
                policy.pin_moved();
                moved = true;
            }
        }
        let optimal = std::cmp::min(u64::from(total_queries), n);
        prop_assert!(
            policy_cost <= 2 * optimal,
            "policy_cost={} optimal={} ratio > 2",
            policy_cost,
            optimal
        );
    }

    /// `Periodic` fires exactly on the public schedule: `MovePin` iff
    /// `batches_since_pin >= period`.
    #[test]
    fn periodic_follows_public_schedule(period in 1u32..15) {
        let mut policy = Periodic::new(period);
        for batches_since_pin in 0..3 * period {
            let decision = policy.observe(
                PolicyEvent::Batch { entries: 1 },
                PublicStaleness { support: 1, lwe_dim: 8, batches_since_pin },
            );
            let want = if batches_since_pin >= period { Decision::MovePin } else { Decision::Keep };
            prop_assert_eq!(decision, want, "batches_since_pin={}", batches_since_pin);
        }
    }

    /// `EveryBatch` moves on every nonempty batch and never on a query
    /// event; `BeforeEachQuery` moves before a query iff stale, and
    /// never on a batch or an after-query event.
    #[test]
    fn every_batch_and_before_each_query_baselines(
        events in prop::collection::vec(
            prop::sample::select(vec![0u8, 1, 2]), // 0=Batch(entries=1), 1=BeforeQuery, 2=AfterQuery
            1..30,
        ),
        support in 0usize..5,
    ) {
        let mut every_batch = EveryBatch;
        let mut before_each = BeforeEachQuery;
        for kind in events {
            let (event, entries) = match kind {
                0 => (PolicyEvent::Batch { entries: 1 }, 1),
                1 => (PolicyEvent::BeforeQuery, 0),
                _ => (PolicyEvent::AfterQuery, 0),
            };
            let s = PublicStaleness { support, lwe_dim: 8, batches_since_pin: 0 };

            let got = every_batch.observe(event, s);
            let want = if matches!(event, PolicyEvent::Batch { .. }) && entries > 0 {
                Decision::MovePin
            } else {
                Decision::Keep
            };
            prop_assert_eq!(got, want, "EveryBatch on {:?}", event);

            let got = before_each.observe(event, s);
            let want = if matches!(event, PolicyEvent::BeforeQuery) && support > 0 {
                Decision::MovePin
            } else {
                Decision::Keep
            };
            prop_assert_eq!(got, want, "BeforeEachQuery on {:?}", event);
        }
    }
}

/// A policy's decisions are a pure function of the public staleness
/// stream: two deployments that touch entirely different records, but
/// produce the same `PublicStaleness` sequence, drive `BreakEven` to
/// exactly the same decisions.
#[test]
fn policies_see_only_public_staleness() {
    fn support_trace(record_order: &[u32], rounds: u32) -> Vec<PublicStaleness> {
        // All-zero initial records: every update below sets cell 0 to a
        // nonzero value, so it is guaranteed (not just likely) to
        // produce exactly one new nonzero entry per round, regardless of
        // which specific record is touched.
        let (mut server, public) = common::deploy::<Frodo>(
            NUM_RECORDS,
            RECORD_CELLS,
            16,
            PLAINTEXT_BITS,
            &vec![0u32; (NUM_RECORDS * RECORD_CELLS) as usize],
            [31u8; 32],
        );
        let mut client = Client::<Frodo>::new(&public, 0);
        let mut trace = Vec::new();
        for r in 0..rounds {
            let index = record_order[r as usize % record_order.len()];
            // A distinct value each round, so the cell never cancels
            // back to zero (support strictly increases by one per round).
            let value = vec![(r + 1) % 256, 0];
            let trans = server.apply_batch(&[Update { index, value }]).unwrap();
            client.apply_transcript(&trans).unwrap();
            trace.push(client.public_staleness());
        }
        trace
    }

    let order_a: Vec<u32> = (0..NUM_RECORDS).collect();
    let order_b: Vec<u32> = (0..NUM_RECORDS).rev().collect();
    let rounds = NUM_RECORDS; // stay within record_order's distinct entries: no repeats, no cancellation

    let trace_a = support_trace(&order_a, rounds);
    let trace_b = support_trace(&order_b, rounds);
    assert_eq!(
        trace_a, trace_b,
        "two entirely different mutation patterns must produce the same PublicStaleness trace here"
    );

    let mut policy_a = BreakEven::new();
    let mut policy_b = BreakEven::new();
    let decisions_a: Vec<Decision> = trace_a
        .iter()
        .map(|&s| policy_a.observe(PolicyEvent::AfterQuery, s))
        .collect();
    let decisions_b: Vec<Decision> = trace_b
        .iter()
        .map(|&s| policy_b.observe(PolicyEvent::AfterQuery, s))
        .collect();
    assert_eq!(
        decisions_a, decisions_b,
        "a policy fed the same PublicStaleness trace must decide identically, regardless of which records actually changed"
    );
}
