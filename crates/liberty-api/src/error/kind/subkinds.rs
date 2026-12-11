//! [`NotFoundKind`] and [`BadRequestKind`]: client-visible 404 and 400
//! sub-classifications carried by [`ApiError`](super::ApiError).

use liberty_wire::error::codes::ErrorCode;

/// What a 404 [`ApiError::NotFound`](super::ApiError::NotFound) did not find:
/// the one table of its client-visible messages. The texts are unverified (no
/// oracle fixture settles them yet), so each keeps the spelling clients see
/// today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotFoundKind {
    /// A route the host does not serve (every non-CDN route on the CDN host).
    #[error("Not found")]
    Route,
    /// An inert endpoint whose answer is 404.
    #[error("Not Found")]
    InertEndpoint,
    /// No asset with the CDN path's id in its dataset.
    #[error("asset not found")]
    Asset,
    /// The dev login, disabled, or asked with a missing or wrong secret.
    #[error("The dev login is not enabled")]
    DevLogin,
    /// Password login is not enabled on this server.
    #[error("Password login is not enabled")]
    PasswordLogin,
    /// No GraphQL API is deployed at this dataset and tag (MGMT-R §2.8).
    #[error("GraphQL API not found")]
    GraphqlApi,
    /// A Media Library resource (`/media-libraries/{id}/…`): Liberty hosts
    /// none, so every id is missing (decision
    /// `2026-12-18-unhosted-client-resources`). The text is the one
    /// `@sanity/client`'s own tests give the hosted answer.
    #[error("Media Library not found")]
    MediaLibrary,
    /// A Canvas resource (`/canvases/{id}/…`): none is hosted here.
    #[error("Canvas not found")]
    Canvas,
    /// A dashboard resource (`/dashboards/{id}/…`): none is hosted here.
    #[error("Dashboard not found")]
    Dashboard,
    /// A knowledge base resource (`/knowledge-bases/{id}/…`): none is
    /// hosted here.
    #[error("Knowledge base not found")]
    KnowledgeBase,
}

/// The 400s clients tell apart by `error.type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadRequestKind {
    /// `httpBadRequest`: e.g. an unexpected body key, a bad cursor.
    HttpBadRequest,
    /// `httpInvalidQueryParamsError`: a `$param` URL value is not JSON.
    HttpInvalidQueryParams,
    /// `httpInvalidRequestBody`: the body is not valid JSON.
    HttpInvalidRequestBody {
        /// Whether the body was cut at the size limit.
        body_truncated: bool,
    },
    /// `validationError`: a parameter value is invalid.
    Validation,
}

impl BadRequestKind {
    /// The row of the wire error table.
    pub fn code(self) -> ErrorCode {
        match self {
            Self::HttpBadRequest => ErrorCode::HttpBadRequest,
            Self::HttpInvalidQueryParams => ErrorCode::HttpInvalidQueryParams,
            Self::HttpInvalidRequestBody { .. } => ErrorCode::HttpInvalidRequestBody,
            Self::Validation => ErrorCode::Validation,
        }
    }
}
