#![warn(missing_docs)]
//! Time-travel index PIR: query the database as of any recorded version.
//!
//! Implements the paper's §6: the server-side `VersionArchive` (retention
//! window), the client-side `ArchiveIndex` (running sums `P_{j,κ}(t)`, Eq.
//! (4)), and `TimeTravelClient`, generic over the `IndexReader` trait both
//! the plain construction of §4 and the IIPIR of §5 implement (Theorem 6.1),
//! offering `finish_as_of` (Fig. 5), `history`, retention pruning, and moved
//! pins. `rrpir-iipir` is a dev-dependency only, to test the client generic
//! over both index readers.
//!
//! Planned modules (populated in S4): `VersionArchive`; `ArchiveIndex`;
//! `TimeTravelClient` (`finish_as_of`, `history`, `prune_before`).
