//! [`IncServer`] — the server side of an IIPIR deployment (paper §5).
//!
//! # Purpose
//!
//! Wraps a `rrpir-uipir` [`Server`] with the bookkeeping the §5 reduction
//! adds on top: which slots are empty, smallest-free allocation for
//! `Insert`, in-order validity checking of a whole batch before any of it
//! is applied, and resizing when a batch needs more capacity than is free
//! (Proposition 5.2) or, in [`ResizeMode::AppendRows`] mode, growing row
//! capacity with no new hint (Remark 5.3). Theorem 5.1 ("the reduction
//! uses only the interface of a UIPIR") holds structurally: every call
//! into `rrpir_uipir`/`rrpir_lwe` below goes through their public API.
//!
//! # Design / architecture
//!
//! - **No stored capacity.** [`IncServer::capacity`] reads
//!   `inner.params().layout().num_records()` — the inner `Server`'s layout
//!   is the single source of truth, for both resize modes (`Rebuild`'s new
//!   `Setup` has exactly the new capacity; `AppendRows`'s capacity is
//!   `rows·ℓ`, which can exceed the nominal `N̂'` by rounding).
//! - **Occupancy is `free: BTreeSet<u32>`**, always `<
//!   self.capacity()`. [`IncServer::apply`] validates a whole batch by
//!   running it once, in order, against a *cloned* overlay of `free` (plus
//!   a `frontier` counter standing for the unbounded run `N̂, N̂+1, …`);
//!   nothing in `self` changes until every op has been checked, so a
//!   rejected batch leaves the server exactly as it was (ONR-005).
//! - **The dry run computes `R` for free.** `frontier` starts at
//!   `capacity()` and only grows when `Insert` finds the free overlay
//!   empty; every in-capacity op's slot is already `< capacity() ≤
//!   frontier`. So the final `frontier` *is* `R`, the paper's "required
//!   capacity" (max assigned slot + 1) — no separate tracking needed.
//! - **Resizing reuses the flat-window identity** (`rrpir_lwe::layout`'s
//!   module docs): record `i`'s cells occupy the contiguous window
//!   `[i·w,(i+1)·w)` of the row-major cell buffer for *every* layout, so
//!   the live records for a `Rebuild` are exactly a slice of
//!   `inner.db().cells()` — no per-record loop.
//! - **The post-dry-run apply cannot fail.** Every slot the dry run
//!   assigned is `< ` the (possibly resized) capacity, and every value was
//!   already shape-checked, so [`Server::apply_batch`] is called with
//!   `.expect(...)`, matching `rrpir-uipir`'s own house style for
//!   internal calls that cannot fail given the validation just performed.
//!
//! # Complexity
//!
//! `apply`'s dry run: `O(τ log τ)` for a batch of `τ` ops (one `BTreeSet`
//! operation each). A resize costs one `Setup`, `Θ(n·N̂'·w)` (Proposition
//! 5.2); an `AppendRows` growth costs `Θ(new rows·ω)` to zero-fill, no LWE
//! multiply-add (Remark 5.3). Otherwise exactly `rrpir-uipir`'s costs
//! (Theorem 5.1: "every other cost is Π's").
//!
//! # Related files
//!
//! - [`crate::client::IncClient`] — folds in this module's
//!   [`StreamItem`]s.
//! - [`crate::op::IncOp`] — the batch this module validates and
//!   translates.

use crate::error::IipirError;
use crate::op::IncOp;
use rand::CryptoRng;
use rrpir_lwe::{
    Database, Geometry, Layout, LweConfig, LweError, LweScheme, PublicParams, Query, meets_budget,
    random_seed, setup as lwe_setup,
};
use rrpir_uipir::{GrowthEvent, Server, ServerAnswer, SetupPublic, Transcript, Update};
use std::collections::BTreeSet;

/// How [`IncServer::apply`] grows capacity when a batch needs more slots
/// than the deployment currently has free (paper §5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeMode {
    /// Proposition 5.2 (the paper's default): re-run `Setup` at the new
    /// capacity, with a fresh seed, on the current live records.
    Rebuild,
    /// Remark 5.3: keep the same hint (and pin) by appending zero-filled
    /// rows, up to `max_rows` total rows.
    AppendRows {
        /// The largest total row count this deployment's fixed
        /// `plaintext_bits` was chosen to support.
        max_rows: u32,
    },
}

