//! The store's one error type and its supporting kinds.

mod document;
mod kinds;
mod store;

pub use kinds::{
    ExportSnapshotEnd, PlanViolation, RefusedWrite, ScanLimitKind, SchemaMismatchKind,
};
pub use store::StoreError;
