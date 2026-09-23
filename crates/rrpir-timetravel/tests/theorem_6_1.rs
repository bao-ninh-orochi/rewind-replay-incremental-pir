//! Theorem 6.1 (as-of correctness): `TimeTravelClient::finish_as_of(p, a,
//! t)` outputs `DB_t[i]` exactly, for every record and every retained
//! version `t` — checked against a reference model that stores every
//! `DB_t` directly.
//!
//! The workload changes *every* record on *every* round, so the check is
//! non-vacuous: a sign error in the as-of combination (`combine`'s
//! `F[i] - suffix(i,t)`) is invisible whenever `D_t[i] == D_cur[i]` for
//! the pairs actually checked (both sides of the subtraction collapse to
//! the same thing), which is exactly what a sparser, mostly-unchanged
//! workload would hide. Each test below asserts, by construction, that a
//! large fraction of the checked `(record, t)` pairs actually differ
//! from `cur`.

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Frodo, expand_public_matrix};
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{Client, Server, Update};

const NUM_RECORDS: u32 = 6;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 8;
const ROUNDS: u32 = 12;

/// Round `r`'s batch: touches *every* record with a value that depends
/// on `(round, record, cell)` through a bijection mod `2^plaintext_bits`
/// (multiplying by an odd constant, here 13, is invertible mod a power of
/// two), so for a fixed `(record, cell)` all `2^plaintext_bits`-round
/// values are pairwise distinct — a record's value at any version before
/// `cur` is therefore *never* accidentally equal to its value at `cur`,
/// for as many rounds as fit before the modulus wraps back onto itself.
fn dense_batch(
    round: u32,
    num_records: u32,
    record_cells: u32,
    plaintext_bits: u32,
) -> Vec<Update> {
    (0..num_records)
        .map(|record| {
            let value: Vec<u32> = (0..record_cells)
                .map(|cell| {
                    (round.wrapping_mul(37) + record.wrapping_mul(11) + cell)
                        .wrapping_mul(13)
                        .wrapping_add(5)
                        % (1 << plaintext_bits)
                })
                .collect();
            Update {
                index: record,
                value,
            }
        })
        .collect()
}

/// Query every record once, check `finish_as_of` against `oracle` for
/// every version in `tt`'s current reach, and return `(checked,
/// differing)`: the total number of `(record, t)` pairs checked, and how
/// many of them have a value different from `cur`'s — the caller asserts
/// this fraction is large, so the check above is not vacuously satisfied
/// by comparing mostly-unchanged data.
fn check_every_record_and_version(
    tt: &mut TimeTravelClient<Client<Frodo>>,
    server: &Server<Frodo>,
    rng: &mut ChaCha20Rng,
    oracle: &Oracle,
    num_records: u32,
) -> (u32, u32) {
    let cur = tt.inner().version();
    let mut checked = 0u32;
    let mut differing = 0u32;
    for record in 0..num_records {
        let pending = tt.inner_mut().query(record, rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        for t in *tt.reach().start()..=*tt.reach().end() {
            let got = tt.finish_as_of(&pending, &ans, t).unwrap();
            assert_eq!(got, oracle.at(t, record), "record={record} t={t}");
            checked += 1;
            if oracle.at(t, record) != oracle.at(cur, record) {
                differing += 1;
            }
        }
    }
    (checked, differing)
}

fn assert_non_vacuous(checked: u32, differing: u32, threshold: f64, context: &str) {
    assert!(checked > 0, "{context}: nothing was checked at all");
    let fraction = f64::from(differing) / f64::from(checked);
    assert!(
        fraction >= threshold,
        "{context}: only {differing}/{checked} = {fraction:.3} checked pairs differ from cur \
         (need >= {threshold}) -- a sign error in the as-of combination would go undetected \
         on data this static"
    );
}

#[test]
fn theorem_6_1_as_of_correct_for_every_version() {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x1111);
    let (mut server, public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        [11u8; 32],
    );
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let client = Client::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([12u8; 32]);

    for round in 0..ROUNDS {
        let batch = dense_batch(round, NUM_RECORDS, RECORD_CELLS, PLAINTEXT_BITS);
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        tt.apply_transcript(&trans).unwrap();
    }

    let (checked, differing) =
        check_every_record_and_version(&mut tt, &server, &mut rng, &oracle, NUM_RECORDS);
    assert_non_vacuous(
        checked,
        differing,
        0.8,
        "theorem_6_1_as_of_correct_for_every_version",
    );
}

