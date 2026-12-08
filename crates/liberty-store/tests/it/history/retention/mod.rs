//! History retention, squashing, and periodic snapshot tests:
//! - `consistency`: log table consistency (`assert_logged`) and listener resume
//!   restart after retention pruning.
//! - `props`: property test proving snapshot walk equals roll-back walk.
//! - `prune`: `createSquashed` retention pruning and beyond-retention absence.
//! - `snapshots`: periodic snapshot writing, nearest-snapshot walk, and
//!   maintenance worker shutdown.
//! - `support`: shared retention test fixtures.

mod consistency;
mod props;
mod prune;
mod snapshots;
mod support;
