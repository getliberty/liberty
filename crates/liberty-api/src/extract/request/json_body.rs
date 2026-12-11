//! Request bodies and query strings as typed values, with Sanity's 400s.

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, FailedToBufferBody};
use axum::extract::{FromRequest, FromRequestParts, OptionalFromRequest, Query, Request};
use http::request::Parts;
use serde::de::DeserializeOwned;
use serde_json::error::Category;

use crate::admission::body_memory::BodyMemoryFull;
use crate::admission::{GateKind, RequestBudget};
use crate::error::{ApiError, BadRequestKind};

/// A JSON request body. Invalid JSON is 400 `httpInvalidRequestBody`
/// (`bodyTruncated` when the body exceeded the size limit); valid JSON of
/// the wrong shape is 400 `httpBadRequest`. As `Option<JsonBody<T>>`, an
/// empty body is `None` (endpoints whose body the client may leave out,
/// such as `client.datasets.create(name)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JsonBody<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for JsonBody<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        parse_json(&buffer(request, state).await?).map(Self)
    }
}

impl<S: Send + Sync, T: DeserializeOwned> OptionalFromRequest<S> for JsonBody<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Option<Self>, Self::Rejection> {
        let bytes = buffer(request, state).await?;
        if bytes.is_empty() {
            return Ok(None);
        }
        parse_json(&bytes).map(|value| Some(Self(value)))
    }
}

/// The raw body, read as [`JsonBody`] reads it (size limit, body memory,
/// the same 400s): for endpoints that parse it themselves (mutate, into
/// `liberty_value`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BodyBytes(pub Bytes);

impl<S: Send + Sync> FromRequest<S> for BodyBytes {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        buffer(request, state).await.map(Self)
    }
}

/// The whole body, within the endpoint's size limit, each frame charged to
/// the request's [`BodyMemory`](crate::admission::body_memory::BodyMemory)
/// before it is kept (503 when the server holds all the request text it
/// may).
async fn buffer<S: Send + Sync>(request: Request, state: &S) -> Result<Bytes, ApiError> {
    let request = match request.extensions().get::<RequestBudget>() {
        Some(budget) => {
            let memory = budget.body_memory.clone();
            request.map(|body| memory.meter(body))
        }
        None => request,
    };
    Bytes::from_request(request, state)
        .await
        .map_err(|rejection| body_unreadable(&rejection))
}

/// `bytes` as `T`, with Sanity's 400s.
pub(crate) fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(bytes).map_err(|error| ApiError::BadRequest {
        kind: match error.classify() {
            Category::Data => BadRequestKind::HttpBadRequest,
            Category::Io | Category::Syntax | Category::Eof => {
                BadRequestKind::HttpInvalidRequestBody {
                    body_truncated: false,
                }
            }
        },
        description: error.to_string(),
    })
}

/// Why the body could not be read: over the size limit
/// (`Limits::request.max_body_bytes`) is `bodyTruncated`; any other failure
/// (a broken stream) is not.
fn body_unreadable(rejection: &BytesRejection) -> ApiError {
    if caused_by::<BodyMemoryFull>(rejection) {
        return ApiError::Overloaded(Some(GateKind::Requests));
    }
    let body_truncated = matches!(
        rejection,
        BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))
    );
    ApiError::BadRequest {
        kind: BadRequestKind::HttpInvalidRequestBody { body_truncated },
        description: rejection.body_text(),
    }
}

/// Whether `E` is in `error`'s source chain.
pub(crate) fn caused_by<E: std::error::Error + 'static>(
    error: &(dyn std::error::Error + 'static),
) -> bool {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if error.is::<E>() {
            return true;
        }
        cause = error.source();
    }
    false
}

/// The URL query as `T` (unknown parameters are ignored unless `T` denies
/// them); a value of the wrong form is 400 `validationError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QueryParams<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for QueryParams<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Query(value) =
            Query::<T>::from_request_parts(parts, state)
                .await
                .map_err(|rejection| ApiError::BadRequest {
                    kind: BadRequestKind::Validation,
                    description: rejection.body_text(),
                })?;
        Ok(Self(value))
    }
}