/// The same non-vacuous check, but with the pin moved mid-window — by
/// patch and, separately, by download. Every `(record, t)` pair in the
/// (unpruned, ever-growing) reach `[0, cur]` is checked both before and
/// after the move, so the second pass re-verifies every version from the
/// first pass — now strictly before the new, moved-forward pin — under
/// the new pin (paper §6.3: "for a target t < t̄ ... Replay moves the
/// record backward").
#[test]
fn theorem_6_1_as_of_correct_across_a_moved_pin() {
    for by_download in [false, true] {
        let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x2233);
        let (mut server, public) = common::deploy::<Frodo>(
            NUM_RECORDS,
            RECORD_CELLS,
            32,
            PLAINTEXT_BITS,
            &initial,
            [15u8; 32],
        );
        if by_download {
            let matrix = expand_public_matrix::<Frodo>(&public.params);
            server.enable_hint_service(matrix, public.hint.clone());
        }
        let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
        let client = Client::<Frodo>::new(&public, 0);
        let mut tt = TimeTravelClient::new(client);
        let mut rng = ChaCha20Rng::from_seed([16u8; 32]);

        // First half of the window, before the move.
        for round in 0..(ROUNDS / 2) {
            let batch = dense_batch(round, NUM_RECORDS, RECORD_CELLS, PLAINTEXT_BITS);
            oracle.apply(&batch);
            let trans = server.apply_batch(&batch).unwrap();
            tt.apply_transcript(&trans).unwrap();
        }
        let (checked_before, differing_before) =
            check_every_record_and_version(&mut tt, &server, &mut rng, &oracle, NUM_RECORDS);

        if by_download {
            let (hint, version) = server.current_hint().unwrap();
            let hint = hint.clone();
            tt.inner_mut().move_pin_by_download(hint, version).unwrap();
        } else {
            tt.inner_mut().move_pin_by_patch().unwrap();
        }
        let pin_after_move = tt.inner().pin();

        // Second half, after the move.
        for round in (ROUNDS / 2)..ROUNDS {
            let batch = dense_batch(round, NUM_RECORDS, RECORD_CELLS, PLAINTEXT_BITS);
            oracle.apply(&batch);
            let trans = server.apply_batch(&batch).unwrap();
            tt.apply_transcript(&trans).unwrap();
        }
        assert!(
            *tt.reach().start() < pin_after_move,
            "by_download={by_download}: sanity -- some retained version predates the new pin"
        );
        let (checked_after, differing_after) =
            check_every_record_and_version(&mut tt, &server, &mut rng, &oracle, NUM_RECORDS);

        assert_non_vacuous(
            checked_before + checked_after,
            differing_before + differing_after,
            0.8,
            &format!("theorem_6_1_as_of_correct_across_a_moved_pin(by_download={by_download})"),
        );
    }
}

/// The deployed-`n` gate (S4's rules): the same correctness claim, once
/// at `n = 1566` (Frodo), not just at toy dimensions.
#[test]
fn theorem_6_1_as_of_correct_for_every_version_deployed_n() {
    use rrpir_lwe::{DEFAULT_KAPPA, Database, index_pir_params, setup};

    let num_records = 6u32;
    let record_bits = 24u32;
    let (config, layout) =
        index_pir_params::<Frodo>(1566, num_records, record_bits, DEFAULT_KAPPA).unwrap();
    let pb = config.plaintext_bits();
    let w = layout.record_cells();

    let initial = random_records(num_records * w, pb, 0x2222_3333);
    let db = Database::from_records(layout, &initial, pb).unwrap();
    let built = setup::<Frodo>(config, db, [13u8; 32]).unwrap();
    let (mut server, public) = Server::new(built, 0);
    let mut oracle = Oracle::new(&initial, num_records, w);
    let client = Client::<Frodo>::new(&public, 0);
    let mut tt = TimeTravelClient::new(client);
    let mut rng = ChaCha20Rng::from_seed([14u8; 32]);

    for round in 0..ROUNDS {
        let batch = dense_batch(round, num_records, w, pb);
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        tt.apply_transcript(&trans).unwrap();
    }

    let (checked, differing) =
        check_every_record_and_version(&mut tt, &server, &mut rng, &oracle, num_records);
    assert_non_vacuous(
        checked,
        differing,
        0.8,
        "theorem_6_1_as_of_correct_for_every_version_deployed_n",
    );
}
