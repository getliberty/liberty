//! Periodic document snapshot builder (`public.history_snapshots`, migration
//! 0073; M5 Task H2).
//!
//! # Modules
//!
//! - `build`: bounded incremental snapshot orchestration and forward mendoza
//!   replay (`build_snapshots`).
//! - `io`: SQL reads and writes for `public.history_snapshots` and
//!   `public.history_retention.snapshot_scanned_seq`.

mod build;
mod io;

pub(super) use build::{SnapshotPass, build_snapshots};
