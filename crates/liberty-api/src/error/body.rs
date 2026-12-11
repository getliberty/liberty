//! Sanity's two error bodies (Content Lake envelope, Boom) and the
//! response and listener event that carry them.

use axum::Json;
use axum::response::{IntoResponse, Response};
use http::{HeaderValue, StatusCode, header};
use liberty_core::Permission;
use liberty_wire::error::codes::{
    ErrorCode, ErrorShape, STREAM_INTERNAL_ERROR_DESCRIPTION, STREAM_INTERNAL_ERROR_TYPE,
    SanityErrorCode,
};
use liberty_wire::{BoomErrorBody, ChannelError, LakeError, LakeErrorBody, LakeErrorItem};

use super::internal::InternalKind;
use super::kind::{ApiError, BadRequestKind};
use super::write::MUTATION_FAILED;
use crate::telemetry::RefusedBy;

/// `Retry-After` of every 503 (load shed, no database connection, the
/// database gone): overload is momentary, so one second; clients that
/// ignore the header retry on their own back-off.
const RETRY_AFTER_SECONDS: u16 = 1;

/// `error` as the one item, at `index`, of a `mutationError` described by
/// `description`.
fn mutation_envelope(item: LakeError, index: Option<usize>, description: String) -> LakeError {
    LakeError {
        kind: ErrorCode::MutationError.error_type().map(str::to_owned),
        description,
        items: Some(vec![LakeErrorItem { error: item, index }]),
        ..LakeError::default()
    }
}

/// The `insufficientPermissionsError` item (`kind`) refusing a write for
/// `reason`, naming the `permission` that was missing when the hosted API does.
fn permission_item(
    kind: Option<String>,
    reason: &str,
    permission: Option<Permission>,
) -> LakeError {
    LakeError {
        kind,
        description: reason.to_owned(),
        permission: permission.map(|permission| permission.as_str().to_owned()),
        ..LakeError::default()
    }
}

#[derive(Clone, Copy)]
enum Boundary {
    Response,
    Stream,
}

impl ApiError {
    /// Classify the failure without rendering private diagnostics, including
    /// errors constructed directly outside the store mapping.
    fn report_failure(&self, boundary: Boundary) {
        let (kind, message) = match self {
            Self::Internal(detail) => {
                let class = match detail {
                    // The mapping already reported this expected end at warn.
                    InternalKind::ExportSnapshotEnded(_) => return,
                    InternalKind::Wiring(_) => "wiring",
                    InternalKind::Failure(_) => "internal",
                };
                (class, "internal error")
            }
            Self::Unavailable(_) => ("unavailable", "database unavailable"),
            _ => return,
        };
        match boundary {
            Boundary::Response => tracing::error!(error.type = kind, "{message}"),
            Boundary::Stream => tracing::error!(error.type = kind, "{message} in a stream"),
        }
    }

    fn client_message(&self) -> String {
        match self {
            Self::Internal(_) => "Internal Server Error".to_owned(),
            _ => self.to_string(),
        }
    }

