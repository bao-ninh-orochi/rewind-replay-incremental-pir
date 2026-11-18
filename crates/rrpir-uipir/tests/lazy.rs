//! The lazy (secret-side) correction, end to end (audit E1):
//! `Client::read_current_lazy` equals `Rewind + Recover + Replay`
//! (`Client::finish`) bit for bit, for FrodoPIR and SimplePIR (`ℓ > 1`),
//! fresh and precomputed queries, with `F = ∅`, with a large `F`, and after
//! partial settles; it spends one multiply-add per stale cell in `cols(i)`
//! (exactly what `rewind_restricted` returns) and refuses a server-rewound
//! answer.

mod common;

use common::{Oracle, random_records};
use proptest::prelude::*;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Frodo, LweScheme, Simple};
use rrpir_uipir::{CellId, Client, Server, UipirError, Update, rewind_restricted};

const PB: u32 = 8;
const W: u32 = 2;
const N: u32 = 18;

fn world<S: LweScheme>(seed: u64) -> (Server<S>, Client<S>, Oracle) {
    let initial = random_records(N * W, PB, seed | 1);
    let (server, public) = common::deploy::<S>(N, W, 40, PB, &initial, [seed as u8; 32]);
    (
        server,
        Client::<S>::new(&public, 0),
        Oracle::new(&initial, N, W),
    )
}

fn churn<S: LweScheme>(
    server: &mut Server<S>,
    client: &mut Client<S>,
    oracle: &mut Oracle,
    rounds: u32,
    seed: u64,
) {
    let mut state = seed | 1;
    for _ in 0..rounds {
        let mut batch = Vec::new();
        for index in 0..N {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            if state.is_multiple_of(3) {
                batch.push(Update {
                    index,
                    value: vec![(state >> 8) as u32 % 256, (state >> 20) as u32 % 256],
                });
            }
        }
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        client.apply_transcript(&trans).unwrap();
    }
}

fn check_all<S: LweScheme>(
    server: &Server<S>,
    client: &mut Client<S>,
    oracle: &Oracle,
    rng: &mut ChaCha20Rng,
    what: &str,
) {
    for index in 0..N {
        for prepared in [false, true] {
            if prepared {
                client.prepare(1, rng);
            }
            let pending = client.query(index, rng).unwrap();
            let ans = server.answer(pending.query()).unwrap();
            let eager = client.finish(&pending, &ans).unwrap();
            let (lazy, ops) = client.read_current_lazy_counted(&pending, &ans).unwrap();
            assert_eq!(lazy, eager, "{what}: record {index} prepared={prepared}");
            assert_eq!(lazy, oracle.get(index), "{what}: record {index}");

            // The count is what the restricted Rewind pays.
            let mut scratch = ans.clone();
            let rewind_ops = rewind_restricted(
                &client.params().layout(),
                pending.query().as_slice(),
                client.staleness(),
                scratch.answer.as_mut_slice(),
                index,
            )
            .unwrap();
            assert_eq!(ops, rewind_ops, "{what}: record {index}");
        }
    }
}

fn scenario<S: LweScheme>(seed: u64) {
    let (mut server, mut client, mut oracle) = world::<S>(seed);
    let mut rng = ChaCha20Rng::from_seed([seed as u8 ^ 9; 32]);

    check_all(&server, &mut client, &oracle, &mut rng, "F = empty");
    assert!(client.staleness().is_empty());

    churn(&mut server, &mut client, &mut oracle, 6, seed);
    assert!(client.staleness().support() > 10, "a large F");
    check_all(&server, &mut client, &oracle, &mut rng, "large F");

    // Settle two thirds of the stale cells, then again after more churn.
    for round in 0..2 {
        let cells: Vec<CellId> = client
            .staleness()
            .to_cell_deltas()
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 3 != 0)
            .map(|(_, d)| CellId {
                record: d.record,
                cell: d.cell,
            })
            .collect();
        client.settle_cells(&cells).unwrap();
        assert_eq!(client.pin(), None);
        check_all(
            &server,
            &mut client,
            &oracle,
            &mut rng,
            "after a partial settle",
        );
        churn(
            &mut server,
            &mut client,
            &mut oracle,
            2 + round,
            seed ^ 0xA5,
        );
        check_all(&server, &mut client, &oracle, &mut rng, "settle then churn");
    }
    client.move_pin_by_patch().unwrap();
    check_all(
        &server,
        &mut client,
        &oracle,
        &mut rng,
        "after a whole settle",
    );
}

#[test]
fn lazy_equals_the_eager_decode_frodo() {
    scenario::<Frodo>(3);
}

#[test]
fn lazy_equals_the_eager_decode_simple_several_records_per_row() {
    scenario::<Simple>(4);
    let (_, client, _) = world::<Simple>(4);
    assert!(client.params().layout().records_per_row() > 1);
}

/// The lazy form needs a plain answer: one the server already rewound has
/// had `qu·F` subtracted, so correcting it again would be wrong.
#[test]
fn lazy_refuses_a_server_rewound_answer() {
    let (mut server, mut client, mut oracle) = world::<Frodo>(8);
    server.track_pin(0).unwrap();
    churn(&mut server, &mut client, &mut oracle, 2, 8);
    let mut rng = ChaCha20Rng::from_seed([1u8; 32]);
    let pending = client.query(3, &mut rng).unwrap();
    let rewound = server.answer_rewound(pending.query(), 0).unwrap();
    assert!(matches!(
        client.read_current_lazy(&pending, &rewound),
        Err(UipirError::RewindPlacementMismatch { .. })
    ));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(10))]

    #[test]
    fn lazy_equals_eager_on_random_histories(
        seed in 1u64..u64::MAX,
        rounds in 0u32..5,
        simple in any::<bool>(),
    ) {
        fn go<S: LweScheme>(seed: u64, rounds: u32) {
            let (mut server, mut client, mut oracle) = world::<S>(seed);
            let mut rng = ChaCha20Rng::from_seed([seed as u8; 32]);
            churn(&mut server, &mut client, &mut oracle, rounds, seed);
            if rounds % 2 == 1 {
                let cells: Vec<CellId> = client
                    .staleness()
                    .to_cell_deltas()
                    .iter()
                    .step_by(2)
                    .map(|d| CellId { record: d.record, cell: d.cell })
                    .collect();
                client.settle_cells(&cells).unwrap();
            }
            check_all(&server, &mut client, &oracle, &mut rng, "proptest");
        }
        if simple { go::<Simple>(seed, rounds) } else { go::<Frodo>(seed, rounds) }
    }
}
