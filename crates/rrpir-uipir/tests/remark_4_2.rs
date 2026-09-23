//! Remark 4.2 ("Why over `Z`"): if a client kept `F mod p` instead of the
//! exact integer `F`, `Rewind` would pick up `p·qu·K` for the `0/1`
//! matrix `K` marking the cells that needed a `+p` correction, which is
//! pseudorandom and so (with overwhelming probability) decodes to the
//! wrong record.
//!
//! Two clients share one deployment and one query/answer pair, differing
//! only in which transcript they folded in: one the real transcript, the
//! other the same entries with every negative `γ` replaced by `γ+p`
//! (`F mod p`, the always-nonnegative reduction — exactly Remark 4.2's
//! `F + pK`). The wrong-staleness client is built by hand-encoding that
//! corrupted transcript through the public wire codec
//! ([`rrpir_uipir::decode`]) — there is no other way to hand a crafted
//! `Transcript` to a client from outside this crate, which is itself part
//! of the point: `Transcript` has no public constructor.

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_lwe::{Database, Frodo, Layout, LweConfig, setup};
use rrpir_uipir::{Client, Server, TranscriptBounds, Update, decode};

const NUM_RECORDS: u32 = 4;
const RECORD_CELLS: u32 = 4;
const PLAINTEXT_BITS: u32 = 8; // p = 256
const LWE_DIM: u32 = 64;
const TARGET: u32 = 2;

/// Re-encode `entries` through the exact grammar `rrpir_uipir::codec`
/// documents (magic, varint version/group-count, per-group record gap +
/// cell_count, per-cell cell gap + zigzag delta) — an independent
/// implementation (not calling `rrpir_uipir::encode`) so this test can
/// serialize a transcript whose deltas [`rrpir_uipir::Transcript`] itself
/// could never produce.
fn manual_encode(version: u32, entries: &[(u32, u32, i32)]) -> Vec<u8> {
    fn write_varint(out: &mut Vec<u8>, mut value: u32) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }
    fn zigzag(n: i32) -> u32 {
        ((n << 1) ^ (n >> 31)) as u32
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"RRT1");
    write_varint(&mut out, version);

    let mut groups: Vec<(u32, Vec<(u32, i32)>)> = Vec::new();
    for &(record, cell, delta) in entries {
        match groups.last_mut() {
            Some((r, cells)) if *r == record => cells.push((cell, delta)),
            _ => groups.push((record, vec![(cell, delta)])),
        }
    }
    write_varint(&mut out, groups.len() as u32);
    let mut prev_record: Option<u32> = None;
    for (record, cells) in groups {
        let gap = match prev_record {
            None => record,
            Some(prev) => record - prev - 1,
        };
        write_varint(&mut out, gap);
        write_varint(&mut out, cells.len() as u32);
        prev_record = Some(record);
        let mut prev_cell: Option<u32> = None;
        for (cell, delta) in cells {
            let cell_gap = match prev_cell {
                None => cell,
                Some(prev) => cell - prev - 1,
            };
            write_varint(&mut out, cell_gap);
            write_varint(&mut out, zigzag(delta));
            prev_cell = Some(cell);
        }
    }
    out
}

#[test]
fn mod_p_staleness_breaks_decoding() {
    let layout = Layout::new(NUM_RECORDS, RECORD_CELLS, 1).unwrap();
    let config = LweConfig::new(LWE_DIM, PLAINTEXT_BITS).unwrap();
    // Old values high, new values low, so every cell's delta is negative
    // (a large one), guaranteeing `F mod p` actually differs from `F`.
    let initial: Vec<u32> = vec![
        10, 20, 30, 40, // record 0
        50, 60, 70, 80, // record 1
        200, 210, 220, 230, // record 2 (the target)
        90, 100, 110, 120, // record 3
    ];
    let db = Database::from_records(layout, &initial, PLAINTEXT_BITS).unwrap();
    let built = setup::<Frodo>(config, db, [0x77; 32]).unwrap();
    let (mut server, public) = Server::new(built, 0);

    let new_values = vec![10u32, 20, 30, 40];
    let trans = server
        .apply_batch(&[Update {
            index: TARGET,
            value: new_values.clone(),
        }])
        .unwrap();
    assert_eq!(trans.version(), 1);
    assert!(
        trans.entries().iter().all(|e| e.delta < 0),
        "test setup must produce only negative deltas for F mod p to differ from F"
    );

    let bounds = TranscriptBounds {
        num_records: layout.num_records(),
        record_cells: layout.record_cells(),
        plaintext_bits: PLAINTEXT_BITS,
    };
    let p = 1i32 << PLAINTEXT_BITS;
    let corrupted: Vec<(u32, u32, i32)> = trans
        .entries()
        .iter()
        .map(|e| {
            let gamma = if e.delta < 0 { e.delta + p } else { e.delta };
            (e.record, e.cell, gamma)
        })
        .collect();
    let corrupted_bytes = manual_encode(trans.version(), &corrupted);
    let corrupted_trans = decode(&corrupted_bytes, &bounds).unwrap();

    let mut client_correct = Client::<Frodo>::new(&public, 0);
    let mut client_wrong = Client::<Frodo>::new(&public, 0);
    client_correct.apply_transcript(&trans).unwrap();
    client_wrong.apply_transcript(&corrupted_trans).unwrap();

    // One query, one answer, shared by both clients (both hold the same
    // hint/matrix/params, so the pairing is valid for either).
    let mut rng = ChaCha20Rng::from_seed([0x42; 32]);
    let pending = client_correct.query(TARGET, &mut rng).unwrap();
    let answer = server.answer(pending.query()).unwrap();

    let correct = client_correct.finish(&pending, &answer).unwrap();
    let wrong = client_wrong.finish(&pending, &answer).unwrap();

    assert_eq!(
        correct, new_values,
        "sanity: the true F must decode correctly"
    );
    assert_ne!(
        wrong, new_values,
        "Remark 4.2: F mod p must not decode to the true current record"
    );
}
