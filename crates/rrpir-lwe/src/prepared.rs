// PORTED-FROM: IKPIR crates/ikpir-common/src/backend/frodo/backend.rs @ fcfb2b5 (Apache-2.0)
// (the near-identical simple/backend.rs carries the same pattern).
// Changed: IKPIR's `PreparedSlot`/`FrodoClientState` (a stateful queue
// behind the `PrecomputingPirBackend` trait) is restructured as a
// value-based `prepare`/`query_prepared`/`recover_prepared` triple --
// queueing multiple prepared pairs is left to the caller (e.g. a
// `VecDeque<PreparedQuery>` in `rrpir-uipir`).
// `repair_prepared` implements the `c[x] += gamma*(b0[row(j)] -
// e[row(j)])` identity, which is O(1) per changed cell; IKPIR's
// `patch_slot_c` instead recomputes the O(n) dot product `secret . A_row`
// per patched row per slot. This is a deliberate improvement, derived from
// the same O(1)-per-cell correction Rewind uses (paper §4.5), not an ad
// hoc choice.

//! FrodoPIR Fig. 1-style query precomputation: amortise the per-query LWE
//! sampling across a batch of upcoming queries.
//!
//! # Purpose
//!
//! [`crate::query`] does two `Θ(ρ·n)`/`Θ(n·w)`-ish pieces of work per
//! call: sample fresh `(s,e)` and expand `qu`. Both are independent of
//! *which* record will be queried, so they can be done ahead of time for a
//! batch of future queries — [`prepare`] does exactly that, producing a
//! [`PreparedQuery`] that [`query_prepared`] later turns into a concrete
//! `Query` for one index with a single `O(1)` vector write (the
//! `Δ·u_{row(i)}` term), and [`recover_prepared`] decodes with no matvec
//! at all (just a subtract-and-round over `w` cells).
//!
//! # Design / architecture
//!
//! `PreparedQuery` stores `(s, e, b0=sA+e, c=s·H)`. Storing `e` alongside
//! `b0` (rather than only `b0`) is what makes [`repair_prepared`] cheap:
//! after [`crate::patch_hint`] moves `H[:,x]` by `γ·A[:,row(j)]`, the
//! matching change to `c[x] = s·H[:,x]` is `γ·(s·A^T[row(j)])`, and
//! `s·A^T[row(j)] = b0[row(j)] - e[row(j)]` exactly (since `b0 = sA+e`) —
//! an `O(1)` lookup instead of an `O(n)` dot product.
//!
//! `query_prepared` consumes a `PreparedQuery` **by value**: once issued,
//! its `s`/`e`/`b0` are no longer needed (only `c` and the target index
//! are, for [`recover_prepared`]), so they are dropped rather than kept
//! alive — the resulting [`PreparedState`] is smaller than the
//! `PreparedQuery` it came from.
//!
//! # Complexity
//!
//! `prepare`: `Θ(ρ·n)` (secret/error sampling + `b0`) `+ Θ(n·ω)` (`c`).
//! `query_prepared`: `O(1)`. `recover_prepared`: `Θ(w)`. `repair_prepared`:
//! `O(1)` per delta.
//!
//! # Related files
//!
//! - [`crate::pir`] — the on-the-fly `query`/`recover` this amortises,
//!   and `expand_query_vector`, reused here for `b0`.
//! - [`crate::patch`] — `patch_hint`'s Eq. (2) update, whose effect on `c`
//!   `repair_prepared` mirrors.

use crate::arith;
use crate::error::LweError;
use crate::matvec::column_dot_accumulate;
use crate::patch::CellDelta;
use crate::pir::{Answer, Hint, PublicMatrix, PublicParams, Query, expand_query_vector};
use crate::scheme::LweScheme;

/// A precomputed query, not yet bound to a record index.
///
/// Holds `e` (needed to cheaply repair `c` after a hint patch — see the
/// module docs) alongside the two products `b0=sA+e` and `c=s·H` that make
/// issuing and decoding cheap. The secret `s` itself is used only to
/// compute `b0`/`c` in [`prepare`] and is not retained: every later
/// operation (`query_prepared`, `recover_prepared`, `repair_prepared`)
/// needs only `e`, `b0`, and `c`.
#[derive(Clone, Debug)]
pub struct PreparedQuery {
    error: Vec<u32>,
    b0: Vec<u32>,
    c: Vec<u32>,
}

