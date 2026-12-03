//! Domain identifiers shared by every Liberty crate: project and dataset
//! names, document and release ids, revisions, transaction ids, the tenant
//! scope, query perspectives and API versions; plus the two typed policy
//! homes every crate reads: [`Limits`] (operational budgets) and
//! [`Policy`] (behaviour that differs by API version).
//!
//! Every type is parsed once at the edge (`FromStr`, or serde, which runs
//! the same validation) and is valid from then on. Text-backed newtypes are
//! built with `nutype`, composite ones serialize through
//! `Display`/`FromStr`; all of them travel as plain JSON strings, so they
//! drop into wire DTOs unchanged.
//!
//! # Boundaries
//!
//! - No I/O, no clocks, no async; depends on no other Liberty crate. The
//!   one source of randomness is [`ThreadRandom`] (`rand`'s thread-local
//!   generator), behind the [`JitterSource`] port.
//! - Holds identifiers, versions, scope, perspective, dataset permissions and access modes, web origins, limits, version policies, the asset upload `meta=` fields
//!   and the telemetry catalog (names only; no OpenTelemetry dependency) only. Mutation and patch types live in
//!   `liberty-mutate`, HTTP shapes in `liberty-wire`, the document nesting limit and JavaScript number facts in
//!   `liberty-value`: anything added here recompiles the whole workspace.
//! - Version-gated behaviour is a row of the `policies!` table
//!   (`policy.rs`); no other code compares [`ApiVersion`]s. Budgets are
//!   fields of [`Limits`], and no consumer declares a copy.
//!
//! # Testing
//!
//! `cargo nextest run -p liberty-core`; every validation rule has a test
//! next to its type, and every policy row is tested at its version bounds.

//! # Modules
//!
//! - `access`: who may read a dataset without a grant (`aclMode`) and the
//!   dataset permissions a role grants, with the one text of a refusal for
//!   want of one.
//! - `client_address`: one client key for admission and rate limits.
//! - `id`: identifiers and their grammar (project, dataset, document,
//!   release and variant ids, revision and transaction ids, a document's
//!   `_type`, the document classes a change consumer admits
//!   (`DocumentClasses`); `id/asset` holds CDN asset ids, `id/manage` the
//!   management plane's ids and the e-mail address rule).
//! - `api_version`: the `/v<apiVersion>` path segment and its date, and
//!   `api_version!` for compile-time tables.
//! - `asset_meta`: the optional metadata fields an image upload asks for.
//! - `release_state`: the lifecycle states of a content release document.
//! - `scope`: the tenant scope every store operation runs in.
//! - `perspective`: which document variants a read sees.
//! - `policy`: behaviour that differs by API version, one table row each.
//! - `redacted`: the single `<redacted>` `Debug` marker and formatting
//!   helpers shared by secret, credential and digest types.
//! - `limits`: operational budgets, the one home of every budget.
//! - `origin`: one exact web origin as browsers send it (CORS allowlist,
//!   login redirects).
//! - `timing`: a transaction's instant ([`Timestamp`]) and its wire
//!   spellings, the RFC 3339 spelling of any instant ([`rfc3339`]), the
//!   wall-clock port ([`Clock`]; core reads no clock itself) and the one
//!   retry-delay policy ([`Backoff`]).
//! - `telemetry`: the instrument and attribute catalog, the one home of
//!   every telemetry name.
#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod access;
mod api_version;
mod asset_meta;
mod client_address;
mod graphql_change;
mod id;
mod limits;
mod origin;
mod perspective;
mod policy;
mod redacted;
mod release_state;
mod scope;
pub mod telemetry;
mod timing;

pub use access::{
    AclMode, AclModeError, ContentMcpPolicy, ContentMcpPolicyError, Permission, UnknownPermission,
    insufficient_permissions,
};
pub use api_version::{ApiDate, ApiVersion, ApiVersionError};
pub use asset_meta::MetaField;
pub use client_address::ClientAddress;
pub use graphql_change::{BreakingChangeType, DangerousChangeType};
pub use id::{
    ANONYMOUS_IDENTITY, AccessRequestId, AssetFamily, AssetHash, AssetId, AssetIdError, AssetKind,
    AuditEventId, CdnAssetId, CdnPath, CdnPathFault, CorsOriginId, CorsOriginIdError,
    DRAFTS_PREFIX, DatasetName, DatasetNameError, DatasetSelector, DocumentClasses, DocumentId,
    DocumentIdError, DocumentIdRef, DocumentType, DocumentTypeError, DocumentVariant, EmailAddress,
    EmailError, Extension, GraphqlTag, InviteId, KeyId, OrganizationId, PrincipalId, ProjectId,
    ProjectIdError, RELEASE_DOCUMENT_PREFIX, ReleaseId, ReleaseIdError, Rev, RevisionError,
    RobotId, SYSTEM_IDENTITY, SegmentIdError, SegmentIdKind, Sha1Hex, Sha256Hex, TransactionId,
    UserId, VARIANT_DOCUMENT_PREFIX, VERSIONS_PREFIX, VariantId, VariantIdError, WebhookId,
};
pub use limits::{
    AssetDemand, AssetLimits, AssetMemory, AuthLimits, BlobTransportLimits, BodyReadDeadline,
    CheckedLimits, DatabaseLimits, EvaluationMemory, GcBatch, GcGrace, GcGraceError, GraphqlLimits,
    GroqGrammar, HistoryLimits, HttpLimits, ImageLimits, ImportLimits, KeyColumnBounds,
    LimitViolation, Limits, LimitsError, ListenLimits, ManagementLimits, McpLimits,
    McpRequestBelowSpec, MemoryOverrides, MemoryPlan, MinDataRate, MinResponseRate, Parallelism,
    PatchLimits, PlanFit, PresenceLimits, PresenceLimitsError, QueryCacheLimits, QueryLimits,
    QueryMemory, ReleaseLimits, RequestLimits, ScanLimits, SessionLimits, SettingsLimits,
    StagingAgeBelowUploads, StagingAgeTooShort, StagingMaxAge, TelemetryLimits, ThreadOverrides,
    ThreadPlan, UploadMemoryBelowImageCap, WebhookLimits, WriteLimits,
};
pub use origin::{Origin, OriginError, OriginParts};
pub use perspective::{Perspective, PerspectiveError, PerspectiveLayer, PerspectiveStack};
pub use policy::{Policy, VersionRange};
pub use redacted::{REDACTED, fmt_redacted, redacted_option, redacted_patch};
pub use release_state::ReleaseState;
pub use scope::DatasetScope;
pub use timing::{
    Backoff, Clock, ClockError, Jitter, JitterSource, Retry, Rfc3339Error, ThreadRandom, Timestamp,
    TimestampOutOfRange, TimestampParseError, rfc3339,
};
