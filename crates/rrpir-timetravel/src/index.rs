//! [`ArchiveIndex`] — the client-side running-sum index over the version
//! archive (paper §6.1, Eq. (4)).
//!
//! # Purpose
//!
//! A client that wants to answer as-of queries stores the archive not as
//! a raw transcript list but as, for each cell that has ever changed, the
//! running sums `P(t) = Σ_{b<s≤t} γ_s` at the versions where the cell
//! changed (paper §6.1). Looking up the net change of a record between
//! any two retained versions is then a difference of two lookups
//! (Eq. (4)): `F_{t1→t2}[j][κ] = P_{j,κ}(t2) − P_{j,κ}(t1)`.
//!
//! # Why a running sum can never leave `(−p,p)` for a real history
//!
//! `P(t)` looks like an unbounded accumulator — many oscillations of a
//! cell could, naively, seem to make it drift arbitrarily far from zero.
//! It cannot: for any *consistent* transcript sequence (one that is
//! really `DBMutation`'s output applied to one evolving database), the
//! sum telescopes exactly to `D_t[κ] − D_base[κ]`, the difference of two
//! values that are themselves always in `[0,p)` — precisely
//! Remark 4.2's argument, applied to the index's base instead of a pin.
//! So every *individual* stored point is mathematically guaranteed to
//! stay within `(−p,p)` — a far tighter bound than `i32`'s own range —
//! no matter how many versions or oscillations separate it from the
//! base. [`ArchiveIndex::ingest`] enforces exactly that bound (the same
//! one [`rrpir_uipir::Staleness::apply`] enforces on `F`), not merely
//! `i32` overflow: two individually canonical transcripts can still
//! combine into a running sum outside `(−p,p)` while never approaching
//! `i32`'s limits, and only a transcript sequence that is *not* an
//! honest history of one database can produce that — exactly the
//! untrusted input [`crate::TimeTravelClient::join`] accepts from a
//! caller. Every arithmetic step here is `checked_*` and reports
//! [`crate::TtError::RunningSumOutOfRange`] rather than wrapping or
//! panicking (ONR-005), rejecting atomically, even though the honest
//! path never triggers it.
//!
//! # Design / architecture
//!
//! `by_record: HashMap<record, HashMap<cell, Vec<(version, P)>>>` —
//! mirrors `rrpir_uipir::Staleness`'s own "grouped by record" shape, but
//! keeps every historical change point instead of only the latest one.
//! Each cell's point list is append-only and strictly increasing in
//! version (transcripts are ingested in order), so a lookup is a binary
//! search ([`slice::partition_point`]) for "the last point `<= t`".
//! [`ArchiveIndex::prune_before`] does not renumber or rebase anything —
//! it collapses each cell's points `<= floor` into one point *at* `floor`
//! carrying the same numeric value those points last held, so every
//! difference computed across the prune boundary is unaffected; only
//! `base()` (the reach's lower bound) moves.
//!
//! # Complexity
//!
//! `ingest`: `O(|trans|)` amortised (one hash lookup and one `Vec::push`
//! per entry). `suffix`: `O(w log h)` for a record with `w` changed cells
//! and up to `h` points each. `prune_before`: `O(points())`.
//!
//! # Related files
//!
//! - [`crate::archive::VersionArchive`] — the server-side transcript log
//!   this index is built from.
//! - [`crate::TimeTravelClient`] — the only consumer of `suffix`/`change_versions`.
//! - `rrpir_uipir::Staleness` — the analogous "since the pin" structure
//!   this one generalises to "since the archive's base".

use crate::error::TtError;
use rrpir_uipir::{Transcript, TranscriptBounds};
use std::collections::HashMap;

/// One cell's history: `(version, P)` points, strictly increasing in
/// version, where `P` is the running sum since the index's base.
type Points = Vec<(u32, i32)>;

/// A validated, not-yet-applied [`ArchiveIndex::ingest`]: the running sums
/// one transcript would write. Produced only by [`ArchiveIndex::prepare`],
/// consumed by [`ArchiveIndex::commit`].
#[derive(Clone, Debug)]
pub struct IngestPlan {
    from_latest: u32,
    version: u32,
    updates: Vec<(u32, u32, i32)>,
}

