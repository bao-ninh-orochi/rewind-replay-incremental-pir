//! Theorem 4.4 (correctness): the online phase outputs `DB_k[i]` exactly
//! when the base scheme, with the same randomness, would decode `i`
//! correctly on `DB_0` — so the error is fixed by the pin (which exists
//! before the query) and cannot grow with `k`, `|F|`, or even mutations
//! chosen *after* seeing the query.

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{
    DEFAULT_KAPPA, Database, Frodo, Layout, LweConfig, LweScheme, Simple, answer, index_pir_params,
    query, recover, setup,
};
use rrpir_uipir::{Client, Server, Staleness, TranscriptBounds, Update, rewind};

/// Theorem 4.4 / Lemma 4.1: the client-side rewound answer equals
/// `Answer(qu, D_0)` bit for bit, for the exact same `qu` the server
/// answered at the (mutated) current version — checked directly on the
/// raw `Answer` bytes, not just the decoded record.
#[test]
fn rewound_answer_equals_answer_at_pin_bit_for_bit() {
    fn check<S: LweScheme>(seed: [u8; 32]) {
        let layout = Layout::new(10, 3, 1).unwrap();
        let config = LweConfig::new(48, 8).unwrap();
        let initial = random_records(30, 8, 0xC0FFEE);
        let db0 = Database::from_records(layout, &initial, 8).unwrap();
        let built = setup::<S>(config, db0, seed).unwrap();
        let (mut server, public) = Server::new(built, 0);

        // A handful of batches, so F is nontrivial.
        let mut staleness = Staleness::new();
        let bounds = TranscriptBounds {
            num_records: layout.num_records(),
            record_cells: layout.record_cells(),
            plaintext_bits: 8,
        };
        for (index, value) in [
            (2u32, vec![1u32, 2, 3]),
            (7, vec![200, 201, 202]),
            (2, vec![9, 9, 9]),
        ] {
            let trans = server.apply_batch(&[Update { index, value }]).unwrap();
            staleness.apply(&trans, &bounds).unwrap();
        }

        let matrix = rrpir_lwe::expand_public_matrix::<S>(&public.params);
        let mut rng = ChaCha20Rng::from_seed([9u8; 32]);
        for index in 0..layout.num_records() {
            let (q, _st) = query::<S, _>(&public.params, &matrix, index, &mut rng).unwrap();
            let mut server_ans = server.answer(&q).unwrap();
            rewind(
                &layout,
                q.as_slice(),
                &staleness,
                server_ans.answer.as_mut_slice(),
            )
            .unwrap();

            // Reference: a completely independent Database built fresh
            // from the *original* records, answered with the same qu.
            let reference_db = Database::from_records(layout, &initial, 8).unwrap();
            let reference = answer(&reference_db, &q).unwrap();

            assert_eq!(
                server_ans.answer.as_slice(),
                reference.as_slice(),
                "index={index}: rewound answer must equal Answer(qu, D_0) bit for bit"
            );
        }
    }

    check::<Frodo>([1u8; 32]);
    check::<Simple>([2u8; 32]);
}

