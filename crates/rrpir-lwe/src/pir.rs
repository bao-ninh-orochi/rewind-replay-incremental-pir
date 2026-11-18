// PORTED-FROM: IKPIR crates/ikpir-common/src/backend/frodo/backend.rs @ fcfb2b5 (Apache-2.0)
// The near-identical crates/ikpir-common/src/backend/simple/backend.rs is
// the second reference confirming this unification is faithful to both
// backends. Changed: FrodoPIR's `(n_rows, row_width)` and SimplePIR's
// reshape (`k`, `reshape_rows`, `reshape_row_width`) are replaced by one
// `Layout` (`crate::layout`), so `compute_hint`/`answer`/`recover` are
// each written once instead of twice; `recover` reads only `cols(i)` via
// `column_dot_accumulate` (S9: column-major `H`, so a column window is a
// contiguous sub-range with no separate windowed kernel needed) instead of
// decoding the whole row and slicing afterward (IKPIR's `client_decode`
// always materializes the full row); `compute_hint` accumulates directly
// into column-major storage (S9), unlike IKPIR's row-major hint; the
// query-vector loop from IKPIR's `sample_slot` is factored out as
// `expand_query_vector`, shared with `prepared::prepare`.

//! `Setup` / `Query` / `Answer` / `Recover` (paper Fig. 3, §4.1) — the one
//! engine both `Frodo` and `Simple` instantiate.
//!
//! # Purpose
//!
//! Implements the offline and online phases of the updatable index PIR's
//! base construction, minus the four algorithms specific to the update
//! layer (`DBMutation`, `StalenessUpdate`, `Rewind`, `Replay` — those are
//! `rrpir-uipir`'s job; nothing here knows a database ever changes after
//! `Setup`, except through the entry-level patch in [`crate::patch`]).
//!
//! # Design / architecture
//!
//! - **Orientation** (§4.1 footnote): `A` is expanded *column by column*
//!   from the seed and stored transposed as [`PublicMatrix`]
//!   (`ρ×n`, row `r` = column `r` of `A`), so `Query`'s `⟨s,A^T[r]⟩`
//!   accesses are row-contiguous and extending `ρ` never invalidates
//!   earlier rows (Remark 5.3, [`PublicMatrix::extend_to`]).
//! - **`Database` is `D` itself**, flat row-major `ρ×ω`, zero-padded
//!   beyond the last record. Because a record's flat window
//!   `[i·w,(i+1)·w)` coincides with its `(row(i),cols(i))` position for
//!   every `ℓ` (proved in [`crate::layout`]'s module docs),
//!   `Database::from_records` is a plain slice copy — no reshape code
//!   exists in this crate.
//! - **`Hint` is `H` stored column-major** (S9): `ω` contiguous `n`-entry
//!   columns, rather than `n` contiguous `ω`-entry rows. Every operation on
//!   `H` either writes or reads whole columns — [`crate::patch_hint`]'s
//!   Eq. (2) update moves one column per changed cell, [`recover`] reads
//!   the `w` columns `cols(i)`, [`crate::prepared::prepare`]'s `c=s·H`
//!   reads all `ω` — and none ever needs a *row* of `H`, so this transpose
//!   makes every one of them a contiguous access with nothing to lose.
//! - **One generic implementation.** `setup`/`query`/`answer`/`recover`
//!   are written once, parameterised by `S: LweScheme`; `Frodo`
//!   (`ℓ=1`) and `Simple` (`ℓ>1`, packing several records per row) are
//!   both just instantiations, matching the paper's Fig. 3 stating both
//!   schemes in one figure.
//! - **`answer` needs no `S` or `PublicParams`** — `ans=qu·D` is pure
//!   linear algebra over the database alone (paper §4.1: "the answer is
//!   linear"), which is why its signature carries no scheme parameter.
//!
//! # Complexity
//!
//! `setup`: `Θ(ρ·n·ω)` (the dominant cost; `setup_parallel` splits it
//! across cores, bit-identically). `query`: `Θ(ρ·n)`. `answer`: `Θ(ρ·ω)`.
//! `recover`: `Θ(n·w)` (only `cols(i)`, not the full row — see the
//! crate-internal `matvec` module).
//!
//! # Related files
//!
//! - [`crate::layout`] — `Layout`, the `ρ×ω` shape.
//! - [`crate::scheme`] — `LweScheme`, `Frodo`, `Simple`.
//! - `sampler` (crate-internal) — matrix expansion and secret/error sampling.
//! - `matvec` (crate-internal) — `matvec_accumulate` (`answer`'s row-major
//!   `D`) and `column_dot_accumulate` (`recover`'s and `prepare`'s
//!   column-major `H`).
//! - [`crate::prepared`] — the precomputed-query variant of this module's
//!   algorithms (FrodoPIR Fig. 1).
//! - [`crate::patch`] — the entry-level hint patch (Eq. (2)).

use crate::arith;
use crate::error::LweError;
use crate::layout::Layout;
use crate::matvec::{column_dot_accumulate, matvec_accumulate};
use crate::noise;
use crate::parallel;
use crate::patch::CellDelta;
use crate::sampler;
use crate::scheme::LweScheme;
use std::marker::PhantomData;

/// The 32-byte public seed `β` a [`PublicMatrix`] is expanded from.
pub type Seed = [u8; 32];