/// The client-side running-sum index (paper §6.1): for each `(record,
/// cell)` that has changed within the retained window, the sorted points
/// at which it changed. Backs [`crate::TimeTravelClient`]'s as-of lookups
/// and history.
#[derive(Clone, Debug)]
pub struct ArchiveIndex {
    base: u32,
    latest: u32,
    by_record: HashMap<u32, HashMap<u32, Points>>,
}

impl ArchiveIndex {
    /// A fresh index reaching back to `base` only — `P(base) = 0` for
    /// every cell, since no points are recorded yet.
    pub fn new(base: u32) -> Self {
        Self {
            base,
            latest: base,
            by_record: HashMap::new(),
        }
    }

    /// `StalenessUpdate`'s archive-side twin: fold transcript `t`'s
    /// entries into the running sums, advancing `latest`.
    ///
    /// # Errors
    ///
    /// [`TtError::VersionMismatch`] if `t.version() != self.latest()+1` —
    /// transcripts must be ingested in order, one version at a time; any
    /// [`rrpir_uipir::UipirError`] from [`Transcript::validate`] (wrapped
    /// in [`TtError::Uipir`]); [`TtError::RunningSumOutOfRange`] if
    /// folding an entry would push a running sum outside `(−p,p)` (see
    /// the module docs — unreachable for an honest transcript sequence,
    /// but `t` crosses a trust boundary here, so it is a typed error,
    /// never a panic, ONR-005). On any error the index is left completely
    /// unchanged.
    pub fn ingest(&mut self, t: &Transcript, b: &TranscriptBounds) -> Result<(), TtError> {
        let plan = self.prepare(t, b)?;
        self.commit(plan)
    }

    /// Phase one of [`ArchiveIndex::ingest`], without mutating anything:
    /// run every check `ingest` runs and return the resulting running sums
    /// as an [`IngestPlan`] for [`ArchiveIndex::commit`]. Lets a caller
    /// that must also advance *another* structure in lockstep (see
    /// [`crate::TimeTravelClient::apply_transcript`]) validate against this
    /// index's bound first, so a rejection here leaves both untouched.
    ///
    /// # Errors
    ///
    /// Exactly [`ArchiveIndex::ingest`]'s.
    pub fn prepare(&self, t: &Transcript, b: &TranscriptBounds) -> Result<IngestPlan, TtError> {
        let expected = self.latest + 1;
        if t.version() != expected {
            return Err(TtError::VersionMismatch {
                expected,
                got: t.version(),
            });
        }
        t.validate(b)?;
        let modulus: i64 = 1i64 << u64::from(b.plaintext_bits);

        // Compute every new running sum and check it stays within (-p,p)
        // -- the same bound rrpir_uipir::Staleness::apply enforces on F,
        // since P(t) telescopes to a real cell difference for any honest
        // history (see the module docs) -- before anything is written
        // (ONR-005 atomicity, mirroring Staleness::apply's own two-pass
        // structure). This is strictly tighter than an `i32` overflow
        // check: two individually canonical transcripts (each with
        // |delta| < p) can still sum to something within `i32` but outside
        // `(-p,p)`, which no consistent single-database history could ever
        // produce.
        let mut updates = Vec::with_capacity(t.entries().len());
        for e in t.entries() {
            let prior = self
                .by_record
                .get(&e.record)
                .and_then(|cells| cells.get(&e.cell))
                .and_then(|pts| pts.last())
                .map_or(0, |&(_, p)| p);
            let sum = prior
                .checked_add(e.delta)
                .filter(|s| i64::from(*s).abs() < modulus)
                .ok_or(TtError::RunningSumOutOfRange {
                    record: e.record,
                    cell: e.cell,
                })?;
            updates.push((e.record, e.cell, sum));
        }
        Ok(IngestPlan {
            from_latest: self.latest,
            version: expected,
            updates,
        })
    }

