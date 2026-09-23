//! Paper §3.2's IIPIR validity rule ("applied in order, it inserts only
//! into empty slots and updates or deletes only filled ones, and no insert
//! or update writes the all-zero record") and its consequences: validity
//! is checked in order (an earlier delete frees a slot a later insert may
//! reuse), a rejected batch changes nothing, `Setup` rejects a live
//! all-zero record, and the all-zero record decodes to `⊥`.

mod common;

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_iipir::{IipirError, IncClient, IncOp, IncServer, ResizeMode};
use rrpir_lwe::{Frodo, LweConfig};
use rrpir_uipir::SetupPublic;

const CAPACITY: u32 = 4;
const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 4; // p = 16
const LWE_DIM: u32 = 16;

/// Slots 0 and 2 live, 1 and 3 free.
fn deployment() -> (IncServer<Frodo>, SetupPublic<Frodo>) {
    let initial = vec![Some(vec![3, 4]), None, Some(vec![5, 6]), None];
    common::setup_iipir::<Frodo>(
        LWE_DIM,
        CAPACITY,
        RECORD_CELLS,
        PLAINTEXT_BITS,
        &initial,
        ResizeMode::Rebuild,
        None,
        [1u8; 32],
    )
}

fn snapshot(
    server: &IncServer<Frodo>,
    client: &mut IncClient<Frodo>,
    rng: &mut ChaCha20Rng,
) -> Vec<Option<Vec<u32>>> {
    (0..CAPACITY)
        .map(|slot| {
            let pending = client.query(slot, rng).unwrap();
            let ans = server.answer(pending.query()).unwrap();
            client.finish(&pending, &ans).unwrap()
        })
        .collect()
}

#[test]
fn batch_validity_is_checked_in_order() {
    let mut rng = ChaCha20Rng::from_seed([2u8; 32]);

    // insert -> delete the same slot within one batch: valid.
    {
        let (mut server, _public) = deployment();
        let outcome = server
            .apply(
                &[
                    IncOp::InsertAt {
                        slot: 1,
                        value: vec![7, 7],
                    },
                    IncOp::Delete { slot: 1 },
                ],
                &mut rng,
            )
            .unwrap();
        assert_eq!(outcome.assigned, vec![1, 1]);
    }

    // delete -> insert: the delete frees slot 0, which the plain insert
    // (smallest free slot) then reuses.
    {
        let (mut server, _public) = deployment();
        let outcome = server
            .apply(
                &[
                    IncOp::Delete { slot: 0 },
                    IncOp::Insert { value: vec![9, 9] },
                ],
                &mut rng,
            )
            .unwrap();
        assert_eq!(outcome.assigned, vec![0, 0]);
    }

    // update of an empty slot: invalid.
    {
        let (mut server, _public) = deployment();
        let err = server
            .apply(
                &[IncOp::Update {
                    slot: 1,
                    value: vec![1, 1],
                }],
                &mut rng,
            )
            .unwrap_err();
        assert_eq!(err, IipirError::SlotEmpty { slot: 1 });
    }

    // delete of an empty slot: invalid.
    {
        let (mut server, _public) = deployment();
        let err = server
            .apply(&[IncOp::Delete { slot: 1 }], &mut rng)
            .unwrap_err();
        assert_eq!(err, IipirError::SlotEmpty { slot: 1 });
    }

    // insert (InsertAt) into an already-filled slot: invalid.
    {
        let (mut server, _public) = deployment();
        let err = server
            .apply(
                &[IncOp::InsertAt {
                    slot: 0,
                    value: vec![1, 1],
                }],
                &mut rng,
            )
            .unwrap_err();
        assert_eq!(err, IipirError::SlotOccupied { slot: 0 });
    }

    // zero value: invalid for both Insert (smallest free slot is 1) and
    // Update.
    {
        let (mut server, _public) = deployment();
        let err = server
            .apply(&[IncOp::Insert { value: vec![0, 0] }], &mut rng)
            .unwrap_err();
        assert_eq!(err, IipirError::WouldWriteAllZero { slot: 1 });
    }
    {
        let (mut server, _public) = deployment();
        let err = server
            .apply(
                &[IncOp::Update {
                    slot: 0,
                    value: vec![0, 0],
                }],
                &mut rng,
            )
            .unwrap_err();
        assert_eq!(err, IipirError::WouldWriteAllZero { slot: 0 });
    }

    // InsertAt beyond the batch's starting capacity: invalid, even though
    // a resize could in principle reach it.
    {
        let (mut server, _public) = deployment();
        let err = server
            .apply(
                &[IncOp::InsertAt {
                    slot: CAPACITY,
                    value: vec![1, 1],
                }],
                &mut rng,
            )
            .unwrap_err();
        assert_eq!(
            err,
            IipirError::SlotOutOfRange {
                slot: CAPACITY,
                capacity: CAPACITY
            }
        );
    }
}

