//! Shared test fixtures for `rrpir-iipir`'s integration tests.
//!
//! Not a test binary itself (Cargo only treats files directly under
//! `tests/` as separate test crates); every integration test file that
//! needs it does `mod common;`.

#![allow(dead_code, unused_imports)] // not every helper (or import) is used by every test file

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;
use rrpir_iipir::{IncOp, IncServer, ResizeMode};
use rrpir_lwe::{Geometry, LweConfig, LweScheme, meets_budget};
use rrpir_uipir::SetupPublic;

/// Build a fresh `IncServer`/`SetupPublic` pair for a small deployment,
/// deterministic from `seed`.
#[allow(clippy::too_many_arguments)]
pub fn setup_iipir<S: LweScheme>(
    lwe_dim: u32,
    capacity: u32,
    record_cells: u32,
    plaintext_bits: u32,
    initial: &[Option<Vec<u32>>],
    mode: ResizeMode,
    budget: Option<u32>,
    seed: [u8; 32],
) -> (IncServer<S>, SetupPublic<S>) {
    let config = LweConfig::new(lwe_dim, plaintext_bits).unwrap();
    let mut rng = ChaCha20Rng::from_seed(seed);
    IncServer::<S>::setup(
        config,
        capacity,
        record_cells,
        initial,
        mode,
        budget,
        &mut rng,
    )
    .unwrap()
}

/// A fresh, non-all-zero pseudo-random value of `record_cells` cells in
/// `[0,p)`, deterministic from `seed` (a cheap xorshift, not cryptographic
/// — only used to fill test values).
pub fn random_value(record_cells: u32, plaintext_bits: u32, mut seed: u64) -> Vec<u32> {
    let modulus = 1u32 << plaintext_bits;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut value: Vec<u32> = (0..record_cells)
        .map(|_| (next() % u64::from(modulus)) as u32)
        .collect();
    if value.iter().all(|&c| c == 0) {
        value[0] = 1;
    }
    value
}

/// Find a `κ` such that `meets_budget` holds at `rows_ok` but not at
/// `rows_fail` (`rows_fail > rows_ok`, so this always exists somewhere
/// below the point where even `rows_ok` fails) — used to construct a
/// resize that is valid at the old capacity but must be rejected
/// (`CapacityExceedsParameters`) at the new one, without hand-deriving the
/// noise-tail arithmetic.
pub fn find_discriminating_kappa<S: LweScheme>(
    plaintext_bits: u32,
    record_cells: u32,
    rows_ok: u32,
    rows_fail: u32,
) -> u32 {
    (1..500_000u32)
        .find(|&k| {
            meets_budget::<S>(
                k,
                plaintext_bits,
                Geometry {
                    rows: rows_ok,
                    cells_decoded: record_cells,
                },
            ) && !meets_budget::<S>(
                k,
                plaintext_bits,
                Geometry {
                    rows: rows_fail,
                    cells_decoded: record_cells,
                },
            )
        })
        .expect("expected a kappa where rows_ok passes and rows_fail does not")
}

/// Plain-Rust reference model for one `IncServer`/`IncClient` pair (paper
/// §5): the same smallest-free-slot allocation and validity rules, no
/// crypto. Grows by pushing `None` slots as needed — it does not model
/// *capacity* doubling (Proposition 5.2 has its own dedicated tests), only
/// which slot ends up holding which value.
pub struct Oracle {
    slots: Vec<Option<Vec<u32>>>,
}

impl Oracle {
    /// Build from an initial slot assignment (mirrors an `IncServer::setup`
    /// call with the same `initial`).
    pub fn new(initial: Vec<Option<Vec<u32>>>) -> Self {
        Self { slots: initial }
    }

    /// The current value of `slot` (`None` for empty or never-touched).
    pub fn get(&self, slot: u32) -> Option<Vec<u32>> {
        self.slots.get(slot as usize).cloned().flatten()
    }

    /// The number of slots this model currently knows about (grows past
    /// the initial capacity as overflow `Insert`s are applied).
    pub fn len(&self) -> u32 {
        self.slots.len() as u32
    }

    /// Every currently-live slot, ascending.
    pub fn live_slots(&self) -> Vec<u32> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.is_some().then_some(i as u32))
            .collect()
    }

    /// Every currently-free slot `< capacity`, ascending (used to pick a
    /// valid `InsertAt` target).
    pub fn free_slots_within(&self, capacity: u32) -> Vec<u32> {
        (0..capacity)
            .filter(|&s| self.slots.get(s as usize).is_none_or(Option::is_none))
            .collect()
    }

    /// Apply one already-valid op (paper §5's smallest-free allocation for
    /// `Insert`), returning the slot it touched. Panics on an invalid op —
    /// a test-only helper: callers must only ever offer ops their own
    /// bookkeeping (via `live_slots`/`free_slots_within`) has confirmed are
    /// valid, exactly mirroring `IncServer::apply`'s rules.
    pub fn apply_one(&mut self, op: &IncOp) -> u32 {
        match op {
            IncOp::Insert { value } => {
                let slot = self
                    .slots
                    .iter()
                    .position(Option::is_none)
                    .unwrap_or(self.slots.len()) as u32;
                if slot as usize == self.slots.len() {
                    self.slots.push(None);
                }
                self.slots[slot as usize] = Some(value.clone());
                slot
            }
            IncOp::InsertAt { slot, value } => {
                while self.slots.len() <= *slot as usize {
                    self.slots.push(None);
                }
                assert!(
                    self.slots[*slot as usize].is_none(),
                    "test bug: InsertAt onto an occupied slot"
                );
                self.slots[*slot as usize] = Some(value.clone());
                *slot
            }
            IncOp::Update { slot, value } => {
                assert!(
                    self.slots[*slot as usize].is_some(),
                    "test bug: Update on an empty slot"
                );
                self.slots[*slot as usize] = Some(value.clone());
                *slot
            }
            IncOp::Delete { slot } => {
                assert!(
                    self.slots[*slot as usize].is_some(),
                    "test bug: Delete on an empty slot"
                );
                self.slots[*slot as usize] = None;
                *slot
            }
        }
    }
}
