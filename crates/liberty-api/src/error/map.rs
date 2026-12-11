//! The mappings of other crates' failures onto [`ApiError`]: one
//! exhaustive `match` per error type, so a new variant cannot reach a
//! client unmapped.

use liberty_assets::{AssetError, BackendKind, BlobError, UnsupportedKind};
use liberty_auth::AuthError;
use liberty_core::{ClockError, Rfc3339Error, TimestampOutOfRange};
use liberty_image::exec::ExecError;
use liberty_store::StoreError;
use liberty_wire::{ExportParamError, ParamError, UploadParamError};
use tokio::task::JoinError;

use super::asset::AssetRefusal;
use super::internal::InternalKind;
use super::kind::{ApiError, BadRequestKind, NotFoundKind};
use crate::admission::GateKind;

/// Exhaustive mapping of store failures onto HTTP status classes. Record the
/// typed cause here; at the response boundary never emit raw DB error text.
impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::ProjectNotFound => Self::ProjectNotFound,
            StoreError::DatasetNotFound(scope) => Self::DatasetNotFound(scope),
            StoreError::GraphqlApiNotFound => Self::NotFound(NotFoundKind::GraphqlApi),
            StoreError::DatasetExists(scope) => Self::BadRequest {
                kind: BadRequestKind::Validation,
                description: format!("Dataset \"{}\" already exists", scope.dataset),
            },
            StoreError::AddonLimitExceeded { parent, profile } => Self::AddonLimitExceeded {
                parent: parent.dataset.to_string(),
                profile: profile.as_str(),
            },
            StoreError::TooManyCommentReplies { .. } => {
                Self::CollaborationBadRequest(error.to_string())
            }
            StoreError::InvalidAddonDatasetName { .. }
            | StoreError::InvalidDocument { .. }
            | StoreError::ImportInput(_)
            | StoreError::ScanTooLarge { .. } => Self::BadRequest {
                kind: BadRequestKind::Validation,
                description: error.to_string(),
            },
            StoreError::Overloaded(_) => {
                tracing::warn!(error.type = %error.error_type(), "no database connection free");
                Self::Overloaded(Some(GateKind::DbPool))
            }
            StoreError::TimedOut(_) => {
                tracing::warn!(error.type = %error.error_type(), "database statement timed out");
                Self::StatementTimeout
            }
            StoreError::Unavailable(_) => {
                tracing::error!(error.type = %error.error_type(), "database connection unavailable");
                Self::Unavailable(error.to_string())
            }
            StoreError::ExportSnapshotEnded(end) => {
                tracing::warn!(%end, "export ended early");
                Self::Internal(InternalKind::ExportSnapshotEnded(end))
            }
            StoreError::ReadOnlyMirrorReplica(_) => Self::PermissionDenied(
                "Dataset is an active read-only mirror replica; promote it before writing"
                    .to_owned(),
            ),
            StoreError::BlockingTask(join) => join.into(),
            other => internal_store_error(&other),
        }
    }
}