/// Theorem 4.4's precise correctness statement: at parameters forced
/// into frequent failure (`pb` pushed past the safe budget), the online
/// phase decodes correctly *exactly* when the base scheme, given the
/// same query randomness, would have decoded correctly on `D_0` — over
/// enough trials that both outcomes actually occur.
#[test]
fn decoding_fails_iff_base_fails_at_pin() {
    let num_records = 20u32;
    let record_cells = 6u32;
    let lwe_dim = 12u32; // deliberately tiny: weak noise budget
    let layout = Layout::new(num_records, record_cells, 1).unwrap();

    // Find the safe `pb` for a generous kappa, then push well past it so
    // decoding fails often instead of (almost) never.
    let safe_pb = index_pir_params::<Frodo>(lwe_dim, num_records, record_cells * 4, DEFAULT_KAPPA)
        .map(|(c, _)| c.plaintext_bits())
        .unwrap_or(4);
    // Empirically, +3 bits over the DEFAULT_KAPPA-safe `pb` at this tiny
    // `lwe_dim` gives a genuine mix of successes and failures (checked
    // below) rather than (almost) always one or the other.
    let pb = (safe_pb + 3).min(rrpir_lwe::MAX_PLAINTEXT_BITS);
    let config = LweConfig::new(lwe_dim, pb).unwrap();

    let initial = random_records(num_records * record_cells, pb, 0xABCD_EF01);
    let db0 = Database::from_records(layout, &initial, pb).unwrap();
    let built = setup::<Frodo>(config, db0, [3u8; 32]).unwrap();
    let (mut server, public) = Server::new(built, 0);

    // One batch, so `cur != pin` and `F` is nonempty.
    let target = 5u32;
    let new_value = vec![1u32, 2, 3, 4, 5, 6];
    let trans = server
        .apply_batch(&[Update {
            index: target,
            value: new_value.clone(),
        }])
        .unwrap();
    let bounds = TranscriptBounds {
        num_records,
        record_cells,
        plaintext_bits: pb,
    };
    let mut staleness = Staleness::new();
    staleness.apply(&trans, &bounds).unwrap();

    let reference_d0 = Database::from_records(layout, &initial, pb).unwrap();
    let d0_target: Vec<u32> = reference_d0.record(target).to_vec();

    let matrix = rrpir_lwe::expand_public_matrix::<Frodo>(&public.params);
    let mut rng = ChaCha20Rng::from_seed([0xAA; 32]);
    let trials = 300;
    let mut successes = 0;
    let mut failures = 0;
    for _ in 0..trials {
        let (q, st) = query::<Frodo, _>(&public.params, &matrix, target, &mut rng).unwrap();

        let base_ans = answer(&reference_d0, &q).unwrap();
        let base_recovered = recover(&public.params, &public.hint, &st, &base_ans).unwrap();
        let base_ok = base_recovered == d0_target;

        let mut server_ans = server.answer(&q).unwrap();
        rewind(
            &layout,
            q.as_slice(),
            &staleness,
            server_ans.answer.as_mut_slice(),
        )
        .unwrap();
        let uipir_recovered_at_pin =
            recover(&public.params, &public.hint, &st, &server_ans.answer).unwrap();
        let uipir_ok = uipir_recovered_at_pin == d0_target;

        assert_eq!(
            base_ok, uipir_ok,
            "decoding must fail in the UIPIR construction exactly when the base scheme fails at the pin"
        );
        if base_ok {
            successes += 1;
        } else {
            failures += 1;
        }
    }
    assert!(
        successes > 0 && failures > 0,
        "test parameters must produce a mix of successes ({successes}) and failures ({failures}) \
         over {trials} trials to be a meaningful check"
    );
}