/// Draw a fresh random [`Seed`] from `rng` (production: `rng =
/// &mut rand::rng()`; a fresh seed is sampled once per [`setup`] call).
pub fn random_seed<R: rand::CryptoRng + ?Sized>(rng: &mut R) -> Seed {
    let mut seed = [0u8; 32];
    rng.fill_bytes(&mut seed);
    seed
}

/// LWE dimension `n` and plaintext width `plaintext_bits` — the two knobs
/// every operation in this crate needs, independent of database shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LweConfig {
    lwe_dim: u32,
    plaintext_bits: u32,
}

impl LweConfig {
    /// Build a config, validating both fields.
    ///
    /// # Errors
    ///
    /// [`LweError::ZeroLweDim`] if `lwe_dim == 0`;
    /// [`LweError::PlaintextBitsOutOfRange`] if `plaintext_bits` is not in
    /// `1..=`[`noise::MAX_PLAINTEXT_BITS`].
    pub fn new(lwe_dim: u32, plaintext_bits: u32) -> Result<Self, LweError> {
        if lwe_dim == 0 {
            return Err(LweError::ZeroLweDim);
        }
        if plaintext_bits == 0 || plaintext_bits > noise::MAX_PLAINTEXT_BITS {
            return Err(LweError::PlaintextBitsOutOfRange {
                got: plaintext_bits,
                max: noise::MAX_PLAINTEXT_BITS,
            });
        }
        Ok(Self {
            lwe_dim,
            plaintext_bits,
        })
    }

    /// `n`, the LWE dimension.
    pub fn lwe_dim(&self) -> u32 {
        self.lwe_dim
    }

    /// `plaintext_bits`, `log2(p)`.
    pub fn plaintext_bits(&self) -> u32 {
        self.plaintext_bits
    }

    /// `p = 2^plaintext_bits`, the plaintext modulus.
    pub fn plaintext_modulus(&self) -> u32 {
        1u32 << self.plaintext_bits
    }

    /// `Δ = ⌊q/p⌋ = 2^(32-plaintext_bits)` — the image of `1 ∈ Z_p` under
    /// `arith::lift_p_to_q` (crate-internal).
    pub fn delta(&self) -> u32 {
        arith::lift_p_to_q(1, self.plaintext_bits)
    }
}

/// The public description of one deployment: `(n, plaintext_bits)`, the
/// database's [`Layout`], and the [`Seed`] `A` is expanded from.
///
/// Everything a client needs to build queries and decode answers, except
/// the [`Hint`] itself (shipped separately, since it is `Θ(n·ω)` while
/// this is `O(1)`).
#[derive(Clone, Debug)]
pub struct PublicParams<S> {
    config: LweConfig,
    layout: Layout,
    seed: Seed,
    _scheme: PhantomData<S>,
}

impl<S: LweScheme> PublicParams<S> {
    /// Assemble public params from their three independent pieces — the
    /// entry point a client uses to reconstruct `PublicParams` from a
    /// wire-received `(config, layout, seed)` triple, without running
    /// [`setup`] (which additionally requires the [`Database`] only the
    /// server holds).
    pub fn new(config: LweConfig, layout: Layout, seed: Seed) -> Self {
        Self {
            config,
            layout,
            seed,
            _scheme: PhantomData,
        }
    }

    /// The `(n, plaintext_bits)` config.
    pub fn config(&self) -> LweConfig {
        self.config
    }

    /// The database's `ρ×ω` shape.
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// The 32-byte seed `A` is expanded from.
    pub fn seed(&self) -> Seed {
        self.seed
    }

    /// The same params under a different [`Layout`] (same `config`/`seed`)
    /// — used when the database's row capacity grows (Remark 5.3) without
    /// changing `n`, `plaintext_bits`, or the seed.
    pub fn with_layout(&self, layout: Layout) -> Self {
        Self {
            config: self.config,
            layout,
            seed: self.seed,
            _scheme: PhantomData,
        }
    }
}

/// The public matrix, stored transposed: row-major `ρ×n`, row `r` =
/// `A^T[r]` = column `r` of `A` = ChaCha20 keystream words
/// `[r·n,(r+1)·n)` under the deployment's seed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicMatrix {
    a_t: Vec<u32>,
    rows: u32,
    lwe_dim: u32,
}

impl PublicMatrix {
    /// Rows currently held (`ρ` at the time of expansion, or after the
    /// last [`extend_to`](Self::extend_to)).
    pub fn rows(&self) -> u32 {
        self.rows
    }

    /// `n`, the LWE dimension (row width).
    pub fn lwe_dim(&self) -> u32 {
        self.lwe_dim
    }

    /// The flat row-major `ρ×n` buffer.
    pub fn as_slice(&self) -> &[u32] {
        &self.a_t
    }

    /// Row `r` (`A^T[r]`, length `n`).
    ///
    /// # Constraints
    ///
    /// Panics if `r >= self.rows()` — an internal invariant every caller
    /// in this crate upholds by deriving `r` from the same
    /// [`PublicParams`] the matrix was expanded from.
    pub(crate) fn row(&self, r: u32) -> &[u32] {
        let n = self.lwe_dim as usize;
        let start = r as usize * n;
        &self.a_t[start..start + n]
    }

