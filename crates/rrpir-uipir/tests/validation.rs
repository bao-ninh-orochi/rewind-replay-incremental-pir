//! ONR-005 (untrusted input): `DBMutation` validates a whole batch before
//! writing any of it (atomic); `Server`/`Client` reject a wrong-length or
//! wrong-version query, answer, or transcript with a typed error, never
//! a panic or partial state.

mod common;

use common::random_records;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Frodo, LweError};
use rrpir_uipir::{Client, GrowthEvent, Server, SetupPublic, UipirError, Update};

const NUM_RECORDS: u32 = 6;
const RECORD_CELLS: u32 = 3;
const PLAINTEXT_BITS: u32 = 8;

fn deployment() -> (Server<Frodo>, SetupPublic<Frodo>) {
    let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0xBEEF);
    common::deploy::<Frodo>(
        NUM_RECORDS,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &initial,
        [22u8; 32],
    )
}

/// A batch mixing a valid and an invalid operation is rejected as a
/// whole, and neither `D` nor the version moves at all.
#[test]
fn apply_batch_is_atomic_on_invalid_index() {
    let (mut server, _public) = deployment();
    let before_cells = server.db().cells().to_vec();
    let before_version = server.version();

    let batch = [
        Update {
            index: 0,
            value: vec![1u32, 2, 3],
        },
        Update {
            index: NUM_RECORDS, // out of range
            value: vec![4u32, 5, 6],
        },
    ];
    let err = server.apply_batch(&batch).unwrap_err();
    assert_eq!(
        err,
        UipirError::RecordIndexOutOfRange {
            index: NUM_RECORDS,
            bound: NUM_RECORDS
        }
    );
    assert_eq!(
        server.db().cells(),
        before_cells.as_slice(),
        "D must be untouched"
    );
    assert_eq!(
        server.version(),
        before_version,
        "version must be untouched"
    );
}

#[test]
fn apply_batch_is_atomic_on_wrong_value_length() {
    let (mut server, _public) = deployment();
    let before_cells = server.db().cells().to_vec();

    let batch = [
        Update {
            index: 0,
            value: vec![1u32, 2, 3],
        },
        Update {
            index: 1,
            value: vec![4u32, 5], // wrong length: w=3
        },
    ];
    let err = server.apply_batch(&batch).unwrap_err();
    assert_eq!(
        err,
        UipirError::RecordValueLengthMismatch {
            expected: 3,
            got: 2
        }
    );
    assert_eq!(server.db().cells(), before_cells.as_slice());
}

#[test]
fn apply_batch_is_atomic_on_out_of_range_cell_value() {
    let (mut server, _public) = deployment();
    let before_cells = server.db().cells().to_vec();

    let batch = [
        Update {
            index: 0,
            value: vec![1u32, 2, 3],
        },
        Update {
            index: 1,
            value: vec![4u32, 256, 6], // p = 256, so 256 is out of range
        },
    ];
    let err = server.apply_batch(&batch).unwrap_err();
    assert_eq!(
        err,
        UipirError::CellValueOutOfRange {
            value: 256,
            modulus: 256
        }
    );
    assert_eq!(server.db().cells(), before_cells.as_slice());
}

/// A transcript version skipping ahead is rejected, leaving the client's
/// version and staleness untouched.
#[test]
fn apply_transcript_rejects_a_version_gap() {
    let (mut server, public) = deployment();
    let mut client = Client::<Frodo>::new(&public, 0);

    let _t1 = server
        .apply_batch(&[Update {
            index: 0,
            value: vec![1u32, 1, 1],
        }])
        .unwrap();
    let t2 = server
        .apply_batch(&[Update {
            index: 1,
            value: vec![2u32, 2, 2],
        }])
        .unwrap();

    // Client is still at version 0; t2 is version 2, skipping t1.
    let err = client.apply_transcript(&t2).unwrap_err();
    assert_eq!(
        err,
        UipirError::VersionMismatch {
            expected: 1,
            got: 2
        }
    );
    assert_eq!(client.version(), 0);
    assert!(client.staleness().is_empty());
}

