//! Pin-moving policies (paper §8.2): the ski-rental break-even rule and
//! the baselines it is compared against.
//!
//! # Purpose
//!
//! §8.2 casts moving the pin as ski rental: each query pays `Rewind` a
//! rent of at most `|supp F|`, and a local patch buys the staleness down
//! to zero for `n·|supp F|`. [`PinPolicy`] is the decision procedure a
//! client (or a benchmark driving one) consults after every event that
//! could change the answer — a batch, or a query — to decide whether to
//! call [`crate::Client::move_pin_by_patch`]/`move_pin_by_download` now.
//! This module only decides; it never calls those methods itself, so it
//! has no dependency on [`crate::Client`] or [`crate::Server`].
//!
//! # Design / architecture
//!
//! A [`PinPolicy`] sees only [`PublicStaleness`] — `|supp F|`, `n`, and
//! the number of batches since the pin — never a per-record count
//! (which would leak which record a query touched) and never the
//! *restricted* rewind count a particular query paid (which depends on
//! `i`, §4.5). [`crate::Client::public_staleness`] is the only producer.
//!
//! Five policies, matching the master plan's table exactly (no others):
//! [`Never`] (fixed pin, a baseline with no maintenance cost at all);
//! [`BreakEven`], the rule of §8.2; [`EveryBatch`] (patch after every
//! batch — prior work's own policy,
//! §4: "in prior work every client applies it to every batch");
//! [`BeforeEachQuery`] (deferred patching, §4.5's other comparison
//! point); [`Periodic`] (a public, data-independent schedule — the
//! moved-pin mechanism §6.3's time-travel retention window uses).
//!
//! # Related files
//!
//! - [`crate::staleness::Staleness::support`] — the `|supp F|` this
//!   module only ever sees through [`PublicStaleness`].
//! - [`crate::client::Client::public_staleness`] — builds a
//!   `PublicStaleness` from a live client.

/// What a [`PinPolicy`] is allowed to see (§8.2): the public size of the
/// staleness, the LWE dimension (the per-cell price of a patch), and how
/// many batches have landed since the last pin move. Never a per-record
/// count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicStaleness {
    /// `|supp F|`, the number of distinct changed cells since the pin.
    pub support: usize,
    /// `n`, the LWE dimension — the multiply-adds one patched cell costs.
    pub lwe_dim: u32,
    /// Number of batches applied since the last pin move.
    pub batches_since_pin: u32,
}

/// An event a [`PinPolicy`] is asked to react to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyEvent {
    /// A batch of `entries` changed cells was just applied
    /// ([`crate::Client::apply_transcript`] succeeded).
    Batch {
        /// Number of entries the applied transcript carried.
        entries: usize,
    },
    /// A query is about to be issued ([`crate::Client::query`] is about
    /// to be called), before any `Rewind` cost is paid.
    BeforeQuery,
    /// A query just finished ([`crate::Client::finish`] returned), after
    /// its `Rewind` cost was paid.
    AfterQuery,
}

/// What the policy decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Do nothing; keep the current pin.
    Keep,
    /// Move the pin now (by patch or by download — the policy does not
    /// care which; the caller chooses).
    MovePin,
}

/// A pin-moving policy: a state machine driven by [`PolicyEvent`]s, fed
/// only [`PublicStaleness`] (§8.2's rent-or-buy decision).
pub trait PinPolicy {
    /// React to `e`, with the staleness as of `e`, returning a decision.
    fn observe(&mut self, e: PolicyEvent, s: PublicStaleness) -> Decision;

    /// Notify the policy that its own [`Decision::MovePin`] (or some
    /// other reason) just moved the pin, so it can reset any internal
    /// accumulator (e.g. [`BreakEven`]'s rent).
    fn pin_moved(&mut self);
}

/// Never move the pin — a fixed-pin baseline with zero maintenance cost
/// beyond `Rewind` itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Never;

impl PinPolicy for Never {
    fn observe(&mut self, _e: PolicyEvent, _s: PublicStaleness) -> Decision {
        Decision::Keep
    }

