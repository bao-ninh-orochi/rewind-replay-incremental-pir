//! K2 (lead review, PR #11): a `Block` transcript can carry the version
//! the client expects next and still be rejected deeper down (e.g. a
//! shape mismatch caught by `Transcript::validate`'s cell-range check,
//! independent of the cheap version pre-check). If that happens after an
//! earlier segment in the same call already accepted its own transcript,
//! the client must mark itself desynchronized and refuse every further
//! call except a `Rebuild` -- never panic on the drifted state.

mod common;

use common::{deploy, small_config};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::{KeywordClient, KeywordError, KeywordItem, KeywordServer};
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, random_seed, setup};
use rrpir_timetravel::TtError;
use rrpir_uipir::{Server, UipirError, Update};
use segmented_cuckoo::Segmented2aryScheme;

#[test]
fn malformed_transcript_desynchronizes_the_client_instead_of_panicking() {
    let config = small_config(8, 4, 64);
    let mut rng = ChaCha20Rng::from_seed([61u8; 32]);
    let (mut server, public, _oracle) =
        deploy::<Segmented2aryScheme, Frodo, _>(config, Vec::new(), &mut rng);
    let mut client = KeywordClient::<Frodo>::new(&public);

    // Segment 0's legitimate transcript for the block that advances every
    // segment to version 1 (an ordinary empty block).
    let item0 = server.apply_block(&[], &mut rng).unwrap();
    let legit = match item0 {
        KeywordItem::Block { transcripts, .. } => transcripts,
        KeywordItem::Rebuild { .. } => panic!("unexpected rebuild"),
    };

    // An unrelated "attacker" server sharing segment 1's plaintext width
    // and record count, but a LARGER record width -- its transcript's
    // cell indices reach beyond what segment 1's client actually has.
    let params = server.cuckoo_params();
    let pb = params.plaintext_bits;
    let segment_size = params.segment_size();
    let w = params.bucket_size * params.cells_per_slot();
    let attacker_w = w + 4;
    let attacker_layout = Layout::new(segment_size, attacker_w, 1).unwrap();
    let attacker_db = Database::zeroed(attacker_layout);
    let attacker_setup = setup::<Frodo>(
        LweConfig::new(64, pb).unwrap(),
        attacker_db,
        random_seed(&mut rng),
    )
    .unwrap();
    let (mut attacker_server, _attacker_public) = Server::new(attacker_setup, 0);
    let attacker_transcript = attacker_server
        .apply_batch(&[Update {
            index: 0,
            value: vec![1; attacker_w as usize],
        }])
        .unwrap();
    assert_eq!(attacker_transcript.version(), 1);

    // Version-valid (both transcripts claim version 1, exactly what this
    // client's segments expect next) but segment 1's is shape-incompatible
    // with segment 1's own client -- a failure the version pre-check
    // cannot see.
    let bad_item = KeywordItem::Block {
        version: 1,
        transcripts: vec![legit[0].clone(), attacker_transcript],
    };

    assert!(!client.is_desynchronized());
    let err = client.apply(&bad_item).unwrap_err();
    assert!(
        matches!(
            err,
            KeywordError::TimeTravel(TtError::Uipir(UipirError::CellIndexOutOfRange { .. }))
        ),
        "expected a cell-range rejection (proving this went past the version \
         pre-check), got {err:?}"
    );
    assert!(
        client.is_desynchronized(),
        "segment 0 already accepted its transcript before segment 1 failed"
    );

    // No later call panics; every one reports the typed error instead.
    // (`KeywordPending` has no `Debug`/`Clone` -- it carries secret client
    // state -- so this is matched directly rather than via `unwrap_err`.)
    match client.query(b"anything", &mut rng) {
        Err(KeywordError::ClientDesynchronized) => {}
        Err(other) => panic!("expected ClientDesynchronized, got {other:?}"),
        Ok(_) => panic!("expected an error, query succeeded"),
    }

    let ok_item = server.apply_block(&[], &mut rng).unwrap();
    let err_apply = client.apply(&ok_item).unwrap_err();
    assert!(matches!(err_apply, KeywordError::ClientDesynchronized));

    // The only way forward, a fresh Rebuild, always succeeds (even while
    // desynchronized) and clears the flag.
    let (_fresh_server, fresh_public) =
        KeywordServer::<Segmented2aryScheme, Frodo>::new(config, Vec::new(), &mut rng).unwrap();
    client
        .apply(&KeywordItem::Rebuild {
            version: 99,
            epoch: 1,
            public: fresh_public,
        })
        .unwrap();
    assert!(!client.is_desynchronized());
    assert_eq!(client.version(), 99);
}
