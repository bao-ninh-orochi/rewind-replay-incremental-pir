//! A tiny end-to-end `eth_getBalance` run (paper §9): seed a handful of
//! synthetic accounts, replay a few blocks from the committed mainnet
//! trace, then recover one address's whole historical balance across the
//! window from a single keyword query.
//!
//! Run with: `cargo run -p rrpir-keyword --example eth_getbalance`

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_keyword::workload::{WorkloadGenerator, decode_value, mainnet_959};
use rrpir_keyword::{KeywordClient, KeywordConfig, KeywordItem, KeywordServer};
use rrpir_lwe::Simple;
use segmented_cuckoo::Segmented2aryScheme;

fn main() {
    let mut rng = ChaCha20Rng::from_seed([0u8; 32]);

    // The paper's (d, z) = (2, 4) shape and f = 64 / 112-bit value (§7's
    // T6 geometry), scaled down to a table this example can build and
    // query in well under a second.
    let config = KeywordConfig {
        num_buckets: 64,
        bucket_size: 4,
        fingerprint_bits: 64,
        value_bits: 112,
        lwe_dim: 512,
        kappa: 20,
    };

    let (mut server, public) =
        KeywordServer::<Segmented2aryScheme, Simple>::new(config, Vec::new(), &mut rng)
            .expect("this geometry meets its own filter-term/noise budget");
    let mut client = KeywordClient::<Simple>::new(&public);

    // Seed 20 synthetic accounts as the filter's starting population (an
    // ordinary first block, exactly like every later one).
    let mut generator = WorkloadGenerator::new();
    let seed_ops = generator.seed(20, &mut rng);
    // Pick one seeded account to watch -- any would do; the 11th avoids
    // the all-zero address `seed_ops[0]` gets (nicer to print).
    let watched_address = seed_ops[10].key().to_vec();
    apply(&mut server, &mut client, &seed_ops, &mut rng);
    println!(
        "seeded {} accounts; watching address {:02x?}",
        generator.live_count(),
        watched_address
    );

    // Replay the first few blocks of the committed CANS 2026 mainnet trace
    // (see crates/rrpir-keyword/data/eth_getbalance_blocks.csv), scaled by
    // the same generator's synthetic addresses/balances.
    let trace = mainnet_959();
    let window = 6;
    for row in trace.iter().take(window) {
        let ops = generator.generate_block(row.counts, &mut rng);
        apply(&mut server, &mut client, &ops, &mut rng);
        println!(
            "block {}: {} inserts, {} updates, {} deletes replayed (version {})",
            row.block,
            row.counts.inserts,
            row.counts.updates,
            row.counts.deletes,
            server.version()
        );
    }

    // One keyword query recovers the watched address's whole retained
    // history since the window started -- the server never learns which
    // address, nor which block, was read.
    let pending = client.query(&watched_address, &mut rng).unwrap();
    let query = pending.to_query();
    let answer = server.answer(&query).unwrap();
    let history = client.history(&pending, &answer).unwrap();

    println!("\nhistorical balance of {watched_address:02x?}:");
    for (version, value) in history {
        let balance = match value {
            Some(bytes) => decode_value(&bytes).expect("workload values always decode cleanly"),
            // Paper §9: "with bottom read as a zero balance" -- a deleted
            // (drained) account reads as zero, exactly as any archive node
            // would report it.
            None => 0,
        };
        println!("  version {version}: {balance} wei");
    }
}

/// Apply `ops` as one block to both the server and the client, keeping
/// them in lockstep (mirrors what a real deployment's server/client pair
/// does after every block).
fn apply<R: rand::CryptoRng + ?Sized>(
    server: &mut KeywordServer<Segmented2aryScheme, Simple>,
    client: &mut KeywordClient<Simple>,
    ops: &[rrpir_keyword::KeywordOp],
    rng: &mut R,
) {
    let item = server
        .apply_block(ops, rng)
        .expect("this example never overflows the table");
    if let KeywordItem::Rebuild { .. } = &item {
        println!("(filter rebuilt)");
    }
    client
        .apply(&item)
        .expect("client and server always stay in sync in this example");
}