    /// Phase two of [`ArchiveIndex::ingest`]: write a plan
    /// [`ArchiveIndex::prepare`] returned, advancing `latest`.
    ///
    /// Cannot fail for a plan prepared from this index's current state
    /// (nothing is recomputed; it only appends). The version check exists
    /// so that a plan which went stale -- the index advanced after it was
    /// prepared -- is refused untouched rather than corrupting the
    /// append-only point lists.
    ///
    /// # Errors
    ///
    /// [`TtError::VersionMismatch`] if the index is no longer at the
    /// version the plan was prepared from; the index is left unchanged.
    pub fn commit(&mut self, plan: IngestPlan) -> Result<(), TtError> {
        if plan.from_latest != self.latest {
            return Err(TtError::VersionMismatch {
                expected: plan.from_latest,
                got: self.latest,
            });
        }
        for (record, cell, sum) in plan.updates {
            self.by_record
                .entry(record)
                .or_default()
                .entry(cell)
                .or_default()
                .push((plan.version, sum));
        }
        self.latest = plan.version;
        Ok(())
    }

    /// `P_{record,κ}(latest()) − P_{record,κ}(t)` for every cell `κ` of
    /// `record` that changed within reach (Eq. (4)), nonzero entries
    /// only, sorted by cell.
    ///
    /// # Errors
    ///
    /// [`TtError::VersionOutOfReach`] if `t` is outside `[base(),
    /// latest()]`; [`TtError::RunningSumOutOfRange`] if a difference
    /// overflows `i32` (see the module docs — reachable only from an
    /// inconsistent archive; [`ArchiveIndex::ingest`] already bounds each
    /// individual stored point to `(−p,p)`, so this is a coarser,
    /// belt-and-suspenders guard on their difference, not the primary
    /// defence).
    pub fn suffix(&self, record: u32, t: u32) -> Result<Vec<(u32, i32)>, TtError> {
        if t < self.base || t > self.latest {
            return Err(TtError::VersionOutOfReach {
                requested: t,
                floor: self.base,
                latest: self.latest,
            });
        }
        let Some(cells) = self.by_record.get(&record) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(cells.len());
        for (&cell, pts) in cells {
            let p_t = value_at(pts, t);
            let p_k = value_at(pts, self.latest);
            let diff = p_k
                .checked_sub(p_t)
                .ok_or(TtError::RunningSumOutOfRange { record, cell })?;
            if diff != 0 {
                out.push((cell, diff));
            }
        }
        out.sort_unstable_by_key(|&(cell, _)| cell);
        Ok(out)
    }

    /// Every version at which some cell of `record` changed, ascending
    /// and deduplicated (a version may hit more than one cell). May
    /// include `base()` itself if that cell's earlier history was
    /// collapsed there by [`ArchiveIndex::prune_before`].
    pub fn change_versions(&self, record: u32) -> Vec<u32> {
        let Some(cells) = self.by_record.get(&record) else {
            return Vec::new();
        };
        let mut versions: Vec<u32> = cells
            .values()
            .flat_map(|pts| pts.iter().map(|&(v, _)| v))
            .collect();
        versions.sort_unstable();
        versions.dedup();
        versions
    }

    /// Forget every point `<= floor`, collapsing each cell's history up
    /// to `floor` into a single carried-forward point there (§6.3
    /// retention), then advance `base()` to `floor`. A `floor` at or
    /// below the current `base()` is a no-op — retention only ever moves
    /// forward, and cannot un-forget already-dropped data; a `floor`
    /// past `latest()` is clamped to `latest()`.
    pub fn prune_before(&mut self, floor: u32) {
        let floor = floor.min(self.latest);
        if floor <= self.base {
            return;
        }
        self.by_record.retain(|_, cells| {
            cells.retain(|_, pts| {
                let idx = pts.partition_point(|&(v, _)| v <= floor);
                if idx == 0 {
                    return true; // every point already after floor
                }
                let carried = pts[idx - 1].1;
                let mut kept = Vec::with_capacity(pts.len() - idx + 1);
                if carried != 0 {
                    kept.push((floor, carried));
                }
                kept.extend_from_slice(&pts[idx..]);
                let keep = !kept.is_empty();
                *pts = kept;
                keep
            });
            !cells.is_empty()
        });
        self.base = floor;
    }

    /// The retention floor / reach's lower bound.
    pub fn base(&self) -> u32 {
        self.base
    }

    /// The highest ingested version / reach's upper bound.
    pub fn latest(&self) -> u32 {
        self.latest
    }

