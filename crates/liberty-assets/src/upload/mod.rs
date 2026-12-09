//! The upload service: stream → hash → sniff → limits → metadata → claim
//! → blob put → `mark_stored` → document (M4 Task A9).

mod claim;
mod file;
mod metadata;
mod mirror;
mod outcome;
mod provenance;
mod request;
mod service;
mod stream;
mod validate;

pub use mirror::{MirrorBlobError, MirrorBlobOutcome, has_mirror_blob, store_mirror_blob};
pub use outcome::{MetadataSkipped, PreparedUpload, UploadCapacity, UploadOutcome};
pub(crate) use provenance::is_server_owned_asset_field;
pub use provenance::{
    AssetProvenance, ExpectedAssetId, ExportedAssetFields, SERVER_OWNED_ASSET_FIELDS,
};
pub use request::{BodyStream, UploadKind, UploadRequest};
pub use service::UploadService;