/// `Client::finish`/`read_at_pin`/`finish_rewound` reject an answer at
/// the wrong version rather than silently rewinding by the wrong amount.
#[test]
fn finish_rejects_wrong_answer_version() {
    let (server, public) = deployment();
    let mut client = Client::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([1u8; 32]);
    let pending = client.query(0, &mut rng).unwrap();
    let mut answer = server.answer(pending.query()).unwrap();
    answer.version = 41; // ServerAnswer's fields are public: simulate a stale/wrong answer

    let want = UipirError::VersionMismatch {
        expected: 0,
        got: 41,
    };
    assert_eq!(client.read_at_pin(&pending, &answer).unwrap_err(), want);
    assert_eq!(client.finish(&pending, &answer).unwrap_err(), want);
    assert_eq!(client.finish_rewound(&pending, &answer).unwrap_err(), want);
}

/// A `ServerAnswer` sized for a different deployment (a different `ω`)
/// is rejected with a typed error instead of panicking inside `Rewind`.
#[test]
fn finish_rejects_wrong_answer_length() {
    let (server, public) = deployment();
    let mut client = Client::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([2u8; 32]);
    let pending = client.query(0, &mut rng).unwrap();
    let mut answer = server.answer(pending.query()).unwrap();

    // A deployment with two more cells per record gives a wider Answer.
    let wider_cells = RECORD_CELLS + 2;
    let (wider_server, wider_public) = common::deploy::<Frodo>(
        NUM_RECORDS,
        wider_cells,
        32,
        PLAINTEXT_BITS,
        &vec![0u32; (NUM_RECORDS * wider_cells) as usize],
        [23u8; 32],
    );
    let mut wider_client = Client::<Frodo>::new(&wider_public, 0);
    let mut wider_rng = ChaCha20Rng::from_seed([3u8; 32]);
    let wider_pending = wider_client.query(0, &mut wider_rng).unwrap();
    let wider_answer = wider_server.answer(wider_pending.query()).unwrap();

    answer.answer = wider_answer.answer;
    let err = client.read_at_pin(&pending, &answer).unwrap_err();
    assert_eq!(
        err,
        UipirError::LengthMismatch {
            what: "answer",
            expected: RECORD_CELLS as usize,
            got: wider_cells as usize,
        }
    );
}

/// `Server::answer` rejects a query built for a different deployment
/// (different `ρ`) by propagating `rrpir_lwe`'s own length check.
#[test]
fn answer_rejects_wrong_query_length() {
    let (server, _public) = deployment();
    let taller_records = NUM_RECORDS + 4;
    let (_taller_server, taller_public) = common::deploy::<Frodo>(
        taller_records,
        RECORD_CELLS,
        32,
        PLAINTEXT_BITS,
        &vec![0u32; (taller_records * RECORD_CELLS) as usize],
        [24u8; 32],
    );
    let mut taller_client = Client::<Frodo>::new(&taller_public, 0);
    let mut rng = ChaCha20Rng::from_seed([4u8; 32]);
    let pending = taller_client.query(0, &mut rng).unwrap();

    let err = server.answer(pending.query()).unwrap_err();
    assert!(matches!(
        err,
        UipirError::Lwe(LweError::VectorLengthMismatch { .. })
    ));
}

#[test]
fn answer_rewound_rejects_untracked_pin() {
    let (server, public) = deployment();
    let mut client = Client::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([5u8; 32]);
    let pending = client.query(0, &mut rng).unwrap();

    let err = server.answer_rewound(pending.query(), 0).unwrap_err();
    assert_eq!(err, UipirError::PinNotTracked { pin: 0 });
}

#[test]
fn track_pin_rejects_non_current_version() {
    let (mut server, _public) = deployment();
    let err = server.track_pin(1).unwrap_err();
    assert_eq!(
        err,
        UipirError::VersionMismatch {
            expected: 0,
            got: 1
        }
    );
}

#[test]
fn move_pin_by_download_rejects_version_mismatch() {
    let (_server, public) = deployment();
    let mut client = Client::<Frodo>::new(&public, 0);
    let err = client
        .move_pin_by_download(public.hint.clone(), 7)
        .unwrap_err();
    assert_eq!(
        err,
        UipirError::VersionMismatch {
            expected: 0,
            got: 7
        }
    );
}

#[test]
fn grow_rows_rejects_shrink() {
    let (mut server, public) = deployment();
    let mut client = Client::<Frodo>::new(&public, 0);

    let err = server.grow_rows(NUM_RECORDS - 1).unwrap_err();
    assert!(matches!(
        err,
        UipirError::Lwe(LweError::RowsMustNotShrink { .. })
    ));

    let event = GrowthEvent {
        rows: NUM_RECORDS - 1,
    };
    let err = client.grow_rows(&event).unwrap_err();
    assert!(matches!(
        err,
        UipirError::Lwe(LweError::RowsMustNotShrink { .. })
    ));
}
