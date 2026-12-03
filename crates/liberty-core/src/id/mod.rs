//! Identifiers: project and dataset names, document and release ids,
//! revisions, transaction ids, asset ids, the management plane's ids, and a
//! document's `_type` (`document_type`).

mod asset;
mod classes;
mod dataset;
mod document_id;
mod document_type;
mod manage;
mod project;
mod release;
mod revision;
#[cfg(feature = "schemars")]
mod schema;
mod segment_char;
mod variant;

pub use asset::{
    AssetFamily, AssetHash, AssetId, AssetIdError, AssetKind, CdnAssetId, CdnPath, CdnPathFault,
    Extension, Sha1Hex, Sha256Hex,
};
pub use classes::DocumentClasses;
pub use dataset::{DatasetName, DatasetNameError};
pub(crate) use document_id::MAX_LEN as MAX_DOCUMENT_ID_BYTES;
pub use document_id::{
    DRAFTS_PREFIX, DocumentId, DocumentIdError, DocumentIdRef, DocumentVariant, VERSIONS_PREFIX,
};
pub use document_type::{DocumentType, DocumentTypeError};
pub use manage::{
    AccessRequestId, AuditEventId, CorsOriginId, CorsOriginIdError, DatasetSelector, EmailAddress,
    EmailError, GraphqlTag, InviteId, KeyId, OrganizationId, PrincipalId, RobotId, SegmentIdError,
    SegmentIdKind, UserId, WebhookId,
};
pub(crate) use project::MAX_LEN as MAX_PROJECT_ID_BYTES;
pub use project::{ProjectId, ProjectIdError};
pub use release::{RELEASE_DOCUMENT_PREFIX, ReleaseId, ReleaseIdError};
pub use revision::{ANONYMOUS_IDENTITY, Rev, RevisionError, SYSTEM_IDENTITY, TransactionId};
pub use variant::{VARIANT_DOCUMENT_PREFIX, VariantId, VariantIdError};