/// One item of the mutation stream [`IncServer::apply`] produces; a client
/// folds every item of one call's [`MutationOutcome::items`] in, in order,
/// via [`crate::client::IncClient::apply`].
#[derive(Clone, Debug)]
pub enum StreamItem<S> {
    /// A resize (Proposition 5.2): a scheduled pin move for every client
    /// (paper §6.3) — rebuild the client from `public`, pinned at
    /// `version`.
    Resize {
        /// The version the new deployment describes: unchanged by a
        /// resize, the server's version before this batch (`k`).
        version: u32,
        /// The freshly built deployment to move to.
        public: SetupPublic<S>,
    },
    /// A row-capacity growth with no new hint or pin move (Remark 5.3).
    Grow(GrowthEvent),
    /// The batch, translated to `rrpir_uipir::Update`s and applied through
    /// the inner UIPIR.
    Batch(Transcript),
}

/// The non-batch [`StreamItem`]s: the events that change a client's layout
/// (and, for a resize, its hint and pin) but never its version. This is
/// what [`rrpir_uipir::IndexClient::LayoutEvent`] is for an
/// [`crate::IncClient`], so a wrapper that must keep its own state in step
/// with the client's version (`rrpir-timetravel`) can accept layout events
/// without being able to accept a version-advancing batch by mistake.
#[derive(Clone, Debug)]
pub enum LayoutEvent<S> {
    /// As [`StreamItem::Resize`].
    Resize {
        /// The version the new deployment describes (the client's current
        /// version; anything else is rejected).
        version: u32,
        /// The freshly built deployment to move to.
        public: SetupPublic<S>,
    },
    /// As [`StreamItem::Grow`].
    Grow(GrowthEvent),
}

impl<S> StreamItem<S> {
    /// Split a stream item into the layout events (`Ok`) and the batch
    /// transcript (`Err`, handed back untouched), so a caller can route
    /// each kind to the method that handles it:
    ///
    /// ```ignore
    /// match item.into_layout_event() {
    ///     Ok(event) => tt.apply_layout_event(&event)?,
    ///     Err(transcript) => tt.apply_transcript(&transcript)?,
    /// }
    /// ```
    pub fn into_layout_event(self) -> Result<LayoutEvent<S>, Transcript> {
        match self {
            Self::Resize { version, public } => Ok(LayoutEvent::Resize { version, public }),
            Self::Grow(event) => Ok(LayoutEvent::Grow(event)),
            Self::Batch(trans) => Err(trans),
        }
    }
}

/// What one [`IncServer::apply`] call produced.
#[derive(Clone, Debug)]
pub struct MutationOutcome<S> {
    /// The stream items to forward to every client, in order.
    pub items: Vec<StreamItem<S>>,
    /// The slot each op in the batch touched, at the same position as the
    /// op in the batch (an `Insert`'s slot is only known after
    /// allocation; the others echo back their given slot).
    pub assigned: Vec<u32>,
    /// Multiply-adds spent on `Setup` by a resize this call performed:
    /// `n·N̂'·w` (Proposition 5.2). `0` if no resize happened, and always
    /// `0` for a [`ResizeMode::AppendRows`] growth (Remark 5.3: no LWE
    /// multiply-add at all).
    pub setup_work: u64,
}

/// Whether `slot` is occupied in a free-set overlay: `< frontier` (the
/// unbounded run beyond it is implicitly free) and not recorded as free.
fn is_occupied(free_overlay: &BTreeSet<u32>, frontier: u32, slot: u32) -> bool {
    slot < frontier && !free_overlay.contains(&slot)
}

/// Assign the smallest free slot (Proposition 5.2: "inserts fill free
/// slots in increasing order"), extending the unbounded overflow run
/// `frontier, frontier+1, …` if the free overlay is empty.
fn allocate(free_overlay: &mut BTreeSet<u32>, frontier: &mut u32) -> u32 {
    if let Some(&slot) = free_overlay.iter().next() {
        free_overlay.remove(&slot);
        slot
    } else {
        let slot = *frontier;
        *frontier += 1;
        slot
    }
}