    /// Grow to `params.layout().rows()` rows by sampling only the *new*
    /// keystream words (Remark 5.3: the existing rows are an exact prefix
    /// of the longer stream, so they are never recomputed). A no-op if
    /// `params` does not ask for more rows than this matrix already has.
    ///
    /// # Constraints
    ///
    /// Debug-only assertion that `params.config().lwe_dim()` matches this
    /// matrix's `lwe_dim` — growing a matrix under a different LWE
    /// dimension is nonsensical and never done by this crate's own code.
    pub fn extend_to<S: LweScheme>(&mut self, params: &PublicParams<S>) {
        let target_rows = params.layout().rows();
        if target_rows <= self.rows {
            return;
        }
        debug_assert_eq!(
            params.config().lwe_dim(),
            self.lwe_dim,
            "extend_to: lwe_dim must match the matrix being extended"
        );
        let n = self.lwe_dim as usize;
        let extra_rows = (target_rows - self.rows) as usize;
        let word_offset = self.rows as usize * n;
        let extra =
            sampler::sample_public_matrix_from(&params.seed(), word_offset as u128, extra_rows * n);
        self.a_t.extend(extra);
        self.rows = target_rows;
    }
}

/// The server-held processed database `D ∈ [0,p)^{ρ×ω}` (paper §4.1):
/// flat, row-major, zero-padded beyond the last record.
#[derive(Clone, Debug)]
pub struct Database {
    layout: Layout,
    cells: Vec<u32>,
}

impl Database {
    /// Build a database from `N̂·w` record-major cells (`records[i*w+κ]` =
    /// cell `κ` of record `i`), validating every cell is `< 2^plaintext_bits`.
    ///
    /// Because record `i`'s flat window coincides with its `(row(i),
    /// cols(i))` position for every `ℓ` ([`crate::layout`]'s module docs),
    /// this is a plain zero-padded copy — no reshape.
    ///
    /// # Errors
    ///
    /// [`LweError::PlaintextBitsOutOfRange`] if `plaintext_bits` is not in
    /// `1..=`[`noise::MAX_PLAINTEXT_BITS`];
    /// [`LweError::RecordsLengthMismatch`] if `records.len() !=
    /// layout.num_records() * layout.record_cells()`;
    /// [`LweError::CellOutOfRange`] if any cell is `>= 2^plaintext_bits`.
    pub fn from_records(
        layout: Layout,
        records: &[u32],
        plaintext_bits: u32,
    ) -> Result<Self, LweError> {
        if plaintext_bits == 0 || plaintext_bits > noise::MAX_PLAINTEXT_BITS {
            return Err(LweError::PlaintextBitsOutOfRange {
                got: plaintext_bits,
                max: noise::MAX_PLAINTEXT_BITS,
            });
        }
        let expected = layout.num_records() as usize * layout.record_cells() as usize;
        if records.len() != expected {
            return Err(LweError::RecordsLengthMismatch {
                expected,
                got: records.len(),
            });
        }
        let modulus = 1u32 << plaintext_bits;
        if let Some(&value) = records.iter().find(|&&v| v >= modulus) {
            return Err(LweError::CellOutOfRange { value, modulus });
        }
        let mut cells = vec![0u32; layout.total_cells()];
        cells[..records.len()].copy_from_slice(records);
        Ok(Self { layout, cells })
    }

    /// An all-zero database at `layout`'s shape (every cell `0`).
    pub fn zeroed(layout: Layout) -> Self {
        let cells = vec![0u32; layout.total_cells()];
        Self { layout, cells }
    }

    /// The database's `ρ×ω` shape.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The flat row-major `ρ×ω` cell buffer.
    pub fn cells(&self) -> &[u32] {
        &self.cells
    }

    /// Record `i`'s `w` cells.
    ///
    /// # Constraints
    ///
    /// Panics if `i >= layout.num_records()`. This is an internal
    /// invariant, not a caller-input boundary — the validated public entry
    /// point for an untrusted index is [`query`], which returns
    /// [`LweError::IndexOutOfRange`] instead of panicking.
    pub fn record(&self, i: u32) -> &[u32] {
        assert!(
            i < self.layout.num_records(),
            "record index {i} out of range (num_records={})",
            self.layout.num_records()
        );
        &self.cells[self.layout.record_range(i)]
    }

    /// Mutable access to record `i`'s `w` cells. Caller keeps cells `<p`
    /// (not re-checked here — [`Database::from_records`] is the validated
    /// boundary; this accessor is for a server that has already validated
    /// a mutation upstream, e.g. `rrpir-uipir`'s `DBMutation`).
    ///
    /// # Constraints
    ///
    /// Panics if `i >= layout.num_records()` (see [`Database::record`]).
    pub fn record_mut(&mut self, i: u32) -> &mut [u32] {
        assert!(
            i < self.layout.num_records(),
            "record index {i} out of range (num_records={})",
            self.layout.num_records()
        );
        let range = self.layout.record_range(i);
        &mut self.cells[range]
    }

    /// Append zero-filled rows so the layout's row count becomes `rows`
    /// (Remark 5.3, "growth without a new hint": the appended cells are
    /// zero, so [`compute_hint`] over them contributes nothing — an
    /// insert into a newly-available row is then a [`crate::patch_hint`]
    /// call, not a new [`setup`]).
    ///
    /// # Errors
    ///
    /// [`LweError::RowsMustNotShrink`] if `rows < self.layout().rows()`.
    pub fn grow_rows(&mut self, rows: u32) -> Result<(), LweError> {
        if rows < self.layout.rows() {
            return Err(LweError::RowsMustNotShrink {
                current: self.layout.rows(),
                requested: rows,
            });
        }
        let new_layout = self.layout.with_rows(rows)?;
        self.cells.resize(new_layout.total_cells(), 0);
        self.layout = new_layout;
        Ok(())
    }
}