    fn pin_moved(&mut self) {}
}

/// The break-even (ski-rental) rule of §8.2: each query pays rent
/// `|supp F|`; move the pin once the rent paid since the last move
/// reaches the current price of a patch, `n·|supp F|`.
///
/// The price is recomputed from the *current* support on every
/// observation (§8.2: "the price of a pin grows as more cells change"),
/// not fixed at the previous move.
#[derive(Clone, Copy, Debug, Default)]
pub struct BreakEven {
    rent: u64,
}

impl BreakEven {
    /// A fresh rule with no rent paid yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Rent accumulated since the last pin move (or since construction).
    pub fn rent(&self) -> u64 {
        self.rent
    }
}

impl PinPolicy for BreakEven {
    fn observe(&mut self, e: PolicyEvent, s: PublicStaleness) -> Decision {
        if e != PolicyEvent::AfterQuery {
            return Decision::Keep;
        }
        self.rent += s.support as u64;
        let price = u64::from(s.lwe_dim) * s.support as u64;
        if s.support > 0 && self.rent >= price {
            Decision::MovePin
        } else {
            Decision::Keep
        }
    }

    fn pin_moved(&mut self) {
        self.rent = 0;
    }
}

/// Patch after every batch that changed anything — prior work's own
/// policy (§4: "in prior work every client applies it to every batch"),
/// kept here as the fair baseline §4.5/§8.1 compares `Rewind` against.
#[derive(Clone, Copy, Debug, Default)]
pub struct EveryBatch;

impl PinPolicy for EveryBatch {
    fn observe(&mut self, e: PolicyEvent, _s: PublicStaleness) -> Decision {
        match e {
            PolicyEvent::Batch { entries } if entries > 0 => Decision::MovePin,
            _ => Decision::Keep,
        }
    }

    fn pin_moved(&mut self) {}
}

/// Deferred patching (§4.5): patch right before each query, if anything
/// has changed since the pin — spares a client that never queries, at
/// the cost of `n` per cell changed since the *previous* query.
#[derive(Clone, Copy, Debug, Default)]
pub struct BeforeEachQuery;

impl PinPolicy for BeforeEachQuery {
    fn observe(&mut self, e: PolicyEvent, s: PublicStaleness) -> Decision {
        match e {
            PolicyEvent::BeforeQuery if s.support > 0 => Decision::MovePin,
            _ => Decision::Keep,
        }
    }

    fn pin_moved(&mut self) {}
}

/// Move the pin on a public, data-independent schedule: once
/// `batches_since_pin >= period`. Used where the pin must move on a
/// schedule known in advance (e.g. a time-travel retention window,
/// §6.3), independent of how much has actually changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Periodic {
    /// Move the pin once this many batches have landed since the last
    /// move.
    pub period: u32,
}

impl Periodic {
    /// A rule that moves the pin every `period` batches.
    ///
    /// # Constraints
    ///
    /// `period` should be nonzero; a `period` of `0` moves the pin on
    /// every batch (degenerates to [`EveryBatch`]'s schedule, though
    /// still firing on a batch with zero entries, unlike `EveryBatch`).
    pub fn new(period: u32) -> Self {
        Self { period }
    }
}

impl PinPolicy for Periodic {
    fn observe(&mut self, e: PolicyEvent, s: PublicStaleness) -> Decision {
        match e {
            PolicyEvent::Batch { .. } if s.batches_since_pin >= self.period => Decision::MovePin,
            _ => Decision::Keep,
        }
    }

    fn pin_moved(&mut self) {}
}

