//! The document stage: `data.ndjson` lines into the store's chunked bulk
//! writer.
//!
//! - `transform`: the pure transform of one document (pointers, reference
//!   rules, CDN URL count).
//! - `skip`: the system-document table (Q6): content, skipped,
//!   or a release or variant definition.
//! - `prepare`: one line parsed, routed, transformed, checked and counted.
//! - `lines`: the prepared lines as the byte stream the store's NDJSON
//!   reader positions and hashes.
//! - `stage`: producer and chunk writer, concurrently, over a bounded
//!   channel.
//! - `header`: typed fields for offline content and capture checks.

pub(crate) mod header;
mod lines;
mod prepare;
mod skip;
mod stage;
mod transform;

pub(crate) use prepare::{Analysis, DocumentStage, analyze};
pub(crate) use skip::is_content;
pub use skip::{SYSTEM_DOCUMENT_RULES, SystemDocumentRule, SystemRoute};
pub(crate) use stage::write_documents;
pub(crate) use transform::RemoteAssets;
pub use transform::{
    REFERENCE_CLEANUP_RULES, ReferenceRule, ReferenceRuleKind, TransformOptions, TransformReport,
    transform_document,
};
