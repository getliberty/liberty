//! How much memory the import's upload path may hold (Q12: process RSS
//! at most 128 MiB, independent of the dataset).
//!
//! The import builds its own `UploadService` with [`upload_limits`]: its
//! upload memory is one largest image (`max_image_upload_bytes`, the floor
//! `UploadService::new` accepts), not the server's budget shared by every
//! request. The asset stage takes room for each image's buffer from that
//! budget (`stage`), and an image that needs more than is free waits for
//! all of it (the room is clamped to the whole budget), so it runs alone
//! instead of hanging or being refused.
//!
//! Worst case, with the stages one after the other (documents, then
//! `assets.json`, then the asset files):
//! - asset stage: [`asset_stage_worst_case_bytes`] = upload memory + one
//!   body's chunk queue (`ASSET_BODY_BYTES`); asset entries weigh nothing
//!   in the reader's queue, and imports decode no image (Q10). With the
//!   default limits: 100 MiB + 512 KiB.
//! - document and `assets.json` stages: the reader's entry queue and the
//!   line (or entry) channel, each at most `max(pipeline_bytes, one
//!   entry)`, plus the writer's 1 MiB batch: 2 × 16 MiB + 1 MiB for
//!   documents up to 16 MiB. A document near `max_document_bytes` (32 MiB)
//!   passes alone and is held in each of the two hand-offs and parsed
//!   once more, so that case is above Q12; M6-P1 measures both.
//! - fixed: the runtime, the database pool and the binary, not counted
//!   here; Q12 leaves them 16 MiB beside the asset stage.

use liberty_core::Limits;

use crate::archive::ASSET_BODY_BYTES;

/// `limits` with the upload memory of one largest image, for the import's
/// own `UploadService`.
pub fn upload_limits(limits: &Limits) -> Limits {
    let mut limits = *limits;
    limits.assets.upload_memory_bytes = limits.assets.max_image_upload_bytes;
    limits
}

/// The most the asset stage holds under `limits` (as [`upload_limits`]
/// gives them): the image buffers and one body's chunk queue.
pub const fn asset_stage_worst_case_bytes(limits: &Limits) -> u64 {
    limits.assets.upload_memory_bytes + ASSET_BODY_BYTES
}