    /// Total number of stored `(version, P)` points across every record
    /// and cell — one per retained archive entry (§6.1).
    pub fn points(&self) -> usize {
        self.by_record
            .values()
            .map(|cells| cells.values().map(Vec::len).sum::<usize>())
            .sum()
    }

    /// The payload of the stored points only (`points() *
    /// size_of::<(u32, i32)>()`) — **not** an estimate of this
    /// structure's total resident memory: it excludes both
    /// `HashMap`s' own bucket/capacity overhead entirely. A lower bound,
    /// good enough to compare against `|hint|+|F|` (paper §6, "when time
    /// travel is worth it"), but a benchmark reporting "index memory"
    /// should say so explicitly rather than presenting this number as
    /// the whole picture.
    pub fn memory_bytes(&self) -> usize {
        self.points() * std::mem::size_of::<(u32, i32)>()
    }
}

/// The value at the last point with version `<= t`, or `0` if none (the
/// cell has not changed within reach as of `t`).
fn value_at(pts: &[(u32, i32)], t: u32) -> i32 {
    let idx = pts.partition_point(|&(v, _)| v <= t);
    if idx == 0 { 0 } else { pts[idx - 1].1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> TranscriptBounds {
        TranscriptBounds {
            num_records: 4,
            record_cells: 3,
            plaintext_bits: 8,
        }
    }

    fn server() -> rrpir_uipir::Server<rrpir_lwe::Frodo> {
        let layout = rrpir_lwe::Layout::new(4, 3, 1).unwrap();
        let config = rrpir_lwe::LweConfig::new(16, 8).unwrap();
        let db = rrpir_lwe::Database::from_records(layout, &[0u32; 12], 8).unwrap();
        let built = rrpir_lwe::setup::<rrpir_lwe::Frodo>(config, db, [3u8; 32]).unwrap();
        rrpir_uipir::Server::new(built, 0).0
    }

    #[test]
    fn new_index_has_zero_suffix_everywhere_in_its_trivial_reach() {
        let idx = ArchiveIndex::new(5);
        assert_eq!(idx.base(), 5);
        assert_eq!(idx.latest(), 5);
        assert_eq!(idx.suffix(0, 5).unwrap(), Vec::new());
        assert!(idx.change_versions(0).is_empty());
        assert_eq!(idx.points(), 0);
    }

    #[test]
    fn prepare_writes_nothing_and_a_stale_plan_is_refused_by_commit() {
        let mut srv = server();
        let mut idx = ArchiveIndex::new(0);
        let t1 = srv
            .apply_batch(&[rrpir_uipir::Update {
                index: 0,
                value: vec![1, 0, 0],
            }])
            .unwrap();
        let plan = idx.prepare(&t1, &bounds()).unwrap();
        // Preparing is a pure check: the index is untouched.
        assert_eq!(idx.latest(), 0);
        assert_eq!(idx.points(), 0);

        // Commit the plan; the same plan is now stale and must be refused
        // without touching the index.
        idx.commit(plan.clone()).unwrap();
        assert_eq!(idx.latest(), 1);
        let points = idx.points();
        assert_eq!(
            idx.commit(plan),
            Err(TtError::VersionMismatch {
                expected: 0,
                got: 1
            })
        );
        assert_eq!((idx.latest(), idx.points()), (1, points));
    }

    #[test]
    fn ingest_rejects_out_of_order_transcripts() {
        let mut srv = server();
        let mut idx = ArchiveIndex::new(0);
        let t1 = srv
            .apply_batch(&[rrpir_uipir::Update {
                index: 0,
                value: vec![1, 0, 0],
            }])
            .unwrap();
        idx.ingest(&t1, &bounds()).unwrap();

        let _skipped = srv.apply_batch(&[]).unwrap(); // version 2, never ingested
        let t3 = srv.apply_batch(&[]).unwrap(); // version 3: a gap from the index's pov
        let err = idx.ingest(&t3, &bounds()).unwrap_err();
        assert_eq!(
            err,
            TtError::VersionMismatch {
                expected: 2,
                got: 3
            }
        );
        assert_eq!(
            idx.latest(),
            1,
            "a rejected ingest must not change the index"
        );
    }

    #[test]
    fn ingest_rejects_a_malformed_transcript_and_leaves_the_index_unchanged() {
        // A duplicate/out-of-order entry fails Transcript::validate.
        let mut srv = server();
        let t1 = srv
            .apply_batch(&[rrpir_uipir::Update {
                index: 0,
                value: vec![5, 0, 0],
            }])
            .unwrap();
        let mut idx = ArchiveIndex::new(0);
        idx.ingest(&t1, &bounds()).unwrap();

        // Validate against a bound that makes the real next transcript's
        // record index out of range, simulating a malformed/untrusted
        // transcript crossing the boundary.
        let t2 = srv
            .apply_batch(&[rrpir_uipir::Update {
                index: 3,
                value: vec![1, 0, 0],
            }])
            .unwrap();
        let tight_bounds = TranscriptBounds {
            num_records: 3, // record 3 is now out of range
            record_cells: 3,
            plaintext_bits: 8,
        };
        let err = idx.ingest(&t2, &tight_bounds).unwrap_err();
        assert!(matches!(err, TtError::Uipir(_)));
        assert_eq!(idx.latest(), 1);
        assert!(idx.change_versions(3).is_empty());
    }

    /// Eq. (4) by hand: two batches touch the same cell in opposite
    /// directions; the suffix from before either equals their net sum,
    /// and the suffix from between them equals the second alone.
    #[test]
    fn suffix_matches_hand_computed_eq_4() {
        let mut srv = server();
        let mut idx = ArchiveIndex::new(0);
        let t1 = srv
            .apply_batch(&[rrpir_uipir::Update {
                index: 1,
                value: vec![10, 0, 0],
            }])
            .unwrap();
        idx.ingest(&t1, &bounds()).unwrap(); // delta at (1,0): +10
        let t2 = srv
            .apply_batch(&[rrpir_uipir::Update {
                index: 1,
                value: vec![3, 0, 0],
            }])
            .unwrap();
        idx.ingest(&t2, &bounds()).unwrap(); // delta at (1,0): -7 (10 -> 3)

        assert_eq!(idx.suffix(1, 0).unwrap(), vec![(0, 3)], "P(2)-P(0) = 3-0");
        assert_eq!(idx.suffix(1, 1).unwrap(), vec![(0, -7)], "P(2)-P(1) = 3-10");
        assert_eq!(idx.suffix(1, 2).unwrap(), Vec::new(), "P(2)-P(2) = 0");
        assert_eq!(idx.change_versions(1), vec![1, 2]);
    }

    #[test]
    fn suffix_rejects_versions_outside_reach() {
        let mut srv = server();
        let mut idx = ArchiveIndex::new(0);
        let t1 = srv.apply_batch(&[]).unwrap();
        idx.ingest(&t1, &bounds()).unwrap();

        assert_eq!(
            idx.suffix(0, 2).unwrap_err(),
            TtError::VersionOutOfReach {
                requested: 2,
                floor: 0,
                latest: 1
            }
        );
        idx.prune_before(1);
        assert_eq!(
            idx.suffix(0, 0).unwrap_err(),
            TtError::VersionOutOfReach {
                requested: 0,
                floor: 1,
                latest: 1
            }
        );
    }

    /// Pruning does not change any suffix computed entirely after the new
    /// floor — the whole point of carrying the collapsed value forward.
    #[test]
    fn prune_before_preserves_suffixes_after_the_new_floor() {
        let mut srv = server();
        let mut idx = ArchiveIndex::new(0);
        let mut transcripts = Vec::new();
        for (index, value) in [
            (0u32, vec![5u32, 0, 0]),
            (0, vec![9, 0, 0]),
            (2, vec![0, 0, 4]),
            (0, vec![1, 0, 0]),
        ] {
            transcripts.push(
                srv.apply_batch(&[rrpir_uipir::Update { index, value }])
                    .unwrap(),
            );
        }
        for t in &transcripts {
            idx.ingest(t, &bounds()).unwrap();
        }
        let before_0 = idx.suffix(0, 3).unwrap();
        let before_2 = idx.suffix(2, 3).unwrap();

        idx.prune_before(2);
        assert_eq!(idx.base(), 2);
        assert_eq!(
            idx.suffix(0, 3).unwrap(),
            before_0,
            "suffix strictly after the new floor must be unaffected by pruning"
        );
        assert_eq!(idx.suffix(2, 3).unwrap(), before_2);
        assert_eq!(
            idx.suffix(0, 2).unwrap(),
            vec![(0, -8)],
            "P(4)-P(2): P(2)=9 is exactly the value carried into the collapsed \
             floor point, so this is still the net change of the one update \
             (9 -> 1) that happened after the floor"
        );
    }

    #[test]
    fn prune_before_drops_points_entirely_for_cells_that_net_to_zero_at_the_floor() {
        let mut srv = server();
        let mut idx = ArchiveIndex::new(0);
        let t1 = srv
            .apply_batch(&[rrpir_uipir::Update {
                index: 0,
                value: vec![7, 0, 0],
            }])
            .unwrap();
        idx.ingest(&t1, &bounds()).unwrap();
        let t2 = srv
            .apply_batch(&[rrpir_uipir::Update {
                index: 0,
                value: vec![0, 0, 0],
            }])
            .unwrap();
        idx.ingest(&t2, &bounds()).unwrap(); // back to 0: P(2) = 0 at cell (0,0)

        idx.prune_before(2);
        assert_eq!(
            idx.points(),
            0,
            "a cell whose carried value is 0 at the floor keeps no point at all"
        );
        assert!(idx.change_versions(0).is_empty());
    }

    /// A single-entry, single-byte-varint transcript (`docs/transcript-format.md`):
    /// `RRT1`, `version`, `group_count=1`, `record_gap=record` (first
    /// group), `cell_count=1`, `cell_gap=cell` (first in group),
    /// `zigzag(delta)`. Every field here is assumed small enough to fit
    /// one varint byte -- true for every value this test suite uses.
    /// `Transcript` has no public constructor (by design, see
    /// `rrpir_uipir::transcript`'s module docs), so this is how a test
    /// builds one that does *not* come from a single consistent server's
    /// own trajectory -- exactly the untrusted shape `TimeTravelClient::join`
    /// must defend against.
    fn one_entry_transcript(
        version: u32,
        record: u32,
        cell: u32,
        delta: i32,
        bounds: &TranscriptBounds,
    ) -> Transcript {
        assert!(version < 128 && record < 128 && cell < 128);
        let zigzag: u32 = if delta >= 0 {
            (delta as u32) * 2
        } else {
            (delta.unsigned_abs()) * 2 - 1
        };
        assert!(zigzag < 128, "helper only supports single-byte varints");
        let mut bytes = b"RRT1".to_vec();
        bytes.extend_from_slice(&[version as u8, 1, record as u8, 1, cell as u8, zigzag as u8]);
        rrpir_uipir::decode(&bytes, bounds).unwrap()
    }

    /// C2: two transcripts, each individually canonical (`|delta| < p`,
    /// so each passes `Transcript::validate` on its own) and each well
    /// within `i32`, can still combine into a running sum that leaves
    /// `(-p,p)` -- something no single consistent database's history
    /// could ever produce (see the module docs). `ingest` must reject the
    /// second one atomically, not merely guard against `i32` overflow.
    #[test]
    fn ingest_rejects_a_running_sum_outside_the_plaintext_range_even_within_i32() {
        let bounds = TranscriptBounds {
            num_records: 1,
            record_cells: 1,
            plaintext_bits: 3, // p = 8
        };
        let t1 = one_entry_transcript(1, 0, 0, 7, &bounds); // P(1) = 7, within (-8,8)
        let t2 = one_entry_transcript(2, 0, 0, 7, &bounds); // individually valid: |7| < 8

        let mut idx = ArchiveIndex::new(0);
        idx.ingest(&t1, &bounds).unwrap();
        // Cumulatively P(2) = 14, which leaves (-8,8) while staying
        // trivially within i32 -- rejected, atomically.
        assert_eq!(
            idx.ingest(&t2, &bounds).unwrap_err(),
            TtError::RunningSumOutOfRange { record: 0, cell: 0 }
        );
        assert_eq!(
            idx.latest(),
            1,
            "a rejected ingest must not change the index"
        );
        assert_eq!(
            idx.change_versions(0),
            vec![1],
            "the rejected entry must leave no trace at all, not even a partial point"
        );
    }
}