    /// The Content Lake envelope.
    pub(super) fn lake_body(&self) -> LakeErrorBody {
        let mut error = LakeError {
            kind: self.code().error_type().map(str::to_owned),
            description: self.client_message(),
            ..LakeError::default()
        };
        match self {
            Self::QueryParse {
                query, start, end, ..
            } => {
                error.query = Some(query.clone());
                error.start = *start;
                error.end = *end;
            }
            Self::BadRequest {
                kind: BadRequestKind::HttpInvalidRequestBody { body_truncated },
                ..
            } => error.body_truncated = Some(*body_truncated),
            Self::UnknownQueryParameters { names } => error.names = Some(names.clone()),
            // The hosted shapes (oracle `mutate-revision-checks`,
            // `document-actions`): a refused mutation is a `mutationError`
            // with the typed error as its item; a refused action sends the
            // typed error alone.
            Self::Mutation {
                failure,
                index: Some(index),
            } => {
                error = mutation_envelope(failure.lake_error(), Some(*index), self.to_string());
            }
            Self::Mutation { index: None, .. } => {
                error.kind = ErrorCode::MutationError.error_type().map(str::to_owned);
            }
            Self::ActionRefused(failure) => error = failure.lake_error(),
            Self::MutationConflict { id, .. } => error.id.clone_from(id),
            Self::ReleaseLimitExceeded { limit, .. } => {
                error.limit = Some(u64::from(*limit));
            }
            Self::ActionPermissionDenied {
                permission,
                index,
                reason,
            } => {
                let item = permission_item(error.kind.take(), reason, Some(*permission));
                error = mutation_envelope(item, Some(*index), self.to_string());
            }
            // a refused write is a `mutationError`
            // whose item is the `insufficientPermissionsError`. No oracle
            // case records a refused write on `/data/mutate`: the bare
            // prefix.
            Self::PermissionDenied(reason) => {
                let item = permission_item(error.kind.take(), reason, None);
                error = mutation_envelope(item, None, MUTATION_FAILED.to_owned());
            }
            _ => {}
        }
        LakeErrorBody { error }
    }

    /// The gateway (Boom) body.
    pub(super) fn boom_body(&self) -> BoomErrorBody {
        let status = self.status();
        let error_code = match self {
            Self::Unauthorized { error_code, .. } => *error_code,
            Self::ProjectNotFound => Some(SanityErrorCode::ProjectNotFound),
            _ => None,
        };
        // Sanity omits the reason phrase on a malformed Authorization header;
        // 524 is a Cloudflare extension with no IANA canonical reason phrase.
        let error = match self {
            Self::MalformedAuthorization => None,
            Self::ExportCursorTimeout => Some("A Timeout Occurred".to_owned()),
            // The hosted reason (oracle `missing-dataset`).
            Self::DatasetNotFound(_) => Some("Dataset not found".to_owned()),
            _ => status.canonical_reason().map(str::to_owned),
        };
        BoomErrorBody {
            status_code: status.as_u16(),
            error,
            message: self.client_message(),
            error_code,
        }
    }
}

impl ApiError {
    /// This error as the payload of a listener `channelError` event: the
    /// same body its HTTP response would carry.
    pub(crate) fn channel_error(&self) -> ChannelError {
        match self.code().shape() {
            ErrorShape::Lake => ChannelError::Lake(Box::new(self.lake_body())),
            ErrorShape::Boom => ChannelError::Boom(self.boom_body()),
        }
    }
}

impl ApiError {
    /// This error as the last line of an NDJSON stream that already
    /// answered 200 (the line ends the stream): the
    /// Content Lake envelope, with the same redaction as a whole response.
    pub(crate) fn stream_error(&self) -> LakeErrorBody {
        self.report_failure(Boundary::Stream);
        self.lake_body()
    }

    /// This error as the last line of an NDJSON export stream after 200
    /// headers were sent: always carries `error.type`
    /// (`internalError` with `"Internal server error"` for internal failures).
    pub(crate) fn export_stream_error(&self) -> LakeErrorBody {
        let mut body = self.stream_error();
        if matches!(self, Self::Internal(_)) {
            STREAM_INTERNAL_ERROR_DESCRIPTION.clone_into(&mut body.error.description);
        }
        if body.error.kind.is_none() {
            body.error.kind = Some(STREAM_INTERNAL_ERROR_TYPE.to_owned());
        }
        body
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        self.report_failure(Boundary::Response);
        let mut response = match self.code().shape() {
            ErrorShape::Lake => (status, Json(self.lake_body())).into_response(),
            ErrorShape::Boom => (status, Json(self.boom_body())).into_response(),
        };
        if let Self::Throttled { retry_after } | Self::ManagementThrottled { retry_after } = &self {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, retry_after_value(*retry_after));
        } else if status == StatusCode::SERVICE_UNAVAILABLE {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(RETRY_AFTER_SECONDS));
        }
        if let Some(gate) = self.refused_gate() {
            response.extensions_mut().insert(RefusedBy(gate));
        }
        response
    }
}

