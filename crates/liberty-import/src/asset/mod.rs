//! The asset stage: `assets.json` staged into the job's rows, then each
//! file under `images/` and `files/` through `UploadService::upload` with
//! its provenance, `asset_concurrency` uploads in flight.
//!
//! - `fields`: streams `assets.json` entries into `Store::stage_asset_fields`
//!   (binary `COPY`), so the process never holds the map.
//! - `upload`: one asset: its staged fields, its provenance, the upload, and
//!   the typed outcome (content failures are report entries; port failures
//!   stop the import).
//! - `stage`: the bounded-concurrency loop over the archive's asset files.
//! - `memory`: the upload memory of the import's own upload path, and the
//!   stage's worst case (Q12).

mod fields;
mod memory;
mod stage;
mod upload;

pub(crate) use fields::{document_after_fields, stage_fields};
pub use memory::{asset_stage_worst_case_bytes, upload_limits};
pub(crate) use stage::{AssetSelection, AssetStage, check_asset, upload_assets};
pub(crate) use upload::Uploaded;