/// The hint `H = A·D ∈ Z_q^{n×ω}` (paper §4.1), stored **column-major**
/// (S9): `as_slice()[j·n+k] = H[k][j]`, so column `j` is the contiguous
/// slice `[j·n,(j+1)·n)`. See the module docs for why (Eq. (2) writes one
/// column per changed cell, `recover` reads `w` columns, neither ever
/// reads a row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    data: Vec<u32>,
    lwe_dim: u32,
    cols: u32,
}

impl Hint {
    /// `n`, the number of rows.
    pub fn lwe_dim(&self) -> u32 {
        self.lwe_dim
    }

    /// `ω`, the number of columns.
    pub fn cols(&self) -> u32 {
        self.cols
    }

    /// The flat **column-major** buffer: `ω` columns of `n` entries each,
    /// `as_slice()[j·n+k] = H[k][j]` (S9).
    pub fn as_slice(&self) -> &[u32] {
        &self.data
    }

    /// Column `j` (`H[:,j]`, length `n`): the entries [`crate::patch_hint`]'s
    /// Eq. (2) update writes for one changed cell, and the entries
    /// [`recover`] reads for one output cell — always contiguous, which is
    /// the point of storing `H` column-major (see the module docs).
    ///
    /// # Constraints
    ///
    /// Panics if `j >= self.cols()` — an internal invariant every caller in
    /// this crate upholds by deriving `j` from the same validated
    /// [`crate::Layout`] the hint was built from (the same convention
    /// `PublicMatrix::row` uses for row indices).
    pub fn column(&self, j: u32) -> &[u32] {
        let n = self.lwe_dim as usize;
        let start = j as usize * n;
        &self.data[start..start + n]
    }

    /// Mutable access to the flat buffer — used by [`crate::patch_hint`].
    pub(crate) fn data_mut(&mut self) -> &mut [u32] {
        &mut self.data
    }
}

/// A client query `qu = sA + e + Δ·u_{row(i)}` (paper Fig. 3), length `ρ`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub(crate) qu: Vec<u32>,
}

impl Query {
    /// The query vector, length `ρ`.
    pub fn as_slice(&self) -> &[u32] {
        &self.qu
    }
}

/// The client-held secret state `st = (s, i)` a [`query`] produces and the
/// matching [`recover`] consumes. Never put on the wire.
///
/// Besides `s` it keeps `sA` (length `ρ`, the query *without* its error
/// and without the `Δ·u_{row(i)}` term): [`recover_lazy`] needs it to apply
/// the staleness correction on the secret side, `(sA)·F`, instead of
/// rewinding the answer with the public `qu·F` (audit E1). It costs `ρ`
/// words and `ρ` wrapping subtractions at [`query`] time, against the
/// `Θ(ρ·n)` the query already spends. Like `s`, it is secret.
#[derive(Clone, Debug)]
pub struct QueryState {
    secret: Vec<u32>,
    sa: Vec<u32>,
    index: u32,
}

/// The server's response `ans = qu·D` (paper Fig. 3), length `ω`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    ans: Vec<u32>,
}

impl Answer {
    /// The answer vector, length `ω`.
    pub fn as_slice(&self) -> &[u32] {
        &self.ans
    }

    /// Mutable access to the answer vector (`rrpir-uipir`'s `Rewind`
    /// subtracts `qu·F` from it in place before it reaches [`recover`]).
    pub fn as_mut_slice(&mut self) -> &mut [u32] {
        &mut self.ans
    }
}

/// The bundle [`setup`] produces: everything the server keeps, plus the
/// public params every client needs.
#[derive(Debug)]
pub struct Setup<S> {
    /// Public params (config, layout, seed) — shipped to every client.
    pub params: PublicParams<S>,
    /// The expanded public matrix `A^T`.
    pub matrix: PublicMatrix,
    /// The processed database `D`.
    pub db: Database,
    /// The hint `H = A·D` — shipped to every client once.
    pub hint: Hint,
}

/// `qu[r] = ⟨s, A^T[r]⟩ + e[r]` for every row `r`, i.e. `error + A·secret`
/// (the public half of a query, before the `Δ·u_{row(i)}` term).
///
/// Shared by [`query`] (used once) and [`crate::prepared::prepare`] (cached
/// as `b0`), so the two paths cannot diverge.
///
/// # Complexity
///
/// `Θ(ρ·n)` wrapping multiply-adds.
pub(crate) fn expand_query_vector(a: &PublicMatrix, secret: &[u32], error: &[u32]) -> Vec<u32> {
    let n = secret.len();
    let mut out = error.to_vec();
    for (r, out_r) in out.iter_mut().enumerate() {
        let row = a.row(r as u32);
        let mut acc = *out_r;
        for k in 0..n {
            acc = acc.wrapping_add(row[k].wrapping_mul(secret[k]));
        }
        *out_r = acc;
    }
    out
}

/// `Setup(DB) → (D, hint)` (paper Fig. 3), single-threaded reference.
///
/// Lays `db` out (already done by the caller via [`Database::from_records`]
/// / [`Database::zeroed`]), expands `A^T` from a fresh [`Seed`], and
/// computes `H = A·D`.
///
/// # Complexity
///
/// `Θ(ρ·n·ω)` — the dominant one-time cost.
pub fn setup<S: LweScheme>(
    config: LweConfig,
    db: Database,
    seed: Seed,
) -> Result<Setup<S>, LweError> {
    let layout = *db.layout();
    let params = PublicParams::new(config, layout, seed);
    let matrix = expand_public_matrix(&params);
    let hint = compute_hint(&params, &matrix, &db);
    Ok(Setup {
        params,
        matrix,
        db,
        hint,
    })
}