/// Store failures that cannot happen on a well-wired data-plane request
/// become 500s. Exhaustive over [`StoreError`].
fn internal_store_error(error: &StoreError) -> ApiError {
    match error {
        StoreError::PendingMigrations(_)
        | StoreError::SchemaMismatch(_)
        | StoreError::InvalidStoredValue { .. }
        | StoreError::PoolInUse(_)
        | StoreError::BlobDigestMismatch { .. }
        | StoreError::ClaimContention { .. }
        | StoreError::BlobNotClaimed { .. }
        | StoreError::OrganizationNotFound
        | StoreError::OrganizationSlugExists
        | StoreError::OrganizationNotEmpty
        | StoreError::ProjectNotEmpty
        | StoreError::CorsOriginNotFound
        | StoreError::CorsOriginExists(_)
        | StoreError::CorsOriginTooLong { .. }
        | StoreError::WebhookNameExists
        | StoreError::SealingKeyRefused
        | StoreError::GraphqlApiNotFound
        | StoreError::RoleNotFound { .. }
        | StoreError::CannotModifyBuiltinRole { .. }
        | StoreError::RoleInUse { .. }
        | StoreError::Database(_)
        | StoreError::MigrationBlocked(_)
        | StoreError::Migrate(_)
        | StoreError::PlanViolated(_)
        | StoreError::SnapshotClosed
        | StoreError::Effects { .. }
        | StoreError::Invariant(_)
        | StoreError::Clock(_)
        | StoreError::RefusedWrite(_)
        | StoreError::Import(_)
        | StoreError::MirrorNotActive(_)
        | StoreError::MirrorRevisionGap { .. }
        | StoreError::HistoryPruned
        | StoreError::RevisionNotFound(_)
        | StoreError::MirrorAlreadyRunning(_)
        | StoreError::MirrorTargetNotEmpty(_)
        | StoreError::ForkAssetUnavailable(_)
        | StoreError::NotImplemented(_)
        | StoreError::ReadOnlyMirrorReplica(_)
        | StoreError::ProjectNotFound
        | StoreError::DatasetNotFound(_)
        | StoreError::DatasetExists(_)
        | StoreError::AddonLimitExceeded { .. }
        | StoreError::TooManyCommentReplies { .. }
        | StoreError::InvalidAddonDatasetName { .. }
        | StoreError::InvalidDocument { .. }
        | StoreError::ImportInput(_)
        | StoreError::ScanTooLarge { .. }
        | StoreError::Overloaded(_)
        | StoreError::TimedOut(_)
        | StoreError::Unavailable(_)
        | StoreError::ExportSnapshotEnded(_)
        | StoreError::BlockingTask(_) => {
            tracing::error!(error.type = %error.error_type(), "store operation failed");
            ApiError::internal(error.to_string())
        }
    }
}

/// The one mapping of a blocking task that did not return. A panic is a
/// bug: 500, with the panic message kept private (never re-raised on the
/// request's task). A task the runtime cancelled (shutdown) never finished
/// its work: 503 `Overloaded`, so the client retries elsewhere or later.
/// `liberty-assets` keeps its own typed split (`AssetError::{Panicked,
/// Busy}`), which its mapping above sends to the same two rows.
impl From<JoinError> for ApiError {
    fn from(error: JoinError) -> Self {
        if error.is_panic() {
            Self::internal(format!("blocking task failed: {error}"))
        } else {
            tracing::warn!(%error, "blocking task cancelled");
            Self::Overloaded(None)
        }
    }
}

impl From<ParamError> for ApiError {
    fn from(error: ParamError) -> Self {
        let kind = match error {
            ParamError::Unknown(names) => return Self::UnknownQueryParameters { names },
            ParamError::InvalidJson { .. } | ParamError::OutOfRange { .. } => {
                BadRequestKind::HttpInvalidQueryParams
            }
            ParamError::NotBoolean { .. }
            | ParamError::MissingValue { .. }
            | ParamError::Repeated { .. }
            | ParamError::Invalid { .. }
            | ParamError::NotOneOf { .. }
            | ParamError::InvalidChoice { .. } => BadRequestKind::Validation,
        };
        Self::BadRequest {
            kind,
            description: error.to_string(),
        }
    }
}

/// An upload's refused query parameter is a refused parameter (400
/// `validationError`); `sourceName` or `sourceUrl` without `sourceId` is
/// one too.
impl From<UploadParamError> for ApiError {
    fn from(error: UploadParamError) -> Self {
        match error {
            UploadParamError::Param(error) => error.into(),
            UploadParamError::SourceWithoutId => Self::BadRequest {
                kind: BadRequestKind::Validation,
                description: error.to_string(),
            },
        }
    }
}

