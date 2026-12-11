//! [`ApiError`]'s mapping onto rows of the wire error table, and its
//! constructors for runtime failures.

use http::StatusCode;
use liberty_wire::error::codes::ErrorCode;

use super::api::ApiError;
use crate::admission::GateKind;
use crate::error::internal::{InternalKind, RequiredExtension, Wiring};

impl ApiError {
    /// The row of the wire error table.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::UnknownHost(_) => ErrorCode::UnknownHost,
            Self::ProjectRequired => ErrorCode::ProjectRequired,
            Self::InvalidApiVersion(_) => ErrorCode::InvalidApiVersion,
            Self::InvalidDatasetName(_) => ErrorCode::InvalidDatasetName,
            Self::AddonLimitExceeded { .. } => ErrorCode::AddonLimitExceeded,
            Self::QueryParse { .. } => ErrorCode::QueryParse,
            Self::BadRequest { kind, .. } => kind.code(),
            Self::UnknownQueryParameters { .. } => ErrorCode::UnknownQueryParameters,
            Self::DatasetNotFound(_) => ErrorCode::DatasetNotFound,
            Self::ProjectNotFound => ErrorCode::ProjectNotFound,
            Self::MalformedAuthorization => ErrorCode::MalformedAuthorization,
            Self::MutationConflict { code, .. } => code.code(),
            Self::Mutation { failure, .. } | Self::ActionRefused(failure) => failure.code(),
            Self::ReleaseLimitExceeded { .. } => ErrorCode::ReleaseLimitExceeded,
            Self::TooManyCommits(_) => ErrorCode::TooManyCommits,
            Self::Throttled { .. } => ErrorCode::TooManyAuthAttempts,
            Self::ManagementThrottled { .. } | Self::ManagementQuotaExceeded(_) => {
                ErrorCode::TooManyManagementRequests
            }
            Self::ManagementConflict(_) => ErrorCode::ManagementConflict,
            Self::ManagementForbidden(_) => ErrorCode::ManagementForbidden,
            Self::PermissionDenied(_)
            | Self::ActionPermissionDenied { .. }
            | Self::ReadDenied(_) => ErrorCode::PermissionDenied,
            Self::ContentNotExcluded => ErrorCode::ContentNotExcluded,
            Self::Unauthenticated => ErrorCode::Unauthenticated,
            Self::NotFound(_) | Self::CommentNotFound(_) => ErrorCode::NotFound,
            Self::EndpointNotServed => ErrorCode::EndpointNotServed,
            Self::ImageParamOutOfRange { .. } => ErrorCode::ImageParamOutOfRange,
            Self::CollaborationBadRequest(_) => ErrorCode::CollaborationBadRequest,
            Self::CollaborationForbidden(_) => ErrorCode::CollaborationForbidden,
            Self::CollaborationConflict(_) => ErrorCode::CollaborationConflict,
            Self::Unauthorized { .. } => ErrorCode::Unauthorized,
            Self::NotImplemented { .. } => ErrorCode::NotImplemented,
            Self::Asset(refusal) => refusal.code(),
            Self::Overloaded(_) => ErrorCode::Overloaded,
            Self::Unavailable(_) => ErrorCode::Unavailable,
            Self::Timeout { .. } | Self::StatementTimeout => ErrorCode::Timeout,
            Self::ExportCursorTimeout => ErrorCode::ExportCursorTimeout,
            Self::Internal(_) => ErrorCode::Internal,
        }
    }

    /// The HTTP status of this error.
    pub fn status(&self) -> StatusCode {
        self.code().status()
    }

    /// The admission gate that refused or timed out this request, when it
    /// failed at an admission gate.
    pub(crate) const fn refused_gate(&self) -> Option<GateKind> {
        match self {
            Self::TooManyCommits(gate) => Some(*gate),
            Self::Overloaded(gate) | Self::Timeout { gate, .. } => *gate,
            _ => None,
        }
    }

    /// Preserve the operational distinction before returning the same public 503.
    pub(crate) fn unavailable(kind: &'static str, detail: &'static str) -> Self {
        tracing::error!(error.type = kind, "operation unavailable");
        Self::Unavailable(detail.to_owned())
    }

    /// A runtime failure, with private `detail` and a bare 500 response.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::Internal(InternalKind::Failure(detail.into()))
    }

    /// A router built without the layer that `used_by` reads.
    pub fn missing_layer(used_by: &'static str, needs: RequiredExtension) -> Self {
        Self::Internal(InternalKind::Wiring(Wiring::MissingLayer {
            used_by,
            needs,
        }))
    }
}
