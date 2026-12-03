//! Every error Liberty sends, as one table: HTTP status, body shape and
//! (for Content Lake errors) the `error.type` string clients match on. `liberty-api` maps its errors onto these rows;
//! nothing else names a status or a type string.

use http::StatusCode;
use serde::{Deserialize, Serialize};

/// Which of Sanity's two error bodies a code uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorShape {
    /// `{"error": {"type", "description", …}}` (data errors).
    Lake,
    /// `{"statusCode", "error", "message"}` (gateway, routing, auth).
    Boom,
}

/// The literals of the mid-stream internal failure line, as macros so
/// [`STREAM_INTERNAL_ERROR_LINE`] is built from the same text (`concat!`
/// takes literals only).
macro_rules! stream_internal_error {
    (type) => {
        "internalError"
    };
    (description) => {
        "Internal server error"
    };
}

/// The `error.type` of a mid-stream internal failure line on NDJSON export
/// streams.
pub const STREAM_INTERNAL_ERROR_TYPE: &str = stream_internal_error!(type);

/// The `error.description` of a mid-stream internal failure line.
pub const STREAM_INTERNAL_ERROR_DESCRIPTION: &str = stream_internal_error!(description);

/// The hosted mid-stream internal failure line of an export, byte for byte
/// (its key order too; without the newline).
pub const STREAM_INTERNAL_ERROR_LINE: &str = concat!(
    r#"{"error":{"description":""#,
    stream_internal_error!(description),
    r#"","type":""#,
    stream_internal_error!(type),
    r#""}}"#
);

/// Status 524 ("A Timeout Occurred"): export cursor window elapsed before any
/// document was emitted.
const EXPORT_CURSOR_TIMEOUT_CODE: u16 = 524;

