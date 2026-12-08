//! Store-level integration tests for live mirror hardening:
//! - `guards`: C-2 bulk import refusal, M-1 non-empty guard, H-5 rebaseline wipe,
//!   M-4 in-tx collaboration mirror guard, L-3 empty-ops transaction handling.
//! - `replication`: C-1 per-rev baseline `txn_log` + retention squash + cross-batch merge,
//!   H-1 multi-doc Studio Publish / delete overlap, H-2 daemon lease + cursor monotonicity
//!   + active-state / failed protection.

mod baseline_log;
mod guards;
mod reaudit;
mod reaudit_r3;
mod replication;
mod setup;