/// The state [`query_prepared`] produces: the decode material `c` for the
/// slot that was just issued, and the index it was bound to.
#[derive(Clone, Debug)]
pub struct PreparedState {
    c: Vec<u32>,
    index: u32,
}

/// Sample a fresh `(s,e)` and compute `b0=sA+e` and `c=s·H` — the
/// FrodoPIR Fig. 1 precompute, independent of which record will later be
/// queried.
///
/// # Complexity
///
/// `Θ(ρ·n)` for `b0`, `Θ(n·ω)` for `c`.
pub fn prepare<S: LweScheme, R: rand::CryptoRng + ?Sized>(
    params: &PublicParams<S>,
    a: &PublicMatrix,
    hint: &Hint,
    rng: &mut R,
) -> PreparedQuery {
    let n = params.config().lwe_dim() as usize;
    let rho = params.layout().rows() as usize;
    let mut secret = vec![0u32; n];
    S::sample_secret(rng, &mut secret);
    let mut error = vec![0u32; rho];
    S::sample_error(rng, &mut error);

    let b0 = expand_query_vector(a, &secret, &error);
    let mut c = vec![0u32; hint.cols() as usize];
    // `hint.as_slice()` is column-major (S9): `ω` columns of `n` entries,
    // exactly `column_dot_accumulate`'s shape, with one column per `c[j]`.
    column_dot_accumulate(&mut c, hint.as_slice(), &secret);

    PreparedQuery { error, b0, c }
}

/// Bind a [`PreparedQuery`] to record `index`: `qu = b0 + Δ·u_{row(i)}`,
/// an `O(1)` write. Consumes `prepared` — its `e` is no longer needed once
/// issued (only `c` and the target index carry over, into
/// [`PreparedState`]).
///
/// # Errors
///
/// [`LweError::IndexOutOfRange`] if `index >= params.layout().num_records()`.
pub fn query_prepared<S: LweScheme>(
    params: &PublicParams<S>,
    prepared: PreparedQuery,
    index: u32,
) -> Result<(Query, PreparedState), LweError> {
    let num_records = params.layout().num_records();
    if index >= num_records {
        return Err(LweError::IndexOutOfRange {
            what: "record index",
            index,
            bound: num_records,
        });
    }
    let PreparedQuery { mut b0, c, .. } = prepared;
    let row = params.layout().row(index) as usize;
    b0[row] = b0[row].wrapping_add(params.config().delta());
    Ok((Query { qu: b0 }, PreparedState { c, index }))
}

/// Decode an answer using a [`PreparedState`]'s cached `c`: `v =
/// ⌊(ans-c)[cols(i)]⌉_p`, with no matvec at all.
///
/// # Errors
///
/// [`LweError::IndexOutOfRange`] if `st`'s index is out of range for
/// `params`; [`LweError::VectorLengthMismatch`] if `ans`'s length, or the
/// prepared decode material's length, does not match
/// `params.layout().cols()`.
///
/// # Complexity
///
/// `Θ(w)`.
pub fn recover_prepared<S: LweScheme>(
    params: &PublicParams<S>,
    st: &PreparedState,
    ans: &Answer,
) -> Result<Vec<u32>, LweError> {
    let num_records = params.layout().num_records();
    if st.index >= num_records {
        return Err(LweError::IndexOutOfRange {
            what: "record index",
            index: st.index,
            bound: num_records,
        });
    }
    let cols = params.layout().cols() as usize;
    if st.c.len() != cols {
        return Err(LweError::VectorLengthMismatch {
            what: "prepared decode material",
            expected: cols,
            got: st.c.len(),
        });
    }
    if ans.as_slice().len() != cols {
        return Err(LweError::VectorLengthMismatch {
            what: "answer",
            expected: cols,
            got: ans.as_slice().len(),
        });
    }

    let cols_range = params.layout().record_cols(st.index);
    let pb = params.config().plaintext_bits();
    let ans_slice = ans.as_slice();
    let out = (cols_range.start as usize..cols_range.end as usize)
        .map(|x| arith::round_q_to_p(ans_slice[x].wrapping_sub(st.c[x]), pb))
        .collect();
    Ok(out)
}