/// Shape-check a value against the fixed record width and plaintext
/// modulus (shared by `setup` and every value-bearing `IncOp`).
fn check_shape(value: &[u32], record_cells: u32, modulus: u32) -> Result<(), IipirError> {
    if value.len() != record_cells as usize {
        return Err(IipirError::RecordValueLengthMismatch {
            expected: record_cells as usize,
            got: value.len(),
        });
    }
    if let Some(&v) = value.iter().find(|&&v| v >= modulus) {
        return Err(IipirError::CellValueOutOfRange { value: v, modulus });
    }
    Ok(())
}

/// The server side of an IIPIR deployment (paper §5): a `rrpir-uipir`
/// [`Server`] plus the occupancy bookkeeping the reduction adds.
pub struct IncServer<S> {
    inner: Server<S>,
    /// Currently-empty slots; always `< inner.params().layout().num_records()`.
    free: BTreeSet<u32>,
    mode: ResizeMode,
    budget: Option<u32>,
}

impl<S: LweScheme> IncServer<S> {
    /// `Setup(DB_0)` for an IIPIR (paper §5): `capacity` slots of
    /// `record_cells` cells each; `records[j] = None` for an empty slot
    /// (stored as the all-zero record) or `Some(v)` for a live one.
    ///
    /// `mode` fixes how every later resize behaves; `budget`, if
    /// `Some(κ)`, is checked now and re-checked by every later
    /// resize/growth against the *same* `config.plaintext_bits()` this
    /// call fixes for the database's life
    /// ([`rrpir_lwe::meets_budget`]) — pass `None` only for toy-dimension
    /// tests, where no `plaintext_bits` meets a realistic `κ`.
    ///
    /// # Errors
    ///
    /// [`IipirError::ZeroCapacity`] if `capacity == 0`;
    /// [`IipirError::RecordsLengthMismatch`] if `records.len() !=
    /// capacity`; [`IipirError::RecordValueLengthMismatch`] /
    /// [`IipirError::CellValueOutOfRange`] for a malformed `Some` value;
    /// [`IipirError::SetupAllZeroRecord`] if a `Some` value is all-zero
    /// (paper §5: "we also require that `DB_0` hold none");
    /// [`IipirError::CapacityExceedsParameters`] if `budget` is `Some` and
    /// unmet at this shape; otherwise a wrapped [`rrpir_lwe::LweError`].
    /// On any error, no `Self` is constructed.
    pub fn setup<R: CryptoRng + ?Sized>(
        config: LweConfig,
        capacity: u32,
        record_cells: u32,
        records: &[Option<Vec<u32>>],
        mode: ResizeMode,
        budget: Option<u32>,
        rng: &mut R,
    ) -> Result<(Self, SetupPublic<S>), IipirError> {
        if capacity == 0 {
            return Err(IipirError::ZeroCapacity);
        }
        if records.len() != capacity as usize {
            return Err(IipirError::RecordsLengthMismatch {
                expected: capacity as usize,
                got: records.len(),
            });
        }
        let modulus = config.plaintext_modulus();
        let mut flat = vec![0u32; capacity as usize * record_cells as usize];
        let mut free = BTreeSet::new();
        for (slot, record) in records.iter().enumerate() {
            match record {
                None => {
                    free.insert(slot as u32);
                }
                Some(value) => {
                    check_shape(value, record_cells, modulus)?;
                    if crate::is_all_zero(value) {
                        return Err(IipirError::SetupAllZeroRecord { slot: slot as u32 });
                    }
                    let start = slot * record_cells as usize;
                    flat[start..start + record_cells as usize].copy_from_slice(value);
                }
            }
        }

        let layout = Layout::for_scheme::<S>(capacity, record_cells)?;
        check_budget::<S>(
            budget,
            config.plaintext_bits(),
            layout.rows(),
            record_cells,
            capacity,
        )?;

        let db = Database::from_records(layout, &flat, config.plaintext_bits())?;
        let seed = random_seed(rng);
        let built = lwe_setup::<S>(config, db, seed)?;
        let (inner, public) = Server::new(built, 0);
        Ok((
            Self {
                inner,
                free,
                mode,
                budget,
            },
            public,
        ))
    }