/// Multi-threaded twin of [`setup`] — bit-identical output (tested), for
/// bench preambles and any non-measured path.
pub fn setup_parallel<S: LweScheme>(
    config: LweConfig,
    db: Database,
    seed: Seed,
) -> Result<Setup<S>, LweError> {
    let layout = *db.layout();
    let params = PublicParams::new(config, layout, seed);
    let matrix = expand_public_matrix_parallel(&params);
    let hint = compute_hint_parallel(&params, &matrix, &db);
    Ok(Setup {
        params,
        matrix,
        db,
        hint,
    })
}

/// Expand `A^T` from `params`'s seed and layout (single-threaded
/// reference).
pub fn expand_public_matrix<S: LweScheme>(params: &PublicParams<S>) -> PublicMatrix {
    let rows = params.layout().rows();
    let lwe_dim = params.config().lwe_dim();
    let a_t = sampler::sample_public_matrix(&params.seed(), rows, lwe_dim);
    PublicMatrix { a_t, rows, lwe_dim }
}

/// Multi-threaded twin of [`expand_public_matrix`] — bit-identical output.
pub fn expand_public_matrix_parallel<S: LweScheme>(params: &PublicParams<S>) -> PublicMatrix {
    let rows = params.layout().rows();
    let lwe_dim = params.config().lwe_dim();
    let a_t = sampler::sample_public_matrix_parallel(&params.seed(), rows, lwe_dim);
    PublicMatrix { a_t, rows, lwe_dim }
}

/// `H[k][x] = Σ_r A^T[r][k]·D[r][x]` (paper §4.1: `H = A·D`), accumulated
/// directly into [`Hint`]'s column-major storage (S9): for each database
/// row `r` and each column `j`, `H^T[j][:] += D[r][j]·A^T[r][:]`, a
/// contiguous `n`-entry axpy. The `r`-outer loop order matches the
/// row-major kernel this replaces, so every output entry accumulates the
/// same terms in the same order — the values are exactly `A·D`, only the
/// storage is transposed. Single-threaded reference.
///
/// # Complexity
///
/// `Θ(ρ·n·ω)` wrapping multiply-add.
pub fn compute_hint<S: LweScheme>(
    params: &PublicParams<S>,
    a: &PublicMatrix,
    db: &Database,
) -> Hint {
    let n = params.config().lwe_dim() as usize;
    let cols = params.layout().cols() as usize;
    let rows = params.layout().rows() as usize;
    debug_assert!(
        a.rows() as usize >= rows,
        "public matrix has too few rows for this layout"
    );
    debug_assert!(
        db.cells().len() >= rows * cols,
        "database has too few cells for this layout"
    );

    // Column-major: `data[j*n+k] = H[k][j]`.
    let mut data = vec![0u32; n * cols];
    let a_t = a.as_slice();
    let cells = db.cells();
    for r in 0..rows {
        let a_row = &a_t[r * n..(r + 1) * n];
        let d_row = &cells[r * cols..(r + 1) * cols];
        for (j, &dij) in d_row.iter().enumerate() {
            let h_col = &mut data[j * n..(j + 1) * n];
            for (h, &aik) in h_col.iter_mut().zip(a_row) {
                *h = h.wrapping_add(aik.wrapping_mul(dij));
            }
        }
    }
    Hint {
        data,
        lwe_dim: n as u32,
        cols: cols as u32,
    }
}

/// Multi-threaded twin of [`compute_hint`] — bit-identical output
/// (tested): `H` splits into disjoint **column** bands (S9: column-major
/// storage), each worker running the reference's `r,j,k` loop nest
/// restricted to its band, so every output entry accumulates the same
/// terms in the same order as the reference.
///
/// Falls back to [`compute_hint`] on a single core or below the
/// crate-internal `parallel::PAR_MIN_HINT_MACS` threshold.
pub fn compute_hint_parallel<S: LweScheme>(
    params: &PublicParams<S>,
    a: &PublicMatrix,
    db: &Database,
) -> Hint {
    let n = params.config().lwe_dim() as usize;
    let cols = params.layout().cols() as usize;
    let rows = params.layout().rows() as usize;
    let macs = rows as u64 * n as u64 * cols as u64;
    let threads = parallel::setup_threads();
    if threads <= 1 || macs < parallel::PAR_MIN_HINT_MACS {
        return compute_hint(params, a, db);
    }

    debug_assert!(
        a.rows() as usize >= rows,
        "public matrix has too few rows for this layout"
    );
    debug_assert!(
        db.cells().len() >= rows * cols,
        "database has too few cells for this layout"
    );

    // Column-major: `data[j*n+k] = H[k][j]`. Bands are whole columns
    // (`unit = n`), so each worker owns a disjoint, contiguous run of
    // columns — the column-major analogue of the old row-band split.
    let mut data = vec![0u32; n * cols];
    let a_t = a.as_slice();
    let cells = db.cells();
    let chunk = parallel::balanced_chunk_len(data.len(), n, threads);
    parallel::par_chunks_mut(&mut data, chunk, |offset, band| {
        let j0 = offset / n;
        debug_assert_eq!(band.len() % n, 0, "band must be whole hint columns");
        let band_cols = band.len() / n;
        for r in 0..rows {
            let a_row = &a_t[r * n..(r + 1) * n];
            let d_row = &cells[r * cols + j0..r * cols + j0 + band_cols];
            for (j, &dij) in d_row.iter().enumerate() {
                let h_col = &mut band[j * n..(j + 1) * n];
                for (h, &aik) in h_col.iter_mut().zip(a_row) {
                    *h = h.wrapping_add(aik.wrapping_mul(dij));
                }
            }
        }
    });
    Hint {
        data,
        lwe_dim: n as u32,
        cols: cols as u32,
    }
}

