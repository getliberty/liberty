//! The one handler answering inert rows: it finds its row by the route
//! that matched and sends the row's fixed answer for the row's method;
//! any other method gets the shared 501.

use std::sync::Arc;

use axum::extract::{FromRequestParts, MatchedPath, Request};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, any};
use http::StatusCode;
use http::header::CONTENT_TYPE;

use super::table::{Answer, ROWS};
use crate::error::{ApiError, InternalKind, NotFoundKind, Wiring};
use crate::extract::ApiVersion;
use crate::framework::{Scope, not_implemented};
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    any(answer)
}

async fn answer(request: Request) -> Response {
    let (mut parts, body) = request.into_parts();
    if let Err(error) = ApiVersion::from_request_parts(&mut parts, &()).await {
        return error.into_response();
    }
    let Some(matched) = parts.extensions.get::<MatchedPath>() else {
        return ApiError::Internal(InternalKind::Wiring(Wiring::UnmatchedRoute)).into_response();
    };
    let Some(row) = ROWS.iter().find(|row| row.path == matched.as_str()) else {
        return ApiError::Internal(InternalKind::Wiring(Wiring::NoInertRow {
            path: matched.as_str().to_owned(),
        }))
        .into_response();
    };
    if !row.verb.is(&parts.method) {
        let request = Request::from_parts(parts, body);
        return not_implemented(Scope::Versioned, request)
            .await
            .into_response();
    }
    match row.answer {
        Answer::Json(body) => {
            (StatusCode::OK, [(CONTENT_TYPE, "application/json")], body).into_response()
        }
        Answer::NoContent => StatusCode::NO_CONTENT.into_response(),
        Answer::NotFound => ApiError::NotFound(NotFoundKind::InertEndpoint).into_response(),
        Answer::Missing(kind) => ApiError::NotFound(kind).into_response(),
    }
}