    /// `DBMutation` for an IIPIR (paper §5): validate `batch` **in order**
    /// against a cloned overlay of the current occupancy, resize if it
    /// needs more capacity than is free (Proposition 5.2 / Remark 5.3, per
    /// `self`'s [`ResizeMode`]), then translate
    /// (`Insert`/`InsertAt`/`Update` → `Update{slot,value}`, `Delete` →
    /// `Update{slot,0^w}`) and apply the batch through the inner UIPIR.
    ///
    /// Nothing in `self` changes until the whole batch has been validated
    /// against the overlay: an error leaves `self` exactly as it was
    /// (capacity, every slot's occupancy and value, the inner server's
    /// version) — ONR-005.
    ///
    /// # Errors
    ///
    /// [`IipirError::RecordValueLengthMismatch`] /
    /// [`IipirError::CellValueOutOfRange`] for a malformed value;
    /// [`IipirError::WouldWriteAllZero`] for an insert/update writing the
    /// all-zero record; [`IipirError::SlotOutOfRange`] /
    /// [`IipirError::SlotOccupied`] for an invalid `InsertAt`;
    /// [`IipirError::SlotEmpty`] for an `Update`/`Delete` of an empty
    /// slot; if a resize is needed,
    /// [`IipirError::CapacityExceedsParameters`] (budget unmet at the new
    /// geometry) or, for [`ResizeMode::AppendRows`],
    /// [`IipirError::GrowthExceedsMaxRows`].
    pub fn apply<R: CryptoRng + ?Sized>(
        &mut self,
        batch: &[IncOp],
        rng: &mut R,
    ) -> Result<MutationOutcome<S>, IipirError> {
        let layout = self.inner.params().layout();
        let modulus = self.inner.params().config().plaintext_modulus();
        let record_cells = layout.record_cells();
        let capacity = layout.num_records();

        let mut free_overlay = self.free.clone();
        let mut frontier = capacity;
        let mut assigned = Vec::with_capacity(batch.len());
        let mut translated = Vec::with_capacity(batch.len());

        for op in batch {
            let (slot, value) = match op {
                IncOp::Insert { value } => {
                    check_shape(value, record_cells, modulus)?;
                    let slot = allocate(&mut free_overlay, &mut frontier);
                    if crate::is_all_zero(value) {
                        return Err(IipirError::WouldWriteAllZero { slot });
                    }
                    (slot, value.clone())
                }
                IncOp::InsertAt { slot, value } => {
                    let slot = *slot;
                    if slot >= capacity {
                        return Err(IipirError::SlotOutOfRange { slot, capacity });
                    }
                    check_shape(value, record_cells, modulus)?;
                    if !free_overlay.remove(&slot) {
                        return Err(IipirError::SlotOccupied { slot });
                    }
                    if crate::is_all_zero(value) {
                        return Err(IipirError::WouldWriteAllZero { slot });
                    }
                    (slot, value.clone())
                }
                IncOp::Update { slot, value } => {
                    let slot = *slot;
                    check_shape(value, record_cells, modulus)?;
                    if !is_occupied(&free_overlay, frontier, slot) {
                        return Err(IipirError::SlotEmpty { slot });
                    }
                    if crate::is_all_zero(value) {
                        return Err(IipirError::WouldWriteAllZero { slot });
                    }
                    (slot, value.clone())
                }
                IncOp::Delete { slot } => {
                    let slot = *slot;
                    if !is_occupied(&free_overlay, frontier, slot) {
                        return Err(IipirError::SlotEmpty { slot });
                    }
                    free_overlay.insert(slot);
                    (slot, vec![0u32; record_cells as usize])
                }
            };
            assigned.push(slot);
            translated.push(Update { index: slot, value });
        }

        let mut items = Vec::new();
        let mut setup_work = 0u64;

        // `frontier` is `R`, the capacity this batch actually needs (see
        // the module docs): resize only if it grew past what we started
        // with.
        if frontier > capacity {
            let new_capacity = least_doubling(capacity, frontier)?;
            match self.mode {
                ResizeMode::Rebuild => {
                    let (work, public) = self.rebuild(new_capacity, rng)?;
                    setup_work = work;
                    items.push(StreamItem::Resize {
                        version: self.inner.version(),
                        public,
                    });
                }
                ResizeMode::AppendRows { max_rows } => {
                    let event = self.append_rows(new_capacity, max_rows)?;
                    items.push(StreamItem::Grow(event));
                }
            }
        }

        let trans = self.inner.apply_batch(&translated).expect(
            "translated batch was validated against the (possibly resized) capacity by this call's dry run",
        );
        items.push(StreamItem::Batch(trans));

        for (op, &slot) in batch.iter().zip(&assigned) {
            match op {
                IncOp::Insert { .. } | IncOp::InsertAt { .. } => {
                    self.free.remove(&slot);
                }
                IncOp::Delete { .. } => {
                    self.free.insert(slot);
                }
                IncOp::Update { .. } => {}
            }
        }

        Ok(MutationOutcome {
            items,
            assigned,
            setup_work,
        })
    }

