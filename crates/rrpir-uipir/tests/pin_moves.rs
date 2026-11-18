//! §8.2 (moving the pin): patching locally reproduces a fresh `Setup` on
//! the current database bit for bit; downloading a fresh hint decodes;
//! precomputed query pairs survive `Rewind` untouched and are repaired
//! (not invalidated) by a patch move; queries keep working after every
//! kind of move, including a row-capacity growth; and a precomputed pair
//! already issued as a `Pending` when the pin moves is rejected rather
//! than silently decoding garbage, while a fresh (non-precomputed)
//! `Pending` is unaffected either way.

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, expand_public_matrix, setup};
use rrpir_uipir::{Client, Server, UipirError, Update};

const NUM_RECORDS: u32 = 8;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 8;
const LWE_DIM: u32 = 48;
const SEED: [u8; 32] = [0x3A; 32];

fn fresh_deployment() -> (Server<Frodo>, rrpir_uipir::SetupPublic<Frodo>, Vec<u32>) {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x9999);
    let layout = Layout::new(NUM_RECORDS, RECORD_CELLS, 1).unwrap();
    let config = LweConfig::new(LWE_DIM, PLAINTEXT_BITS).unwrap();
    let db = Database::from_records(layout, &initial, PLAINTEXT_BITS).unwrap();
    let built = setup::<Frodo>(config, db, SEED).unwrap();
    let (server, public) = Server::new(built, 0);
    (server, public, initial)
}

/// §8.2: patching locally yields exactly the hint a fresh `Setup` on the
/// current database, with the same seed, would produce.
#[test]
fn patch_move_equals_fresh_setup_on_current_db() {
    let (mut server, public, initial) = fresh_deployment();
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let mut client = Client::<Frodo>::new(&public, 0);

    for (index, value) in [
        (1u32, vec![50u32, 51, 52]),
        (6, vec![60, 61, 62]),
        (1, vec![70, 71, 72]),
    ] {
        let batch = [Update { index, value }];
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        client.apply_transcript(&trans).unwrap();
    }

    let multiply_adds = client.move_pin_by_patch().unwrap();
    assert!(
        multiply_adds > 0,
        "some cells changed, so the patch must do work"
    );
    assert_eq!(client.pin(), Some(client.version()));
    assert!(client.staleness().is_empty());

    // A fresh Setup on the current database, same seed.
    let layout = Layout::new(NUM_RECORDS, RECORD_CELLS, 1).unwrap();
    let config = LweConfig::new(LWE_DIM, PLAINTEXT_BITS).unwrap();
    let mut current_flat = Vec::with_capacity((NUM_RECORDS * RECORD_CELLS) as usize);
    for i in 0..NUM_RECORDS {
        current_flat.extend_from_slice(oracle.get(i));
    }
    let fresh_db = Database::from_records(layout, &current_flat, PLAINTEXT_BITS).unwrap();
    let fresh = setup::<Frodo>(config, fresh_db, SEED).unwrap();

    assert_eq!(
        client.hint().as_slice(),
        fresh.hint.as_slice(),
        "patch_hint(H,F) must equal compute_hint(D_k) bit for bit"
    );
}

