//! [`ApiError`]: why a request failed.

use http::Method;
use liberty_core::{ApiVersionError, DatasetNameError, DatasetScope, Permission};
use liberty_wire::error::codes::{ConflictCode, SanityErrorCode};

use super::subkinds::{BadRequestKind, NotFoundKind};
use crate::admission::GateKind;
use crate::error::asset::AssetRefusal;
use crate::error::internal::InternalKind;
use crate::error::write::{MUTATION_FAILED, TRANSACTION_FAILED, WriteFailure};
use crate::host::HostError;

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    /// The `Host` header addresses nothing this server serves.
    #[error("unknown host: {0}")]
    UnknownHost(#[from] HostError),
    /// A project endpoint was called without a project.
    #[error(
        "this endpoint needs a project: use <projectId>.<apiHost> or the X-Sanity-Project-ID header"
    )]
    ProjectRequired,
    /// The `/v<apiVersion>` segment is invalid.
    #[error(transparent)]
    InvalidApiVersion(#[from] ApiVersionError),
    /// The `{dataset}` segment is invalid.
    #[error(transparent)]
    InvalidDatasetName(#[from] DatasetNameError),
    /// The parent dataset already has an addon dataset for `profile` (400 Boom,
    /// no `errorCode`).
    #[error(
        "Number of datasets with dataset profile \"{profile}\" for dataset \"{parent}\" would exceed the limit of 1"
    )]
    AddonLimitExceeded {
        /// The parent dataset name.
        parent: String,
        /// The addon profile spelling (e.g. `"comments"`).
        profile: &'static str,
    },
    /// The GROQ query does not parse; `start`/`end` are offsets into it
    /// (omitted on the wire when zero, matching Sanity's Go `omitempty`).
    #[error("{description}")]
    QueryParse {
        /// What is wrong.
        description: String,
        /// The query as received.
        query: String,
        /// Start offset of the offending text, omitted when absent/zero.
        start: Option<usize>,
        /// End offset of the offending text, omitted when absent/zero.
        end: Option<usize>,
    },
    /// A malformed request; `kind` becomes `error.type`.
    #[error("{description}")]
    BadRequest {
        /// Which 400; becomes `error.type`.
        kind: BadRequestKind,
        /// What is wrong.
        description: String,
    },
    /// The URL has query parameters the endpoint does not know.
    #[error("Unknown query parameter{} {}", if names.len() == 1 { "" } else { "s" }, quoted(names))]
    UnknownQueryParameters {
        /// The unknown names, in request order.
        names: Vec<String>,
    },
    /// The dataset does not exist (the hosted text, oracle `missing-dataset`,
    /// OQ-14).
    #[error("Dataset \"{}\" not found for project ID \"{}\"", .0.dataset, .0.project)]
    DatasetNotFound(DatasetScope),
    /// The project does not exist; `SIO-404-PNF` makes Studio run its CORS
    /// diagnosis.
    #[error("Project not found")]
    ProjectNotFound,
    /// The `Authorization` header is not a well-formed bearer token.
    #[error("Invalid authorization header - please double-check token")]
    MalformedAuthorization,
    /// The transaction as a whole conflicts with the current state (409,
    /// its type at `error.type`, no items).
    #[error("{description}")]
    MutationConflict {
        /// Which conflict; becomes `error.type`.
        code: ConflictCode,
        /// What is wrong.
        description: String,
        /// The transaction it names (`transactionAlreadyExistsError`).
        id: Option<String>,
    },
    /// A mutation was refused (`/data/mutate`, or the mutation an action
    /// wrote): the `mutationError` envelope, `failure` its item, its status
    /// the item's.
    #[error("{MUTATION_FAILED}: {}", failure.description())]
    Mutation {
        /// Why.
        failure: WriteFailure,
        /// The index of the mutation or action that failed; `None` when the
        /// request as a whole was refused.
        index: Option<usize>,
    },
    /// An action was refused before it wrote: the typed error alone at
    /// `error` (oracle `document-actions`).
    #[error("{}", .0.description())]
    ActionRefused(WriteFailure),
    /// A content release action exceeded a configured release or version
    /// limit (`releaseLimitExceededError`, `limit` names the cap;
    /// OQ-18 default status 400).
    #[error("{description}")]
    ReleaseLimitExceeded {
        /// What limit was exceeded.
        description: String,
        /// The configured cap (`error.limit`).
        limit: u32,
    },
    /// The node or dataset reached its commit limit (429). The gate stays off wire.
    #[error("Too many concurrent mutations to this dataset, retry later")]
    TooManyCommits(GateKind),
    /// Failed authentication attempts exceeded the per-address or per-account
    /// quota (429 with `Retry-After`; SEC-8).
    #[error("Too many failed authentication attempts, retry later")]
    Throttled {
        /// Minimum wait duration before retrying.
        retry_after: std::time::Duration,
    },
    /// The caller or its network address exceeded the management quota.
    #[error("Too many management requests, retry later")]
    ManagementThrottled {
        /// Minimum wait before retrying.
        retry_after: std::time::Duration,
    },
    /// The caller holds as many of something as it may at once, such as
    /// pending access requests (429 Boom, no `Retry-After`: waiting alone
    /// does not help).
    #[error("{0}")]
    ManagementQuotaExceeded(String),
    /// The caller may not write (403 `mutationError` with an
    /// `insufficientPermissionsError` item).
    #[error("{0}")]
    PermissionDenied(String),
    /// An action of `/data/actions` was refused for a missing `permission`
    /// (403 `mutationError`; oracle `version-discard`): the item names the
    /// permission and the action, and the description starts "transaction
    /// failed: " where a mutation's starts "Mutation failed: ".
    #[error("{}: {reason}", TRANSACTION_FAILED)]
    ActionPermissionDenied {
        /// The missing permission (`editHistory`).
        permission: Permission,
        /// The index of the action that needed it.
        index: usize,
        /// The refusal, as the item words it.
        reason: String,
    },
    /// The caller may not read this (403 `insufficientPermissionsError`
    /// at `error.type`): history without its permission.
    #[error("{0}")]
    ReadDenied(String),
    /// History transactions asked with their content (403
    /// `permissionDeniedError`, the hosted API's fixed text).
    #[error("This API requires excludeContent to be true")]
    ContentNotExcluded,
    /// A history request without valid credentials (401
    /// `unauthenticatedError`, no `errorCode`: Studio maps it to
    /// `SIO-401-ANF` itself).
    #[error("Request requires authentication")]
    Unauthenticated,
    /// The addressed resource does not exist.
    #[error("{0}")]
    NotFound(NotFoundKind),
    /// The endpoint exists, but not at the request's API version: the
    /// hosted body has a type and no description (oracle
    /// `document-actions`), hence the empty text.
    #[error("")]
    EndpointNotServed,
    /// A collaboration comment was not found (404 Boom: `"Comment <id> not found"`).
    #[error("Comment {0} not found")]
    CommentNotFound(String),
    /// A CDN transform parameter is outside its range (400 Boom, the hosted
    /// CDN's text; oracle fixture `cdn-focal-point`).
    #[error("Parameter \"{param}\" must be between {min} and {max}")]
    ImageParamOutOfRange {
        /// The parameter as the URL spells it (`fp-x`).
        param: &'static str,
        /// The range's lower bound.
        min: String,
        /// The range's upper bound.
        max: String,
    },
    /// A collaboration comments request failed validation (400 Boom).
    #[error("{0}")]
    CollaborationBadRequest(String),
    /// A collaboration comments request was refused by authorization (403 Boom).
    #[error("{0}")]
    CollaborationForbidden(String),
    /// A collaboration comments write conflicted with existing state (409 Boom).
    #[error("{0}")]
    CollaborationConflict(String),
    /// A management change collides with current state (409 Boom with
    /// the conflict's text as `message`): a pending invitation for the
    /// address, an existing membership.
    #[error("{0}")]
    ManagementConflict(liberty_manage::Conflict),
    /// The credential is of a kind the management call never accepts
    /// (403 Boom): rotating a token that is not an API token.
    #[error("{0}")]
    ManagementForbidden(String),
    /// No valid credentials. `error_code` (e.g. `SIO-401-ANF`) makes Studio
    /// log out; without one it is a resource-level denial.
    #[error("{message}")]
    Unauthorized {
        /// What is wrong.
        message: String,
        /// The `errorCode` Studio acts on.
        error_code: Option<SanityErrorCode>,
    },
    /// The endpoint exists in Sanity's API but not yet in Liberty.
    #[error("{method} {path} is not implemented")]
    NotImplemented {
        /// The request method.
        method: Method,
        /// The request path.
        path: String,
    },
    /// An asset upload or transform refused because of the request.
    #[error(transparent)]
    Asset(#[from] AssetRefusal),
    /// The server is at its concurrency limit; carries the refusing gate (never on wire).
    #[error("The server is busy, retry later")]
    Overloaded(Option<GateKind>),
    /// The database cannot be reached or went away; the diagnostic stays private.
    #[error("The database is unavailable, retry later")]
    Unavailable(String),
    /// The request ran out of time (`QUERY_TIMEOUT`), carrying any waited gate (never on wire).
    #[error("The request did not finish within {} ms", duration.as_millis())]
    Timeout {
        /// The configured timeout that elapsed.
        duration: std::time::Duration,
        /// The admission gate that refused the request, if any.
        gate: Option<GateKind>,
    },
    /// A database statement of the request ran past the store's statement
    /// time limit.
    #[error("The query did not finish within the database's time limit")]
    StatementTimeout,
    /// Export cursor window elapsed before any document was emitted (524, WP §8.1).
    #[error("Export cursor window elapsed before any document was emitted")]
    ExportCursorTimeout,
    /// A bug or infrastructure failure; the diagnostic stays private.
    #[error("internal error: {0}")]
    Internal(InternalKind),
}

/// `"a", "b"`.
fn quoted(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("{name:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}