/// A batch mixing one invalid op among otherwise-valid ones is rejected as
/// a whole: capacity, live count, version, and every slot's decoded value
/// are all left exactly as they were.
#[test]
fn invalid_batch_changes_nothing() {
    let (mut server, public) = deployment();
    let mut client = IncClient::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([3u8; 32]);

    let before = snapshot(&server, &mut client, &mut rng);
    let before_capacity = server.capacity();
    let before_live = server.live();
    let before_version = server.version();

    let batch = [
        IncOp::Insert { value: vec![1, 1] }, // valid: fills the smallest free slot (1)
        IncOp::Update {
            slot: 3,
            value: vec![2, 2],
        }, // slot 3 is still empty -> invalid
    ];
    let err = server.apply(&batch, &mut rng).unwrap_err();
    assert_eq!(err, IipirError::SlotEmpty { slot: 3 });

    assert_eq!(
        server.capacity(),
        before_capacity,
        "capacity must be untouched"
    );
    assert_eq!(server.live(), before_live, "live count must be untouched");
    assert_eq!(
        server.version(),
        before_version,
        "version must be untouched"
    );
    let after = snapshot(&server, &mut client, &mut rng);
    assert_eq!(
        after, before,
        "every slot's decoded value must be untouched"
    );
}

/// Paper §5: "we also require that `DB_0` hold none" of the all-zero
/// record among its live slots.
#[test]
fn setup_rejects_all_zero_live_record() {
    let config = LweConfig::new(LWE_DIM, PLAINTEXT_BITS).unwrap();
    let initial = vec![Some(vec![0, 0]), None, None, None];
    let mut rng = ChaCha20Rng::from_seed([4u8; 32]);
    let result = IncServer::<Frodo>::setup(
        config,
        CAPACITY,
        RECORD_CELLS,
        &initial,
        ResizeMode::Rebuild,
        None,
        &mut rng,
    );
    let err = match result {
        Ok(_) => panic!("expected setup to reject an all-zero live record"),
        Err(e) => e,
    };
    assert_eq!(err, IipirError::SetupAllZeroRecord { slot: 0 });
}

/// The all-zero record decodes to `⊥` (`None`); any other value decodes to
/// `Some`.
#[test]
fn decode_all_zero_as_bottom() {
    let (server, public) = deployment();
    let mut client = IncClient::<Frodo>::new(&public, 0);
    let mut rng = ChaCha20Rng::from_seed([5u8; 32]);

    let pending = client.query(1, &mut rng).unwrap(); // empty at setup
    let ans = server.answer(pending.query()).unwrap();
    assert_eq!(client.finish(&pending, &ans).unwrap(), None);

    let pending = client.query(0, &mut rng).unwrap(); // live at setup
    let ans = server.answer(pending.query()).unwrap();
    assert_eq!(client.finish(&pending, &ans).unwrap(), Some(vec![3, 4]));
}
