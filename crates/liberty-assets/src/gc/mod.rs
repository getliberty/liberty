//! Blob and derivative garbage collection, stale staging uploads, and
//! derivatives whose source is gone (M4 Task A11).

mod orphans;
mod report;
mod staging;
mod sweeper;

pub use report::{
    GcError, GcObjectFailure, GcReport, GcStopped, GcVerdictCounts, OrphanFailure, StagingFailure,
};
pub use sweeper::{GcDryRun, GcPolicy, GcSweeper, deleter_store, gc_transport_limits};
