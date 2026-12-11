//! Dataset reads and writes for a single, explicitly selected project over MCP.
//! The management catalog owns the inputs and policy levels; the content API
//! (`liberty-api`) owns evaluation, action decoding, dataset ACLs and commits
//! through the same `Store::commit` path as HTTP `/data/actions`.

mod drafts;
mod explain;
mod port;
mod publish;
mod read;
mod releases;
mod validate;
mod versions;

pub use drafts::{DocumentCreate, DocumentPatch, DocumentReplace, IfExistsChoice};
pub use explain::{Explain, ExplainResult, ExplainScan, GroqExplainer, ScanCoverage, ScanFallback};
pub use port::{ConfirmTarget, Read, Reader, Selection, Write, WriteGuard};
pub use publish::{DocumentDelete, DocumentPublish, DocumentUnpublish};
pub use read::{Get, Query};
pub use releases::{
    ReleaseArchive, ReleaseCreate, ReleaseDelete, ReleaseEdit, ReleasePublish, ReleaseSchedule,
    ReleaseUnarchive, ReleaseUnschedule,
};
pub use versions::{DocumentDiscard, VersionCreate};