/// Repair a still-queued [`PreparedQuery`]'s `c` after the same changes a
/// [`crate::patch_hint`] call applied to the hint, using the `c[x] +=
/// γ·(b0[row(j)]-e[row(j)])` identity (module docs).
///
/// # Constraints
///
/// `deltas` must already be valid for `params`'s layout — e.g. the same
/// slice just passed to a preceding [`crate::patch_hint`] call, which
/// validates every `(record,cell)` pair before applying any of them. This
/// function does not re-validate: it is meant to run once per queued
/// prepared pair, immediately after the one `patch_hint` validation, not
/// as an independent boundary. An out-of-range `record`/`cell` is an
/// internal-invariant violation (panics via indexing), not caller input.
///
/// # Complexity
///
/// `O(deltas.len())`.
pub fn repair_prepared<S: LweScheme>(
    params: &PublicParams<S>,
    prepared: &mut PreparedQuery,
    deltas: &[CellDelta],
) {
    for d in deltas {
        if d.delta == 0 {
            continue;
        }
        let row = params.layout().row(d.record) as usize;
        let col = params.layout().col(d.record, d.cell) as usize;
        // sA^T[row] = b0[row] - e[row], exact since b0 = sA + e.
        let clean = prepared.b0[row].wrapping_sub(prepared.error[row]);
        prepared.c[col] = prepared.c[col].wrapping_add(clean.wrapping_mul(d.delta as u32));
    }
}

// Also tested in `crates/rrpir-lwe/tests/prepared.rs` (behavioral
// equivalence with on-the-fly `query`/`recover`, both schemes) and
// `crates/rrpir-lwe/tests/validation.rs` (the `LweError` path), both of
// which use only this module's public API.

#[cfg(test)]
mod tests {
    //! `prepare`'s `c = s·H` pinned against an independent, from-scratch
    //! **row-major** computation of the same `H` -- proves S9's
    //! column-major storage is consistent with the paper's math (`c[j] =
    //! <s, H[:,j]>`) end to end. `c` is a private field, so only a
    //! same-module test can check its exact value; the integration tests
    //! above only observe it indirectly, through `recover_prepared`'s
    //! rounded decode.

    use super::*;
    use crate::layout::Layout;
    use crate::pir::{Database, LweConfig, compute_hint, expand_public_matrix};
    use crate::scheme::Frodo;
    use rand::SeedableRng;
    use rand_chacha::ChaCha20Rng;

    #[test]
    fn prepare_c_matches_naive_row_major_hint() {
        let layout = Layout::new(9, 4, 1).unwrap();
        let lwe_dim = 11u32;
        let config = LweConfig::new(lwe_dim, 8).unwrap();
        let records: Vec<u32> = (0..36u32).map(|x| (x * 7 + 1) % 200).collect();
        let db = Database::from_records(layout, &records, 8).unwrap();
        let params = PublicParams::<Frodo>::new(config, layout, [0x44; 32]);
        let matrix = expand_public_matrix(&params);
        let hint = compute_hint(&params, &matrix, &db);

        // Reconstruct the secret `prepare` will sample: same scheme, same
        // seed, same call order (`sample_secret` then `sample_error`, see
        // `prepare` above) -- so an identically-seeded RNG yields the same
        // `s` independently of `prepare`'s own (separately seeded) call.
        let seed = [0x77u8; 32];
        let mut secret = vec![0u32; lwe_dim as usize];
        Frodo::sample_secret(&mut ChaCha20Rng::from_seed(seed), &mut secret);

        // Independent row-major `H[k][j] = Σ_r A^T[r][k]·D[r][j]`, built
        // from `matrix`/`db` directly -- not from `hint.as_slice()`, which
        // is column-major storage (S9).
        let n = lwe_dim as usize;
        let cols = layout.cols() as usize;
        let rows = layout.rows() as usize;
        let a_t = matrix.as_slice();
        let cells = db.cells();
        let mut h_naive = vec![0u32; n * cols];
        for r in 0..rows {
            for k in 0..n {
                let aik = a_t[r * n + k];
                for j in 0..cols {
                    let idx = k * cols + j;
                    h_naive[idx] = h_naive[idx].wrapping_add(aik.wrapping_mul(cells[r * cols + j]));
                }
            }
        }
        let c_expected: Vec<u32> = (0..cols)
            .map(|j| {
                (0..n).fold(0u32, |acc, k| {
                    acc.wrapping_add(secret[k].wrapping_mul(h_naive[k * cols + j]))
                })
            })
            .collect();

        let prepared = prepare(&params, &matrix, &hint, &mut ChaCha20Rng::from_seed(seed));
        assert_eq!(prepared.c, c_expected);
    }
}