    /// `Answer(qu, D)` at the current version: an IIPIR adds no online-phase
    /// cost (Theorem 5.1: "every other cost is Π's").
    ///
    /// # Errors
    ///
    /// As [`Server::answer`].
    pub fn answer(&self, q: &Query) -> Result<ServerAnswer, IipirError> {
        Ok(self.inner.answer(q)?)
    }

    /// Start tracking `pin` for server-side `Rewind`
    /// ([`IncServer::answer_rewound`]); forwards to
    /// [`Server::track_pin`]. A [`ResizeMode::Rebuild`] resize replaces the
    /// inner server, so **every tracked pin is dropped by it**: after a
    /// `Resize` item, clients (whose pin is now the resize's version) must
    /// track their new pin again. An [`ResizeMode::AppendRows`] growth keeps
    /// them.
    ///
    /// # Errors
    ///
    /// As [`Server::track_pin`].
    pub fn track_pin(&mut self, pin: u32) -> Result<(), IipirError> {
        Ok(self.inner.track_pin(pin)?)
    }

    /// Stop tracking `pin` (a no-op if it was not tracked); forwards to
    /// [`Server::untrack_pin`].
    pub fn untrack_pin(&mut self, pin: u32) {
        self.inner.untrack_pin(pin);
    }

    /// `Answer(qu, D)` with server-side `Rewind` to a tracked `pin`
    /// (§4.5): forwards to [`Server::answer_rewound`]. The answer is
    /// marked as rewound to `pin`
    /// ([`rrpir_uipir::ServerAnswer::rewound_to`]); finish it with
    /// [`crate::IncClient::finish_rewound`] or, for time travel,
    /// `TimeTravelClient::{finish_current_rewound, finish_as_of_rewound,
    /// history_rewound}`.
    ///
    /// # Errors
    ///
    /// As [`Server::answer_rewound`].
    pub fn answer_rewound(&self, q: &Query, pin: u32) -> Result<ServerAnswer, IipirError> {
        Ok(self.inner.answer_rewound(q, pin)?)
    }

    /// `N̂`, the current capacity. Grows only via [`IncServer::apply`]'s
    /// resizing; never shrinks.
    pub fn capacity(&self) -> u32 {
        self.inner.params().layout().num_records()
    }

    /// The number of currently-filled slots.
    pub fn live(&self) -> u32 {
        self.capacity() - self.free.len() as u32
    }

    /// The inner UIPIR's current version.
    pub fn version(&self) -> u32 {
        self.inner.version()
    }

    /// The deployment's public params.
    pub fn params(&self) -> &PublicParams<S> {
        self.inner.params()
    }

