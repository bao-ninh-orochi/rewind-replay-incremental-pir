//! Lemma 4.3 (`Replay`): for `F = D' − D` and every `v ∈ [0,p)^w`,
//! `Replay(i,v,F) = D'[i]` if and only if `v = D[i]`; equivalently,
//! `v ↦ v + F[i] mod p` is a bijection of `[0,p)^w`.

use proptest::prelude::*;
use rrpir_uipir::replay;

/// Enumerate every vector in `[0,p)^w` (small `p`, `w` only — used to
/// exhaustively check injectivity, which on a finite set of size `p^w`
/// mapped into itself is equivalent to bijectivity).
fn all_vectors(p: u32, w: usize) -> impl Iterator<Item = Vec<u32>> {
    let total = u64::from(p).pow(w as u32);
    (0..total).map(move |mut idx| {
        let mut v = vec![0u32; w];
        for slot in v.iter_mut() {
            *slot = (idx % u64::from(p)) as u32;
            idx /= u64::from(p);
        }
        v
    })
}

proptest! {
    /// `Replay(i, ·, F)` is a bijection of `[0,p)^w` for any fixed
    /// `F[i]`: exhaustively checked at small `p, w` by confirming it is
    /// injective (no two inputs collide) over the whole domain, which
    /// forces surjectivity too since domain and codomain have equal
    /// (finite) size.
    #[test]
    fn replay_is_a_bijection(
        pb in 1u32..4,
        w in 1usize..4,
        raw_deltas in prop::collection::vec(-7i32..7, 4),
    ) {
        let p = 1u32 << pb;
        let mut by_cell = std::collections::BTreeMap::new();
        for (cell, raw) in raw_deltas.into_iter().enumerate() {
            if cell >= w {
                break;
            }
            let delta = raw % (p as i32);
            if delta != 0 {
                by_cell.insert(cell as u32, delta);
            }
        }
        let f_i: Vec<(u32, i32)> = by_cell.into_iter().collect();

        let mut seen = std::collections::HashSet::new();
        for v in all_vectors(p, w) {
            let out = replay(&v, Some(&f_i), pb);
            prop_assert!(out.iter().all(|&x| x < p));
            prop_assert!(
                seen.insert(out.clone()),
                "collision at output {:?} (input {:?}): Replay must be injective",
                out,
                v
            );
        }
        prop_assert_eq!(seen.len(), (u64::from(p).pow(w as u32)) as usize);
    }

    /// The "iff" of Lemma 4.3 directly: `Replay(i,v,F) = D'[i]` exactly
    /// when `v = D[i]`, checked both directions against arbitrary
    /// `D[i]`, `D'[i]`, and a candidate `v`.
    #[test]
    fn replay_recovers_new_record_iff_old_is_correct(
        pb in 2u32..8,
        d_old in prop::collection::vec(0u32..255, 3),
        d_new in prop::collection::vec(0u32..255, 3),
        candidate in prop::collection::vec(0u32..255, 3),
    ) {
        let p = 1u32 << pb;
        let d_old: Vec<u32> = d_old.into_iter().map(|x| x % p).collect();
        let d_new: Vec<u32> = d_new.into_iter().map(|x| x % p).collect();
        let candidate: Vec<u32> = candidate.into_iter().map(|x| x % p).collect();

        let f_i: Vec<(u32, i32)> = (0..3u32)
            .filter_map(|cell| {
                let delta = d_new[cell as usize] as i32 - d_old[cell as usize] as i32;
                (delta != 0).then_some((cell, delta))
            })
            .collect();

        let out = replay(&candidate, Some(&f_i), pb);

        if candidate == d_old {
            prop_assert_eq!(out.clone(), d_new.clone(), "v = D[i] must replay to D'[i]");
        }
        if out == d_new {
            prop_assert_eq!(candidate, d_old, "replaying to D'[i] must mean v was D[i]");
        }
    }
}
