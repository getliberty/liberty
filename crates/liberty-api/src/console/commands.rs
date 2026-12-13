//! One route per opted-in catalog read, and the status of a refusal for
//! reads and writes alike. The service rechecks exposure, scopes,
//! permissions and rate limits on every request.

use std::sync::Arc;

use axum::extract::{State, rejection::JsonRejection};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, post};
use axum::{Extension, Json};
use http::StatusCode;
use liberty_manage::{CallContext, CommandName, Mode, Outcome, ValidationError};
use serde_json::Value;

use liberty_wire::error::codes::ErrorCode;

use super::Console;
use super::envelope::{Applied, Refusal, RefusalCode};

pub(super) fn route(name: CommandName) -> MethodRouter<Arc<Console>> {
    post(
        move |State(state): State<Arc<Console>>,
              Extension(context): Extension<CallContext>,
              input: Result<Json<Value>, JsonRejection>| async move {
            let input = match input {
                Ok(Json(input)) => input,
                Err(rejection) => return super::browser::rejected_json(&rejection).into_response(),
            };
            match state
                .service
                .run_named(&context, name.as_str(), input, Mode::Apply, None)
                .await
            {
                Ok(Outcome::Applied(result)) => Json(Applied { result }).into_response(),
                Ok(Outcome::WouldApply(_)) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                Err(error) => failure(&error),
            }
        },
    )
}

/// Bounded category attached to an internal failure for the request log.
#[derive(Clone, Copy)]
pub(super) struct FailureKind(pub(super) &'static str);

/// The bare status of a refusal, or a 400 [`Refusal`] when a field rule (such
/// as GROQ syntax) rejects a read input. Reveals no store or tenant details.
pub(super) fn failure(error: &liberty_manage::Error) -> Response {
    if let liberty_manage::Error::Invalid(ValidationError::Field { field, reason }) = error {
        let body = Refusal {
            code: RefusalCode::Invalid,
            message: reason.clone(),
            field: Some(*field),
        };
        return (StatusCode::BAD_REQUEST, Json(body)).into_response();
    }
    // A tenant refusal must reveal no more than an absent resource.
    // The compatibility API's 401 would incorrectly end the browser session.
    let code = match error {
        liberty_manage::Error::Forbidden { .. }
        | liberty_manage::Error::AboveRoleCeiling { .. } => ErrorCode::NotFound,
        _ => error.wire_code(),
    };
    let mut response = code.status().into_response();
    if code == ErrorCode::Internal {
        response
            .extensions_mut()
            .insert(FailureKind(internal_kind(error)));
    }
    if let liberty_manage::Error::RateLimited { retry_after } = error {
        response.headers_mut().insert(
            http::header::RETRY_AFTER,
            crate::error::retry_after_value(*retry_after),
        );
    }
    response
}

fn internal_kind(error: &liberty_manage::Error) -> &'static str {
    use liberty_manage::Error;
    match error {
        Error::ContentRead(_) => "content_read",
        Error::ContentWrite(_) => "content_write",
        Error::Store(_) => "store",
        Error::Seal(_) => "seal",
        Error::KeyFileStale { .. } => "key_file_stale",
        Error::Output { .. } => "output_encode",
        Error::AuditChange { .. } => "audit_encode",
        _ => "internal",
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use http::{StatusCode, header};
    use liberty_manage::Error;

    use super::failure;

    #[test]
    fn management_limit_preserves_the_retry_window_without_a_body() {
        let response = failure(&Error::RateLimited {
            retry_after: Duration::from_millis(1001),
        });
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "2");
        assert!(!response.headers().contains_key(header::CONTENT_TYPE));
    }

    #[test]
    fn a_role_above_the_callers_ceiling_answers_like_a_tenant_refusal() {
        let response = failure(&Error::AboveRoleCeiling {
            role: "administrator".to_owned(),
        });
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn timeout_and_unavailable_answer_504_and_503_without_internal_fault() {
        assert_eq!(
            failure(&Error::Timeout).status(),
            StatusCode::GATEWAY_TIMEOUT
        );
        assert_eq!(
            failure(&Error::Unavailable).status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
}
