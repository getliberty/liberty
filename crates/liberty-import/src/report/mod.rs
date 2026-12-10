//! The typed import report.
//!
//! - `totals`: [`ImportReport`] and its totals, [`Sampled`] lists, asset
//!   failures and the status.
//! - `print`: how a report prints: what happened, what failed and where,
//!   and the next command to run.
//! - `archive`: offline checks and their printed findings.

mod archive;
mod print;
mod totals;

pub use archive::{ArchiveCheck, ArchiveLocation, AssetComparison, DocumentComparison};
pub use totals::{
    AssetFailure, AssetFailureReason, AssetTotals, DocumentTotals, ImportReport, ImportStatus,
    ReferenceTotals, RehashedAsset, Sampled, SystemDocumentTotals,
};
pub(crate) use totals::{SAMPLE, archive_path};