/// Rounds `wait` up to whole seconds, at least 1, for HTTP `Retry-After`.
pub(crate) fn retry_after_value(wait: std::time::Duration) -> HeaderValue {
    let ceil = if wait.subsec_nanos() > 0 {
        wait.as_secs().saturating_add(1)
    } else {
        wait.as_secs()
    };
    HeaderValue::from(ceil.max(1))
}

#[cfg(test)]
mod tests {
    use http::StatusCode;
    use serde_json::json;

    use crate::error::ApiError;
    use liberty_store::StoreError;
    use liberty_testkit::TraceCapture;
    use tracing_subscriber::layer::SubscriberExt as _;

    /// OQ-18 / Plan Q10: `releaseLimitExceededError` is top-level with `limit`
    /// (read by Studio's `isReleaseLimitError` as `error.details.limit`).
    #[test]
    fn release_limit_exceeded_uses_lake_envelope_with_limit() {
        let error = ApiError::ReleaseLimitExceeded {
            description: "release limit exceeded (limit 5)".into(),
            limit: 5,
        };
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            serde_json::to_value(error.lake_body()).unwrap(),
            json!({"error": {
                "type": "releaseLimitExceededError",
                "description": "release limit exceeded (limit 5)",
                "limit": 5
            }})
        );
    }

    #[test]
    fn export_cursor_timeout_uses_524_boom_body_with_error_reason() {
        let error = ApiError::ExportCursorTimeout;
        assert_eq!(error.status().as_u16(), 524);
        let body = serde_json::to_value(error.boom_body()).unwrap();
        assert_eq!(body["statusCode"], 524);
        assert_eq!(body["error"], "A Timeout Occurred");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "{body}"
        );
    }

    #[test]
    fn response_and_stream_logs_never_render_private_error_details() {
        use axum::response::IntoResponse as _;

        const PRIVATE: &str = "private-diagnostic-value";
        let traces = TraceCapture::default();
        let subscriber = tracing_subscriber::registry().with(traces.clone());
        tracing::subscriber::with_default(subscriber, || {
            for error in [
                ApiError::internal(PRIVATE),
                ApiError::Unavailable(PRIVATE.into()),
            ] {
                assert!(format!("{error:?}").contains(PRIVATE));
                assert!(!error.boom_body().message.contains(PRIVATE));
                assert!(!error.stream_error().error.description.contains(PRIVATE));
                assert_eq!(error.clone().into_response().status(), error.status());
            }
        });
        let events = traces.events();
        assert_eq!(events.len(), 4);
        for event in events {
            assert!(!format!("{event:?}").contains(PRIVATE));
            assert!(event.fields.contains_key("error.type"));
        }
    }

    #[test]
    fn database_refusals_log_only_the_bounded_cause() {
        const PRIVATE: &str = "private-driver-error";
        let cause = || sqlx::Error::Io(std::io::Error::other(PRIVATE));
        for failure in [
            StoreError::TimedOut(cause()),
            StoreError::Overloaded(cause()),
            StoreError::Unavailable(cause()),
            StoreError::RefusedWrite(liberty_store::RefusedWrite {
                what: "contract rejected",
                source: cause(),
            }),
        ] {
            let traces = TraceCapture::default();
            let subscriber = tracing_subscriber::registry().with(traces.clone());
            let error = tracing::subscriber::with_default(subscriber, || ApiError::from(failure));
            assert!(!error.boom_body().message.contains(PRIVATE));
            assert!(!error.lake_body().error.description.contains(PRIVATE));
            let events = traces.events();
            assert_eq!(events.len(), 1);
            assert!(!format!("{events:?}").contains(PRIVATE));
            assert_eq!(events[0].fields["error.type"], "io");
        }
    }
}