/// `Query(i) → (qu, st)` (paper Fig. 3): sample `s←χ_s^n`, `e←χ_e^ρ`,
/// output `qu = sA + e + Δ·u_{row(i)}` and `st = (s,i)`.
///
/// Never reads the database — "Query never sees the database" (§3.1): the
/// same `qu` can be [`answer`]ed against any state of `D` sharing this
/// layout ([`independence`](crate) tests this directly).
///
/// # Errors
///
/// [`LweError::IndexOutOfRange`] if `index >= params.layout().num_records()`.
///
/// # Complexity
///
/// `Θ(ρ·n)`.
pub fn query<S: LweScheme, R: rand::CryptoRng + ?Sized>(
    params: &PublicParams<S>,
    a: &PublicMatrix,
    index: u32,
    rng: &mut R,
) -> Result<(Query, QueryState), LweError> {
    let num_records = params.layout().num_records();
    if index >= num_records {
        return Err(LweError::IndexOutOfRange {
            what: "record index",
            index,
            bound: num_records,
        });
    }
    let n = params.config().lwe_dim() as usize;
    let rho = params.layout().rows() as usize;
    let mut secret = vec![0u32; n];
    S::sample_secret(rng, &mut secret);
    let mut error = vec![0u32; rho];
    S::sample_error(rng, &mut error);

    let mut qu = expand_query_vector(a, &secret, &error);
    // sA = (sA + e) - e, exact in Z_q; kept for `recover_lazy`.
    let sa: Vec<u32> = qu
        .iter()
        .zip(&error)
        .map(|(b, e)| b.wrapping_sub(*e))
        .collect();
    let row = params.layout().row(index) as usize;
    qu[row] = qu[row].wrapping_add(params.config().delta());

    Ok((Query { qu }, QueryState { secret, sa, index }))
}

/// `Answer(qu,D) → ans = qu·D` (paper Fig. 3). Needs no scheme or public
/// params: the answer is a pure linear function of the query and the
/// database (§4.1: "the answer is linear").
///
/// # Errors
///
/// [`LweError::VectorLengthMismatch`] if `q.as_slice().len() !=
/// db.layout().rows()`.
///
/// # Complexity
///
/// `Θ(ρ·ω)`.
pub fn answer(db: &Database, q: &Query) -> Result<Answer, LweError> {
    let rows = db.layout().rows() as usize;
    if q.qu.len() != rows {
        return Err(LweError::VectorLengthMismatch {
            what: "query",
            expected: rows,
            got: q.qu.len(),
        });
    }
    let cols = db.layout().cols() as usize;
    let mut ans = vec![0u32; cols];
    matvec_accumulate(&mut ans, db.cells(), &q.qu);
    Ok(Answer { ans })
}

/// `Recover(hint,st,ans) → v` (paper Fig. 3): `v = ⌊(ans - s·H)[cols(i)]⌉_p`.
///
/// Reads only the `w` columns `cols(i)`, cost `n·w` (paper §4.1) — never
/// the whole `ω`-wide row. Since `H` is stored column-major (S9), those `w`
/// columns are themselves a contiguous run, so this reads one contiguous
/// slice rather than gathering `w` cells out of each of `n` rows.
///
/// # Errors
///
/// [`LweError::IndexOutOfRange`] if `st`'s index is out of range for
/// `params` (defends against a `st`/`params` mismatch);
/// [`LweError::VectorLengthMismatch`] if `hint`'s or `ans`'s length does
/// not match `params.layout().cols()`.
///
/// # Complexity
///
/// `Θ(n·w)`.
pub fn recover<S: LweScheme>(
    params: &PublicParams<S>,
    hint: &Hint,
    st: &QueryState,
    ans: &Answer,
) -> Result<Vec<u32>, LweError> {
    let (y, _) = unrounded_window(params, hint, st, ans)?;
    let pb = params.config().plaintext_bits();
    Ok(y.into_iter().map(|v| arith::round_q_to_p(v, pb)).collect())
}