/// Declares [`ErrorCode`] and its table in one place.
macro_rules! error_codes {
    ($($(#[doc = $doc:literal])* $name:ident => $status:tt, $shape:ident $(($kind:literal))?;)*) => {
        /// An error Liberty sends; see the table in this module's source.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum ErrorCode {
            $($(#[doc = $doc])* $name,)*
        }

        impl ErrorCode {
            /// Every code, in table order.
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            /// The HTTP status as a `u16`; checked at compile time by
            /// [`ConflictCode::new`].
            pub const fn status_u16(self) -> u16 {
                match self {
                    $(Self::$name => error_codes!(@u16 $status),)*
                }
            }

            /// The HTTP status; a table row naming an unknown `StatusCode`
            /// constant does not compile.
            pub fn status(self) -> StatusCode {
                match self {
                    $(Self::$name => error_codes!(@status $status),)*
                }
            }

            /// The body shape.
            pub const fn shape(self) -> ErrorShape {
                match self {
                    $(Self::$name => ErrorShape::$shape,)*
                }
            }

            /// The `error.type` of a [`ErrorShape::Lake`] body.
            pub fn error_type(self) -> Option<&'static str> {
                match self {
                    $(Self::$name => error_codes!(@kind $($kind)?),)*
                }
            }
        }
    };
    (@u16 $status:ident) => { StatusCode::$status.as_u16() };
    (@u16 524) => { EXPORT_CURSOR_TIMEOUT_CODE };
    (@status $status:ident) => { StatusCode::$status };
    (@status 524) => {
        match StatusCode::from_u16(EXPORT_CURSOR_TIMEOUT_CODE) {
            Ok(code) => code,
            Err(invalid) => {
                debug_assert!(false, "524 is a valid HTTP status code: {invalid}");
                StatusCode::GATEWAY_TIMEOUT
            }
        }
    };
    (@kind $kind:literal) => { Some($kind) };
    (@kind) => { None };
}

error_codes! {
    /// The `Host` header addresses nothing this server serves.
    UnknownHost => BAD_REQUEST, Boom;
    /// A project endpoint was called without a project.
    ProjectRequired => BAD_REQUEST, Boom;
    /// The `/v<apiVersion>` segment is invalid.
    InvalidApiVersion => BAD_REQUEST, Boom;
    /// The `{dataset}` segment is invalid.
    InvalidDatasetName => BAD_REQUEST, Boom;
    /// An addon dataset of the requested profile already exists for the parent dataset.
    AddonLimitExceeded => BAD_REQUEST, Boom;
    /// A collaboration comments request failed input validation (400 Boom).
    CollaborationBadRequest => BAD_REQUEST, Boom;
    /// A collaboration comments request was refused by authorization (403 Boom).
    CollaborationForbidden => FORBIDDEN, Boom;
    /// A collaboration comments write conflicted with existing state (409 Boom).
    CollaborationConflict => CONFLICT, Boom;
    /// The GROQ query does not parse.
    QueryParse => BAD_REQUEST, Lake("queryParseError");
    /// A malformed request (e.g. an unexpected body key, a bad cursor).
    HttpBadRequest => BAD_REQUEST, Lake("httpBadRequest");
    /// A `$param` URL value is not JSON.
    HttpInvalidQueryParams => BAD_REQUEST, Lake("httpInvalidQueryParamsError");
    /// The request body is not valid JSON (`bodyTruncated` says whether
    /// it was cut at the size limit).
    HttpInvalidRequestBody => BAD_REQUEST, Lake("httpInvalidRequestBody");
    /// A parameter value is invalid (`visibility`, `effectFormat`, an id).
    Validation => BAD_REQUEST, Lake("validationError");
    /// Unknown URL query parameters (`names` lists them).
    UnknownQueryParameters => BAD_REQUEST, Lake("httpUnknownQueryStringParameters");
    /// A malformed `Authorization` header (Boom without `error`).
    MalformedAuthorization => BAD_REQUEST, Boom;
    // The write path and history (§7.2, §10.3).
    // The document errors follow the oracle fixtures (`patch-missing-document`,
    // `mutate-revision-checks`, `document-actions`); a `mutationError` wraps
    // them as its items, a refused action sends one alone.
    /// A mutation is invalid (`items` names the failing one).
    MutationError => BAD_REQUEST, Lake("mutationError");
    /// A document a mutation or an action needs does not exist (`id`).
    DocumentNotFound => NOT_FOUND, Lake("documentNotFoundError");
    /// An endpoint the request's API version does not serve: the bare
    /// `{"error":{"type":"httpNotFound"}}` (oracle `document-actions`,
    /// `/v1/data/actions`).
    EndpointNotServed => NOT_FOUND, Lake("httpNotFound");
    /// A delete action would leave a draft or version of the document it
    /// did not list in `includeDrafts` (§5.4: 409; no oracle case yet).
    ActionUnlistedDraft => CONFLICT, Lake("actionError");
    /// A content release action exceeded a configured release or version
    /// limit (`limit` names the cap; §5.3, OQ-18 default 400).
    ReleaseLimitExceeded => BAD_REQUEST, Lake("releaseLimitExceededError");
    /// A dataset is at `Limits.write.max_concurrent_commits_per_dataset`.
    TooManyCommits => TOO_MANY_REQUESTS, Boom;
    /// A client address or account exceeded the failed-authentication quota (SEC-8).
    TooManyAuthAttempts => TOO_MANY_REQUESTS, Boom;
    /// A management command rejected its input or needs confirmation.
    ManagementInput => BAD_REQUEST, Boom;
    /// The row changed identity between confirmation and execution.
    ManagementConfirmationStale => CONFLICT, Boom;
    /// A management change collides with current state (a pending invite, a membership).
    ManagementConflict => CONFLICT, Boom;
    /// A credential kind the management call never takes (rotating a non-API token).
    ManagementForbidden => FORBIDDEN, Boom;
    /// A client address or principal exceeded a management quota.
    TooManyManagementRequests => TOO_MANY_REQUESTS, Boom;
    /// The caller may not do this (a viewer writing, history without the
    /// history permission).
    PermissionDenied => FORBIDDEN, Lake("insufficientPermissionsError");
    /// History transactions without `excludeContent=true` (fixture
    /// `history-reads`); a distinct type from [`Self::PermissionDenied`].
    ContentNotExcluded => FORBIDDEN, Lake("permissionDeniedError");
    /// No valid credentials on a history stream, as an NDJSON error line
    /// (Studio maps it to `SIO-401-ANF`).
    Unauthenticated => UNAUTHORIZED, Lake("unauthenticatedError");
    /// `create` on an existing id.
    DocumentAlreadyExists => CONFLICT, Lake("documentAlreadyExistsError");
    /// `ifRevisionID` does not match.
    RevisionMismatch => CONFLICT, Lake("documentRevisionIDDoesNotMatchError");
    /// The transaction id was used before (Studio reads it as success).
    TransactionAlreadyExists => CONFLICT, Lake("transactionAlreadyExistsError");
    /// Commit contention; Studio retries with the same transaction id.
    TransactionConflict => CONFLICT, Lake("transactionConflictError");
    /// No valid credentials.
    Unauthorized => UNAUTHORIZED, Boom;
    /// The addressed resource does not exist.
    NotFound => NOT_FOUND, Boom;
    /// The project does not exist (`errorCode` `SIO-404-PNF`).
    ProjectNotFound => NOT_FOUND, Boom;
    /// The dataset does not exist (message text: OQ-14).
    DatasetNotFound => NOT_FOUND, Boom;
    /// The endpoint is not implemented yet.
    NotImplemented => NOT_IMPLEMENTED, Boom;
    // Assets ("Errors"). Statuses from Sanity's
    // docs; body shapes and texts unverified until the image CDN reference
    // fixtures are recorded.
    /// An asset upload with an empty body.
    EmptyAssetBody => BAD_REQUEST, Boom;
    /// An image upload whose bytes are no image type Liberty reads
    /// (`Unsupported image type`).
    UnsupportedImageType => BAD_REQUEST, Boom;
    /// The caller may not create the asset document
    /// (`insufficientPermissionsError`).
    AssetPermissionDenied => FORBIDDEN, Lake("insufficientPermissionsError");
    /// An upload whose SHA-1 matches a stored asset with different bytes.
    /// Liberty only: Sanity would return the other asset; no client can
    /// meet it without crafting a SHA-1 collision.
    AssetHashCollision => CONFLICT, Lake("assetHashCollisionError");
    /// An upload over its size limit.
    UploadTooLarge => PAYLOAD_TOO_LARGE, Boom;
    /// A CDN transform parameter outside its range (`fp-x=10`): the hosted
    /// CDN's Boom 400 `Parameter "fp-x" must be between 0 and 1` (oracle
    /// fixture `cdn-focal-point`).
    ImageParamOutOfRange => BAD_REQUEST, Boom;
    /// An image that cannot be decoded (`Invalid image, could not process`).
    InvalidImage => UNPROCESSABLE_ENTITY, Boom;
    /// The server is at its concurrency limit (load shed, or no database
    /// connection free in time). Clients retry GETs and query POSTs on 503. Status and text unverified against the
    /// reference.
    Overloaded => SERVICE_UNAVAILABLE, Boom;
    /// The database cannot be reached or went away. The same 503 clients
    /// retry; a row of its own so logs and alerts tell an outage from load.
    /// Status and text unverified against the reference.
    Unavailable => SERVICE_UNAVAILABLE, Boom;
    /// The request (or one of its database statements) did not finish
    /// within the server's time limit. Not in the clients' retry set, so an
    /// expensive query is not re-sent. Status and text unverified against
    /// the reference.
    Timeout => GATEWAY_TIMEOUT, Boom;
    /// Export cursor window elapsed before any document could be emitted
    /// (HTTP 524).
    ExportCursorTimeout => 524, Boom;
    /// A bug or infrastructure failure.
    Internal => INTERNAL_SERVER_ERROR, Boom;
}

/// An [`ErrorCode`] whose status is 409: the conflicts Studio tells apart by
/// `error.type`. The constants are checked at compile time, and a test pins
/// that they cover every 409 row of the table, so this is not a second list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictCode(ErrorCode);

impl ConflictCode {
    /// Every Lake conflict: the 409 [`ErrorShape::Lake`] rows of the table, in
    /// table order.
    pub fn all() -> impl Iterator<Item = Self> {
        ErrorCode::ALL
            .iter()
            .filter(|code| {
                code.status() == StatusCode::CONFLICT && code.shape() == ErrorShape::Lake
            })
            .map(|&code| Self::new(code))
    }

    /// `code` as a Lake conflict; evaluated in a `const`, a code that is not a
    /// 409 [`ErrorShape::Lake`] row fails the build.
    pub const fn new(code: ErrorCode) -> Self {
        assert!(
            code.status_u16() == StatusCode::CONFLICT.as_u16(),
            "not a 409 row of the error table"
        );
        assert!(
            matches!(code.shape(), ErrorShape::Lake),
            "not a Lake-shaped 409 row of the error table"
        );
        Self(code)
    }

    /// The row of the error table.
    pub const fn code(self) -> ErrorCode {
        self.0
    }
}

/// The `errorCode` values of Boom bodies that Studio acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SanityErrorCode {
    /// Session expired: Studio logs out.
    #[serde(rename = "SIO-401-AEX")]
    SessionExpired,
    /// Session not found: Studio logs out.
    #[serde(rename = "SIO-401-ANF")]
    SessionNotFound,
    /// Project not found: Studio runs its CORS diagnosis.
    #[serde(rename = "SIO-404-PNF")]
    ProjectNotFound,
    /// Any code Liberty does not know (read side only).
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lake_codes_have_a_type_and_boom_codes_none() {
        for code in ErrorCode::ALL {
            assert_eq!(
                code.error_type().is_some(),
                code.shape() == ErrorShape::Lake,
                "{code:?}"
            );
            let status = code.status();
            assert!(
                status.is_client_error() || status.is_server_error(),
                "{code:?}"
            );
        }
        assert_eq!(ErrorCode::QueryParse.error_type(), Some("queryParseError"));
        assert_eq!(
            ErrorCode::TransactionAlreadyExists.status(),
            StatusCode::CONFLICT
        );
        assert_eq!(ErrorCode::ExportCursorTimeout.status().as_u16(), 524);
    }

    #[test]
    fn conflict_codes_are_the_409_rows() {
        let all: Vec<ErrorCode> = ConflictCode::all().map(ConflictCode::code).collect();
        assert!(all.contains(&ErrorCode::TransactionAlreadyExists));
        assert!(
            all.iter()
                .all(|code| code.status() == StatusCode::CONFLICT
                    && code.shape() == ErrorShape::Lake)
        );
        assert_eq!(
            all.len(),
            ErrorCode::ALL
                .iter()
                .filter(|c| c.status() == StatusCode::CONFLICT && c.shape() == ErrorShape::Lake)
                .count()
        );
        assert_eq!(
            ErrorCode::CollaborationConflict.status(),
            StatusCode::CONFLICT
        );
        assert_eq!(ErrorCode::CollaborationConflict.shape(), ErrorShape::Boom);
    }

    #[test]
    fn sanity_error_codes_use_their_wire_spelling() {
        assert_eq!(
            serde_json::to_string(&SanityErrorCode::SessionNotFound).unwrap(),
            "\"SIO-401-ANF\""
        );
        let unknown: SanityErrorCode = serde_json::from_str("\"SIO-500-XYZ\"").unwrap();
        assert_eq!(unknown, SanityErrorCode::Unknown);
    }
}
