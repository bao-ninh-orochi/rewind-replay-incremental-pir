//! `moved_pin_reads_backward`: once the inner client's pin has moved
//! forward (by patch or by download, §8.2), an as-of query for a target
//! *before* the new pin still replays correctly — `Replay` runs backward
//! (paper §6.3: "for a target `t < t̄` [...] `Replay` moves the record
//! backward"). Checked for both ways of moving the pin.

mod common;

use common::{Oracle, random_records};
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Frodo, expand_public_matrix};
use rrpir_timetravel::TimeTravelClient;
use rrpir_uipir::{Client, Update};

const NUM_RECORDS: u32 = 4;
const RECORD_CELLS: u32 = 2;
const PLAINTEXT_BITS: u32 = 8;

#[test]
fn moved_pin_reads_backward() {
    for by_download in [false, true] {
        let initial = random_records(NUM_RECORDS * RECORD_CELLS, PLAINTEXT_BITS, 0x6666);
        let (mut server, public) = common::deploy::<Frodo>(
            NUM_RECORDS,
            RECORD_CELLS,
            32,
            PLAINTEXT_BITS,
            &initial,
            [41u8; 32],
        );
        if by_download {
            let matrix = expand_public_matrix::<Frodo>(&public.params);
            server.enable_hint_service(matrix, public.hint.clone());
        }
        let mut oracle = Oracle::new(&initial, NUM_RECORDS, RECORD_CELLS);
        let client = Client::<Frodo>::new(&public, 0);
        let mut tt = TimeTravelClient::new(client);

        for (index, value) in [(1u32, vec![5u32, 6]), (2, vec![7, 8]), (1, vec![9, 10])] {
            let batch = vec![Update { index, value }];
            oracle.apply(&batch);
            let trans = server.apply_batch(&batch).unwrap();
            tt.apply_transcript(&trans).unwrap();
        }
        let before_move = tt.inner().version();

        if by_download {
            let (hint, version) = server.current_hint().unwrap();
            let hint = hint.clone();
            tt.inner_mut().move_pin_by_download(hint, version).unwrap();
        } else {
            tt.inner_mut().move_pin_by_patch().unwrap();
        }
        assert_eq!(
            tt.inner().pin(),
            before_move,
            "by_download={by_download}: the pin must have actually moved forward"
        );

        // Advance once more past the new pin, then draw the query the
        // rest of the test reuses.
        let batch = vec![Update {
            index: 1,
            value: vec![11, 12],
        }];
        oracle.apply(&batch);
        let trans = server.apply_batch(&batch).unwrap();
        tt.apply_transcript(&trans).unwrap();

        let mut rng = ChaCha20Rng::from_seed([42u8; 32]);
        let pending = tt.inner_mut().query(1, &mut rng).unwrap();
        let ans = server.answer(pending.query()).unwrap();

        // Every retained version, including several strictly before the
        // (now moved-forward) pin, must still replay correctly backward.
        assert!(
            *tt.reach().start() < tt.inner().pin(),
            "by_download={by_download}: sanity -- some retained version predates the pin"
        );
        for t in *tt.reach().start()..=*tt.reach().end() {
            let got = tt.finish_as_of(&pending, &ans, t).unwrap();
            assert_eq!(
                got,
                oracle.at(t, 1),
                "by_download={by_download} t={t} pin={}",
                tt.inner().pin()
            );
        }
    }
}