/// `Recover` with the staleness correction moved to the secret side: the
/// *lazy* form of `Rewind + Recover + Replay` (audit E1, paper §4's
/// "second form of the correction").
///
/// With `qu = sA + e + Δ·u_{row(i)}`, `ans' = qu·D_k` and a hint
/// `H = A·(D_k − F)`,
/// `ans' − s·H − (sA)·F = e·D_k + Δ·D_k[i]`, so subtracting `γ·(sA)[row(j)]`
/// from column `col(j,κ)` for every stale cell `(j,κ,γ)` of `F` and
/// rounding yields `D_k[i]` itself: **no `Rewind` and no `Replay`**. The
/// noise term is `e·D_k` (cells in `[0,p)`), the same bound as the
/// `Rewind` form's `e·(D_k − F)`.
///
/// `stale` is the client's staleness as [`CellDelta`]s. Entries whose
/// column lies outside `cols(i)` are ignored (an `O(1)` check each), so a
/// caller may pass all of `F`; a caller that already restricts to
/// `cols(i)` pays only for those. Returns the decoded record and the number
/// of multiply-adds spent on the correction (one per stale cell in
/// `cols(i)`, on top of `Recover`'s `n·w`).
///
/// # Errors
///
/// As [`recover`]; additionally [`LweError::VectorLengthMismatch`] if
/// `st`'s `sA` does not have `params.layout().rows()` entries (a query
/// drawn before a row growth) and [`LweError::IndexOutOfRange`] if a stale
/// cell lies outside `params`'s layout.
///
/// # Complexity
///
/// `Θ(n·w)` plus one multiply-add per stale cell in `cols(i)`.
pub fn recover_lazy<S: LweScheme, I: IntoIterator<Item = CellDelta>>(
    params: &PublicParams<S>,
    hint: &Hint,
    st: &QueryState,
    ans: &Answer,
    stale: I,
) -> Result<(Vec<u32>, usize), LweError> {
    let (mut y, window) = unrounded_window(params, hint, st, ans)?;
    let multiply_adds = subtract_secret_side(params, &st.sa, &window, &mut y, stale)?;
    let pb = params.config().plaintext_bits();
    let record = y.into_iter().map(|v| arith::round_q_to_p(v, pb)).collect();
    Ok((record, multiply_adds))
}