/// An exact multiply-add accounting of one client's work over some
/// span (§4.5's comparison): maintenance (`StalenessUpdate`, folding
/// transcripts), `Rewind` (per query), and pin-move patches. Plain data
/// for a benchmark to accumulate into; this module never computes it
/// itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpCounts {
    /// Additions spent folding transcripts into `F` (`StalenessUpdate`).
    pub maintain: u64,
    /// Multiply-adds spent on `Rewind`, summed over queries.
    pub rewind: u64,
    /// Multiply-adds spent patching the hint at pin moves (`n` per
    /// changed cell, Eq. (2)).
    pub patch: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staleness(support: usize, lwe_dim: u32, batches_since_pin: u32) -> PublicStaleness {
        PublicStaleness {
            support,
            lwe_dim,
            batches_since_pin,
        }
    }

    #[test]
    fn never_always_keeps() {
        let mut p = Never;
        for e in [
            PolicyEvent::Batch { entries: 5 },
            PolicyEvent::BeforeQuery,
            PolicyEvent::AfterQuery,
        ] {
            assert_eq!(p.observe(e, staleness(100, 64, 10)), Decision::Keep);
        }
    }

    /// Paper §8.2: "The rule never fires before `n` queries while no
    /// changed cell returns to its pinned value" — one new nonzero cell
    /// per query keeps `support` growing, so the price `n·support` grows
    /// too; check the rule never fires while `support < n` cannot yet
    /// reach `rent >= n·support` on the *first* query (rent=1, price=n).
    #[test]
    fn break_even_does_not_fire_on_first_query_unless_n_is_one() {
        let mut p = BreakEven::new();
        let d = p.observe(PolicyEvent::AfterQuery, staleness(1, 8, 1));
        assert_eq!(d, Decision::Keep);
        assert_eq!(p.rent(), 1);
    }

    #[test]
    fn break_even_fires_once_rent_reaches_price() {
        let mut p = BreakEven::new();
        // n=2: after two AfterQuery events with support=1 each, rent=2 >= price=n*1=2.
        assert_eq!(
            p.observe(PolicyEvent::AfterQuery, staleness(1, 2, 1)),
            Decision::Keep
        );
        assert_eq!(
            p.observe(PolicyEvent::AfterQuery, staleness(1, 2, 1)),
            Decision::MovePin
        );
    }

    #[test]
    fn break_even_ignores_non_after_query_events() {
        let mut p = BreakEven::new();
        assert_eq!(
            p.observe(PolicyEvent::Batch { entries: 100 }, staleness(100, 1, 5)),
            Decision::Keep
        );
        assert_eq!(p.rent(), 0);
    }

    #[test]
    fn break_even_resets_on_pin_moved() {
        let mut p = BreakEven::new();
        p.observe(PolicyEvent::AfterQuery, staleness(1, 1, 1));
        assert_eq!(p.rent(), 1);
        p.pin_moved();
        assert_eq!(p.rent(), 0);
    }

    #[test]
    fn every_batch_fires_only_on_nonempty_batches() {
        let mut p = EveryBatch;
        assert_eq!(
            p.observe(PolicyEvent::Batch { entries: 0 }, staleness(0, 8, 1)),
            Decision::Keep
        );
        assert_eq!(
            p.observe(PolicyEvent::Batch { entries: 1 }, staleness(1, 8, 1)),
            Decision::MovePin
        );
        assert_eq!(
            p.observe(PolicyEvent::AfterQuery, staleness(1, 8, 1)),
            Decision::Keep
        );
    }

    #[test]
    fn before_each_query_fires_only_when_stale() {
        let mut p = BeforeEachQuery;
        assert_eq!(
            p.observe(PolicyEvent::BeforeQuery, staleness(0, 8, 1)),
            Decision::Keep
        );
        assert_eq!(
            p.observe(PolicyEvent::BeforeQuery, staleness(3, 8, 1)),
            Decision::MovePin
        );
    }

    #[test]
    fn periodic_follows_the_schedule() {
        let mut p = Periodic::new(3);
        for batches_since_pin in 0..3 {
            assert_eq!(
                p.observe(
                    PolicyEvent::Batch { entries: 1 },
                    staleness(1, 8, batches_since_pin)
                ),
                Decision::Keep,
                "must not fire before the period elapses (batches_since_pin={batches_since_pin})"
            );
        }
        assert_eq!(
            p.observe(PolicyEvent::Batch { entries: 1 }, staleness(1, 8, 3)),
            Decision::MovePin
        );
    }
}