/// Export answers a repeated parameter and a bad cursor as `httpBadRequest`; any other refused parameter as every data
/// endpoint does.
impl From<ExportParamError> for ApiError {
    fn from(error: ExportParamError) -> Self {
        match error {
            ExportParamError::Param(ParamError::Repeated { .. })
            | ExportParamError::InvalidCursor(_) => Self::BadRequest {
                kind: BadRequestKind::HttpBadRequest,
                description: error.to_string(),
            },
            ExportParamError::Param(error) => error.into(),
        }
    }
}

/// The host's clock is wrong: 500, logged (an operator must fix it).
impl From<ClockError> for ApiError {
    fn from(error: ClockError) -> Self {
        tracing::error!(%error, "the wall clock cannot be read as a timestamp");
        Self::internal(error.to_string())
    }
}

/// An instant RFC 3339 cannot spell (a stored time past year 9999): 500.
impl From<Rfc3339Error> for ApiError {
    fn from(error: Rfc3339Error) -> Self {
        Self::internal(error.to_string())
    }
}

/// A stored timestamp outside the representable UTC range: 500.
impl From<TimestampOutOfRange> for ApiError {
    fn from(error: TimestampOutOfRange) -> Self {
        Self::internal(error.to_string())
    }
}

/// The one (exhaustive) mapping of asset failures: client refusals keep
/// their row (400, 403, 409, 413, 422); bad transform parameters and an
/// upload body that failed to arrive are 400 (the latter as every route
/// that reads a body answers it); a missing asset is 404; a full compute
/// pool or a blob store that cannot be reached is 503 (both momentary:
/// clients and CDNs retry a 503, not a 500); the rest are 500s with
/// private diagnostics. An anonymous request for a private asset takes
/// the auth row (fixture `private-asset-anonymous` settles the reference's
/// answer).
impl From<AssetError> for ApiError {
    fn from(error: AssetError) -> Self {
        match error {
            AssetError::NotFound => Self::NotFound(NotFoundKind::Asset),
            AssetError::Unsupported(UnsupportedKind::EmptyBody) => AssetRefusal::EmptyBody.into(),
            AssetError::Unsupported(UnsupportedKind::ImageType) => {
                AssetRefusal::UnsupportedImageType.into()
            }
            AssetError::InvalidImage(ExecError::Plan(ref cause)) => Self::BadRequest {
                kind: BadRequestKind::HttpInvalidQueryParams,
                description: cause.to_string(),
            },
            AssetError::InvalidParams(liberty_image::params::ParamError::OutOfRange {
                param,
                min,
                max,
                ..
            }) => Self::ImageParamOutOfRange { param, min, max },
            AssetError::InvalidParams(ref cause) => Self::BadRequest {
                kind: BadRequestKind::HttpInvalidQueryParams,
                description: cause.to_string(),
            },
            AssetError::Unauthenticated => AuthError::SessionNotFound.into(),
            AssetError::InvalidImage(ref cause) => {
                // The client gets Sanity's fixed text; the cause is logged.
                tracing::debug!(%cause, "invalid image");
                AssetRefusal::InvalidImage.into()
            }
            AssetError::TooLarge { limit } => AssetRefusal::TooLarge { limit }.into(),
            AssetError::BodyRead(_) => Self::BadRequest {
                kind: BadRequestKind::HttpInvalidRequestBody {
                    body_truncated: false,
                },
                description: error.to_string(),
            },
            AssetError::Busy => Self::Overloaded(None),
            AssetError::Blob(BlobError::Backend {
                kind: BackendKind::Unavailable,
                ref source,
            }) => {
                tracing::warn!(%source, "blob store unavailable");
                Self::Overloaded(None)
            }
            AssetError::HashCollision => AssetRefusal::HashCollision.into(),
            AssetError::Forbidden => AssetRefusal::PermissionDenied.into(),
            AssetError::Catalog(_)
            | AssetError::Blob(_)
            | AssetError::Documents(_)
            | AssetError::Headers(_)
            | AssetError::IdMismatch { .. }
            | AssetError::Panicked { .. } => Self::internal(error.to_string()),
        }
    }
}