/// `(ans − s·H)[cols(i)]` before rounding, and the window `cols(i)`.
fn unrounded_window<S: LweScheme>(
    params: &PublicParams<S>,
    hint: &Hint,
    st: &QueryState,
    ans: &Answer,
) -> Result<(Vec<u32>, std::ops::Range<usize>), LweError> {
    let num_records = params.layout().num_records();
    if st.index >= num_records {
        return Err(LweError::IndexOutOfRange {
            what: "record index",
            index: st.index,
            bound: num_records,
        });
    }
    let cols = params.layout().cols() as usize;
    if hint.cols() as usize != cols || hint.lwe_dim() != params.config().lwe_dim() {
        return Err(LweError::VectorLengthMismatch {
            what: "hint",
            expected: cols,
            got: hint.cols() as usize,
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
    let window = cols_range.start as usize..cols_range.end as usize;
    let n = params.config().lwe_dim() as usize;
    let mut y = ans.as_slice()[window.clone()].to_vec();
    let neg_secret: Vec<u32> = st.secret.iter().map(|s| s.wrapping_neg()).collect();
    // The window's columns are contiguous in the column-major hint too:
    // columns `window.start..window.end` are exactly
    // `hint.as_slice()[window.start*n..window.end*n]`.
    column_dot_accumulate(
        &mut y,
        &hint.as_slice()[window.start * n..window.end * n],
        &neg_secret,
    );
    Ok((y, window))
}

/// `y[col - window.start] -= γ·sa[row(j)]` for every stale cell whose
/// column lies in `window`; returns how many cells that was. Shared by
/// [`recover_lazy`] and `prepared::recover_prepared_lazy`.
pub(crate) fn subtract_secret_side<S: LweScheme, I: IntoIterator<Item = CellDelta>>(
    params: &PublicParams<S>,
    sa: &[u32],
    window: &std::ops::Range<usize>,
    y: &mut [u32],
    stale: I,
) -> Result<usize, LweError> {
    let layout = params.layout();
    let rows = layout.rows() as usize;
    if sa.len() != rows {
        return Err(LweError::VectorLengthMismatch {
            what: "query secret sA",
            expected: rows,
            got: sa.len(),
        });
    }
    let mut multiply_adds = 0usize;
    for d in stale {
        if d.record >= layout.num_records() {
            return Err(LweError::IndexOutOfRange {
                what: "record",
                index: d.record,
                bound: layout.num_records(),
            });
        }
        if d.cell >= layout.record_cells() {
            return Err(LweError::IndexOutOfRange {
                what: "cell",
                index: d.cell,
                bound: layout.record_cells(),
            });
        }
        let col = layout.col(d.record, d.cell) as usize;
        if !window.contains(&col) {
            continue;
        }
        let weight = sa[layout.row(d.record) as usize];
        let slot = &mut y[col - window.start];
        *slot = slot.wrapping_sub(weight.wrapping_mul(d.delta as u32));
        multiply_adds += 1;
    }
    Ok(multiply_adds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheme::Frodo;
    use rand::SeedableRng;

    #[test]
    fn lwe_config_rejects_bad_inputs() {
        assert_eq!(LweConfig::new(0, 8), Err(LweError::ZeroLweDim));
        assert_eq!(
            LweConfig::new(64, 0),
            Err(LweError::PlaintextBitsOutOfRange { got: 0, max: 16 })
        );
        assert_eq!(
            LweConfig::new(64, 17),
            Err(LweError::PlaintextBitsOutOfRange { got: 17, max: 16 })
        );
        assert!(LweConfig::new(64, 16).is_ok());
    }

    #[test]
    fn lwe_config_delta_and_modulus() {
        let config = LweConfig::new(64, 8).unwrap();
        assert_eq!(config.plaintext_modulus(), 256);
        assert_eq!(config.delta(), 1 << 24);
    }

    #[test]
    fn database_from_records_rejects_length_mismatch() {
        let layout = Layout::new(4, 2, 1).unwrap();
        let err = Database::from_records(layout, &[0, 1, 2], 8).unwrap_err();
        assert_eq!(
            err,
            LweError::RecordsLengthMismatch {
                expected: 8,
                got: 3
            }
        );
    }

    #[test]
    fn database_from_records_rejects_cell_out_of_range() {
        let layout = Layout::new(2, 1, 1).unwrap();
        let err = Database::from_records(layout, &[0, 256], 8).unwrap_err();
        assert_eq!(
            err,
            LweError::CellOutOfRange {
                value: 256,
                modulus: 256
            }
        );
    }

    #[test]
    fn database_from_records_pads_with_zeros() {
        let layout = Layout::new(3, 2, 2).unwrap(); // rows=2, cols=4, total=8
        let db = Database::from_records(layout, &[1, 2, 3, 4, 5, 6], 8).unwrap();
        assert_eq!(db.cells(), &[1, 2, 3, 4, 5, 6, 0, 0]);
        assert_eq!(db.record(0), &[1, 2]);
        assert_eq!(db.record(2), &[5, 6]);
    }

    #[test]
    fn database_grow_rows_appends_zeros_and_rejects_shrink() {
        let layout = Layout::new(4, 2, 2).unwrap();
        let mut db = Database::zeroed(layout);
        db.record_mut(0).copy_from_slice(&[9, 9]);
        db.grow_rows(layout.rows() + 3).unwrap();
        assert_eq!(db.layout().rows(), layout.rows() + 3);
        assert_eq!(db.record(0), &[9, 9]);
        assert_eq!(
            db.grow_rows(0),
            Err(LweError::RowsMustNotShrink {
                current: layout.rows() + 3,
                requested: 0
            })
        );
    }

    #[test]
    fn public_matrix_extend_to_is_prefix_stable_and_idempotent() {
        let layout = Layout::new(5, 2, 1).unwrap();
        let config = LweConfig::new(32, 8).unwrap();
        let params = PublicParams::<Frodo>::new(config, layout, [3u8; 32]);
        let mut matrix = expand_public_matrix(&params);
        let original = matrix.as_slice().to_vec();

        let grown_layout = layout.with_rows(layout.rows() + 4).unwrap();
        let grown_params = params.with_layout(grown_layout);
        matrix.extend_to(&grown_params);
        assert_eq!(&matrix.as_slice()[..original.len()], &original[..]);
        assert_eq!(matrix.rows(), grown_layout.rows());

        let reference = expand_public_matrix(&grown_params);
        assert_eq!(matrix.as_slice(), reference.as_slice());

        // A second extend_to at the same target is a no-op.
        let before = matrix.as_slice().to_vec();
        matrix.extend_to(&grown_params);
        assert_eq!(matrix.as_slice(), &before[..]);
    }

    #[test]
    fn answer_rejects_wrong_query_length() {
        let layout = Layout::new(4, 2, 1).unwrap();
        let db = Database::zeroed(layout);
        let bad_query = Query {
            qu: vec![0u32; layout.rows() as usize + 1],
        };
        let err = answer(&db, &bad_query).unwrap_err();
        assert_eq!(
            err,
            LweError::VectorLengthMismatch {
                what: "query",
                expected: layout.rows() as usize,
                got: layout.rows() as usize + 1
            }
        );
    }

    /// `recover`'s column-major-based decode (S9) equals what an
    /// independent, from-scratch **row-major** computation of the same `H`
    /// would give -- end-to-end proof that the storage transpose changes
    /// no value. `tests/hint.rs` pins `hint.as_slice()` itself against a
    /// row-major naive `H`; this instead carries that naive `H` through
    /// `recover`'s subtract-and-round, which only a same-module test can
    /// do (it needs `st.secret`, private outside this crate).
    ///
    /// `ℓ=2` so `cols(i)` is a proper sub-window (3 of 6 columns), not the
    /// whole row.
    #[test]
    fn recover_matches_naive_row_major_hint() {
        let layout = Layout::new(7, 3, 2).unwrap();
        let lwe_dim = 10u32;
        let config = LweConfig::new(lwe_dim, 8).unwrap();
        let records: Vec<u32> = (0..21u32).map(|x| (x * 5 + 2) % 200).collect();
        let db = Database::from_records(layout, &records, 8).unwrap();
        let dep = setup::<Frodo>(config, db, [0x21; 32]).unwrap();

        let index = 4u32;
        let mut rng = rand_chacha::ChaCha20Rng::from_seed([0x22; 32]);
        let (q, st) = query(&dep.params, &dep.matrix, index, &mut rng).unwrap();
        let ans = answer(&dep.db, &q).unwrap();

        // Independent row-major `H[k][j] = Σ_r A^T[r][k]·D[r][j]`, built
        // from `dep.matrix`/`dep.db` directly -- not from
        // `dep.hint.as_slice()`, which is column-major storage (S9).
        let n = lwe_dim as usize;
        let cols = layout.cols() as usize;
        let rows = layout.rows() as usize;
        let a_t = dep.matrix.as_slice();
        let cells = dep.db.cells();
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

        let window = layout.record_cols(index);
        assert!(
            (window.end - window.start) < layout.cols(),
            "test setup must exercise a proper sub-window, not the whole row"
        );
        let expected: Vec<u32> = (window.start as usize..window.end as usize)
            .map(|j| {
                let mut y = ans.as_slice()[j];
                for k in 0..n {
                    y = y.wrapping_sub(st.secret[k].wrapping_mul(h_naive[k * cols + j]));
                }
                arith::round_q_to_p(y, config.plaintext_bits())
            })
            .collect();

        let decoded = recover(&dep.params, &dep.hint, &st, &ans).unwrap();
        assert_eq!(decoded, expected);
    }
}