/// §8.2: downloading a fresh hint from a server's hint service lets the
/// client decode correctly with an empty `F`.
#[test]
fn download_move_decodes() {
    let (mut server, public, initial) = fresh_deployment();
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let matrix = expand_public_matrix::<Frodo>(&public.params);
    server.enable_hint_service(matrix, public.hint.clone());

    let mut client = Client::<Frodo>::new(&public, 0);
    let batch = [Update {
        index: 3,
        value: vec![9u32, 8, 7],
    }];
    oracle.apply(&batch);
    let trans = server.apply_batch(&batch).unwrap();
    client.apply_transcript(&trans).unwrap();

    let (service_hint, service_version) = server.current_hint().unwrap();
    assert_eq!(
        service_version,
        client.version(),
        "client must be caught up to download"
    );
    let service_hint = service_hint.clone();
    client
        .move_pin_by_download(service_hint, service_version)
        .unwrap();
    assert_eq!(client.pin(), Some(service_version));
    assert!(client.staleness().is_empty());

    let mut rng = ChaCha20Rng::from_seed([61u8; 32]);
    for target in 0..NUM_RECORDS {
        let pending = client.query(target, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let got = client.finish(&pending, &ans).unwrap();
        assert_eq!(got, oracle.get(target), "target={target}");
    }
}

/// A prepared query pair drawn *before* a mutation still decodes
/// correctly *after* it, with no patch at all — `Rewind` leaves
/// precomputed material untouched.
#[test]
fn prepared_pairs_stay_valid_without_patch() {
    let (mut server, public, initial) = fresh_deployment();
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let mut client = Client::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([71u8; 32]);

    client.prepare(2, &mut rng);
    assert_eq!(client.prepared_len(), 2);

    let target = 5u32;
    let batch = [Update {
        index: target,
        value: vec![33u32, 34, 35],
    }];
    oracle.apply(&batch);
    let trans = server.apply_batch(&batch).unwrap();
    client.apply_transcript(&trans).unwrap();

    let pending = client.query(target, &mut rng).unwrap();
    assert_eq!(
        client.prepared_len(),
        1,
        "query must consume a prepared slot"
    );
    let ans = server.answer(pending.query()).unwrap();
    let got = client.finish(&pending, &ans).unwrap();
    assert_eq!(got, oracle.get(target));
}

/// A queued prepared pair is *repaired*, not invalidated, by a patch
/// move — it keeps decoding correctly, now directly against the patched
/// hint (no `Rewind` needed, since `F` is cleared).
#[test]
fn prepared_pairs_repaired_by_patch_move() {
    let (mut server, public, initial) = fresh_deployment();
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let mut client = Client::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([81u8; 32]);

    client.prepare(2, &mut rng);
    let target = 4u32;
    let batch = [Update {
        index: target,
        value: vec![15u32, 16, 17],
    }];
    oracle.apply(&batch);
    let trans = server.apply_batch(&batch).unwrap();
    client.apply_transcript(&trans).unwrap();

    client.move_pin_by_patch().unwrap();
    assert!(client.staleness().is_empty());
    assert_eq!(
        client.prepared_len(),
        2,
        "prepared pairs are repaired, not dropped"
    );

    let pending = client.query(target, &mut rng).unwrap();
    assert_eq!(client.prepared_len(), 1);
    let ans = server.answer(pending.query()).unwrap();
    let got = client.finish(&pending, &ans).unwrap();
    assert_eq!(got, oracle.get(target));
}

/// Queries keep decoding correctly after each kind of move in sequence:
/// no move, a patch move, a download move, and a row-capacity growth.
#[test]
fn queries_continue_after_every_kind_of_move() {
    let (mut server, public, initial) = fresh_deployment();
    let matrix = expand_public_matrix::<Frodo>(&public.params);
    server.enable_hint_service(matrix, public.hint.clone());
    let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
    let mut client = Client::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([91u8; 32]);

    let check = |server: &Server<Frodo>,
                 client: &mut Client<Frodo>,
                 oracle: &Oracle,
                 rng: &mut ChaCha20Rng,
                 target: u32| {
        let pending = client.query(target, rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();
        let got = client.finish(&pending, &ans).unwrap();
        assert_eq!(got, oracle.get(target), "target={target}");
    };

    // 1. No move yet.
    check(&server, &mut client, &oracle, &mut rng, 0);

    // 2. A batch, then a patch move.
    let batch = [Update {
        index: 2,
        value: vec![1u32, 2, 3],
    }];
    oracle.apply(&batch);
    let trans = server.apply_batch(&batch).unwrap();
    client.apply_transcript(&trans).unwrap();
    client.move_pin_by_patch().unwrap();
    check(&server, &mut client, &oracle, &mut rng, 2);

    // 3. Another batch, then a download move.
    let batch = [Update {
        index: 5,
        value: vec![4u32, 5, 6],
    }];
    oracle.apply(&batch);
    let trans = server.apply_batch(&batch).unwrap();
    client.apply_transcript(&trans).unwrap();
    let (hint, version) = server.current_hint().unwrap();
    let hint = hint.clone();
    client.move_pin_by_download(hint, version).unwrap();
    check(&server, &mut client, &oracle, &mut rng, 5);

    // 4. Grow the row capacity, then update and query a newly available
    //    record (Frodo: ell=1, so new rows are new records directly).
    let new_rows = NUM_RECORDS + 4;
    let event = server.grow_rows(new_rows).unwrap();
    client.grow_rows(&event).unwrap();
    oracle.grow(new_rows, RECORD_CELLS);
    check(&server, &mut client, &oracle, &mut rng, NUM_RECORDS); // all-zero at the pin

    let new_index = NUM_RECORDS + 1;
    let batch = [Update {
        index: new_index,
        value: vec![7u32, 8, 9],
    }];
    oracle.apply(&batch);
    let trans = server.apply_batch(&batch).unwrap();
    client.apply_transcript(&trans).unwrap();
    check(&server, &mut client, &oracle, &mut rng, new_index);
}

/// Move `client`'s pin either by patch or by download, whichever `server`
/// is currently caught up to.
fn move_pin(server: &Server<Frodo>, client: &mut Client<Frodo>, by_download: bool) {
    if by_download {
        let (hint, version) = server.current_hint().unwrap();
        let hint = hint.clone();
        client.move_pin_by_download(hint, version).unwrap();
    } else {
        client.move_pin_by_patch().unwrap();
    }
}

/// A `Pending` built from a queued prepared pair is issued at the
/// client's pin at that moment. If the pin moves (by either kind of
/// move) before that `Pending` is finished, its cached decode material
/// (`c = s·H_old`) no longer matches the client's hint, and every
/// finishing method must reject it rather than silently decode garbage.
#[test]
fn prepared_query_in_flight_across_pin_move_is_rejected() {
    for by_download in [false, true] {
        let (mut server, public, _initial) = fresh_deployment();
        let matrix = expand_public_matrix::<Frodo>(&public.params);
        server.enable_hint_service(matrix, public.hint.clone());
        let mut client = Client::<Frodo>::new(&public, 0);
        let mut rng = ChaCha20Rng::from_seed([0x51u8; 32]);

        client.prepare(1, &mut rng);
        let target = 2u32;
        // Consumes the queued prepared pair; issued while pin == 0.
        let pending = client.query(target, &mut rng).unwrap();
        assert_eq!(client.pin(), Some(0));

        let batch = [Update {
            index: target,
            value: vec![11u32, 12, 13],
        }];
        let trans = server.apply_batch(&batch).unwrap();
        client.apply_transcript(&trans).unwrap();
        move_pin(&server, &mut client, by_download);
        assert_ne!(
            client.pin(),
            Some(0),
            "by_download={by_download}: the pin must actually have moved"
        );

        let answer = server.answer(pending.query()).unwrap();
        let want = UipirError::PreparedQueryStale {
            issued_at_pin: Some(0),
            current_pin: client.pin(),
        };
        assert_eq!(
            client.read_at_pin(&pending, &answer).unwrap_err(),
            want,
            "by_download={by_download}"
        );
        assert_eq!(
            client.finish(&pending, &answer).unwrap_err(),
            want,
            "by_download={by_download}"
        );
        assert_eq!(
            client.finish_rewound(&pending, &answer).unwrap_err(),
            want,
            "by_download={by_download}"
        );
    }
}

/// A fresh (non-precomputed) `Pending` carries no hint-derived material,
/// so it is unaffected by a pin move that happens while it is in flight
/// and still decodes to `DB_k[i]`, for either kind of move.
#[test]
fn fresh_query_in_flight_across_pin_move_still_decodes() {
    for by_download in [false, true] {
        let (mut server, public, initial) = fresh_deployment();
        let matrix = expand_public_matrix::<Frodo>(&public.params);
        server.enable_hint_service(matrix, public.hint.clone());
        let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
        let mut client = Client::<Frodo>::new(&public, 0);
        let mut rng = ChaCha20Rng::from_seed([0x52u8; 32]);

        let target = 2u32;
        let pending = client.query(target, &mut rng).unwrap(); // fresh: no prepared pair queued

        let batch = [Update {
            index: target,
            value: vec![21u32, 22, 23],
        }];
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        client.apply_transcript(&trans).unwrap();
        move_pin(&server, &mut client, by_download);

        let answer = server.answer(pending.query()).unwrap();
        let got = client.finish(&pending, &answer).unwrap();
        assert_eq!(got, oracle.get(target), "by_download={by_download}");
    }
}