/// Even mutations computed *from the query itself* (an adversary who has
/// already seen `qu`) cannot change whether decoding succeeds at the
/// pin: `Rewind` is exact for any `F`, so the pre-`Replay` recovered
/// value is identical to a control run with no such mutation at all.
#[test]
fn adversarial_mutations_after_seeing_the_query() {
    let layout = Layout::new(8, 4, 1).unwrap();
    let config = LweConfig::new(64, 8).unwrap();
    let initial = random_records(32, 8, 0x5EED_5EED);
    let target = 3u32;

    // Control: fresh server, same seed, answered before any mutation.
    let db_control = Database::from_records(layout, &initial, 8).unwrap();
    let built_control = setup::<Frodo>(config, db_control, [4u8; 32]).unwrap();
    let (server_control, public) = Server::new(built_control, 0);
    let matrix = rrpir_lwe::expand_public_matrix::<Frodo>(&public.params);
    let mut rng = ChaCha20Rng::from_seed([5u8; 32]);
    let (q_control, st_control) =
        query::<Frodo, _>(&public.params, &matrix, target, &mut rng).unwrap();
    let control_ans = server_control.answer(&q_control).unwrap();
    let control_recovered = recover(
        &public.params,
        &public.hint,
        &st_control,
        &control_ans.answer,
    )
    .unwrap();

    // Adversarial: identical setup and identical query randomness, but
    // the server sees `qu` *first* and only then picks a batch whose
    // values are computed from `qu` itself.
    let db_adv = Database::from_records(layout, &initial, 8).unwrap();
    let built_adv = setup::<Frodo>(config, db_adv, [4u8; 32]).unwrap();
    let (mut server_adv, public_adv) = Server::new(built_adv, 0);
    assert_eq!(
        public_adv.hint.as_slice(),
        public.hint.as_slice(),
        "sanity: same seed, same hint"
    );
    let mut rng_adv = ChaCha20Rng::from_seed([5u8; 32]);
    let (q_adv, st_adv) =
        query::<Frodo, _>(&public_adv.params, &matrix, target, &mut rng_adv).unwrap();
    assert_eq!(
        q_control.as_slice(),
        q_adv.as_slice(),
        "sanity: identical query randomness"
    );

    // The adversary's batch: record `target`'s new value is `qu`'s own
    // first cells, reduced mod p.
    let adversarial_value: Vec<u32> = q_adv.as_slice()[..4].iter().map(|&x| x % 256).collect();
    let trans = server_adv
        .apply_batch(&[Update {
            index: target,
            value: adversarial_value.clone(),
        }])
        .unwrap();
    let bounds = TranscriptBounds {
        num_records: layout.num_records(),
        record_cells: layout.record_cells(),
        plaintext_bits: 8,
    };
    let mut staleness = Staleness::new();
    staleness.apply(&trans, &bounds).unwrap();

    let mut adv_ans = server_adv.answer(&q_adv).unwrap();
    rewind(
        &layout,
        q_adv.as_slice(),
        &staleness,
        adv_ans.answer.as_mut_slice(),
    )
    .unwrap();
    let adv_recovered_at_pin = recover(
        &public_adv.params,
        &public_adv.hint,
        &st_adv,
        &adv_ans.answer,
    )
    .unwrap();

    assert_eq!(
        adv_recovered_at_pin, control_recovered,
        "Rewind is exact for any F: a qu-dependent adversarial mutation cannot change the pre-Replay recovered value"
    );

    let final_value = rrpir_uipir::replay(&adv_recovered_at_pin, staleness.record(target), 8);
    assert_eq!(
        final_value, adversarial_value,
        "Replay must still reflect the current (adversarially chosen) value"
    );
}

/// End-to-end correctness at the deployed LWE dimension, both schemes,
/// small `N̂`: 50 random batches interleaved with queries; every answer
/// equals the current `DB_k[i]`.
#[test]
fn correct_after_many_batches_deployed_n() {
    fn run<S: LweScheme>(lwe_dim: u32, seed: [u8; 32]) {
        let num_records = 16u32;
        let record_bits = 32u32;
        let (config, layout) =
            index_pir_params::<S>(lwe_dim, num_records, record_bits, DEFAULT_KAPPA).unwrap();
        let pb = config.plaintext_bits();
        let w = layout.record_cells();

        let initial = random_records(num_records * w, pb, 0x1234_5678);
        let db = Database::from_records(layout, &initial, pb).unwrap();
        let built = setup::<S>(config, db, seed).unwrap();
        let (mut server, public) = Server::new(built, 0);
        let mut client = Client::<S>::new(&public, 0);
        let mut oracle = Oracle::new(&initial, num_records, w);

        let mut rng = ChaCha20Rng::from_seed([0x77; 32]);
        for round in 0..50u32 {
            // A small random batch (1-2 updates).
            let batch_len = 1 + (round % 2) as usize;
            let batch: Vec<Update> = (0..batch_len)
                .map(|j| {
                    let index = (round * 7 + j as u32) % num_records;
                    let value: Vec<u32> = (0..w)
                        .map(|k| {
                            (round
                                .wrapping_mul(31)
                                .wrapping_add(k)
                                .wrapping_add(j as u32))
                                % (1 << pb)
                        })
                        .collect();
                    Update { index, value }
                })
                .collect();
            oracle.apply(&batch);
            let trans = server.apply_batch(&batch).unwrap();
            client.apply_transcript(&trans).unwrap();

            // Interleave a query on a (possibly just-updated) record.
            let query_index = (round * 3 + 1) % num_records;
            let pending = client.query(query_index, &mut rng).unwrap();
            let ans = server.answer(pending.query()).unwrap();
            let got = client.finish(&pending, &ans).unwrap();
            assert_eq!(
                got,
                oracle.get(query_index),
                "round {round}: query_index={query_index} must equal DB_k[i]"
            );
        }
    }

    run::<Frodo>(Frodo::DEFAULT_LWE_DIM, [6u8; 32]);
    run::<Simple>(Simple::DEFAULT_LWE_DIM, [7u8; 32]);
}