    /// [`ResizeMode::Rebuild`]: fresh seed, new `Setup` on the current
    /// live records at `new_capacity`, same `LweConfig`. Returns the
    /// `Setup` work in multiply-adds (`n·new_capacity·w`) and the fresh
    /// [`SetupPublic`] every client must move to.
    fn rebuild<R: CryptoRng + ?Sized>(
        &mut self,
        new_capacity: u32,
        rng: &mut R,
    ) -> Result<(u64, SetupPublic<S>), IipirError> {
        let config = self.inner.params().config();
        let record_cells = self.inner.params().layout().record_cells();
        let old_capacity = self.capacity();
        let new_layout = Layout::for_scheme::<S>(new_capacity, record_cells)?;
        check_budget::<S>(
            self.budget,
            config.plaintext_bits(),
            new_layout.rows(),
            record_cells,
            new_capacity,
        )?;

        let w = record_cells as usize;
        let mut flat = vec![0u32; new_capacity as usize * w];
        let old_len = old_capacity as usize * w;
        // The flat-window identity (rrpir_lwe::layout module docs): record
        // i's cells occupy [i*w,(i+1)*w) of the row-major cell buffer for
        // every layout, so this prefix *is* the live records, record-major.
        flat[..old_len].copy_from_slice(&self.inner.db().cells()[..old_len]);

        let db = Database::from_records(new_layout, &flat, config.plaintext_bits())?;
        let seed = random_seed(rng);
        let built = lwe_setup::<S>(config, db, seed)?;
        let version = self.inner.version();
        let (new_inner, public) = Server::new(built, version);
        self.inner = new_inner;
        self.free.extend(old_capacity..new_capacity);

        let work = u64::from(config.lwe_dim()) * u64::from(new_capacity) * u64::from(record_cells);
        Ok((work, public))
    }

    /// [`ResizeMode::AppendRows`]: grow row capacity to cover
    /// `new_capacity` slots, erroring if that needs more than `max_rows`
    /// rows (Remark 5.3: no new hint, no new pin).
    fn append_rows(&mut self, new_capacity: u32, max_rows: u32) -> Result<GrowthEvent, IipirError> {
        let old_capacity = self.capacity();
        let record_cells = self.inner.params().layout().record_cells();
        let ell = self.inner.params().layout().records_per_row();
        let rows_needed = new_capacity.div_ceil(ell);
        if rows_needed > max_rows {
            return Err(IipirError::GrowthExceedsMaxRows {
                needed_rows: rows_needed,
                max_rows,
            });
        }
        check_budget::<S>(
            self.budget,
            self.inner.params().config().plaintext_bits(),
            rows_needed,
            record_cells,
            new_capacity,
        )?;

        let event = self.inner.grow_rows(rows_needed)?;
        let grown_capacity = self.inner.params().layout().num_records();
        self.free.extend(old_capacity..grown_capacity);
        Ok(event)
    }
}

/// The least `m ≥ 1` with `2^m·capacity ≥ needed` (Proposition 5.2),
/// computed in `u64` to detect (rather than silently wrap on) an
/// astronomically large target.
fn least_doubling(capacity: u32, needed: u32) -> Result<u32, IipirError> {
    let capacity64 = u64::from(capacity);
    let needed64 = u64::from(needed);
    let mut m = 1u32;
    while (capacity64 << m) < needed64 {
        m += 1;
    }
    u32::try_from(capacity64 << m).map_err(|_| IipirError::Lwe(LweError::ShapeOverflow))
}

/// Re-check the fixed `plaintext_bits` against the budget `κ` at the
/// geometry a setup/resize/growth is about to reach, if a budget was
/// configured (`None` disables the check, for toy-dimension tests only —
/// see [`IncServer::setup`]'s doc comment).
fn check_budget<S: LweScheme>(
    budget: Option<u32>,
    plaintext_bits: u32,
    rows: u32,
    record_cells: u32,
    capacity: u32,
) -> Result<(), IipirError> {
    if let Some(kappa) = budget
        && !meets_budget::<S>(
            kappa,
            plaintext_bits,
            Geometry {
                rows,
                cells_decoded: record_cells,
            },
        )
    {
        return Err(IipirError::CapacityExceedsParameters { capacity });
    }
    Ok(())
}
