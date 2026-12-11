//! The facts about one endpoint: [`EndpointSpec`]. Endpoint families declare a `const ENDPOINTS` table of
//! specs; [`crate::routes`] builds the router from those tables alone.

use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::routing::MethodRouter;
use http::Method;
use http::request::Parts;
use liberty_auth::ProjectPermission;
use liberty_core::RequestLimits;

use crate::error::ApiError;
use crate::extract::{ApiVersion, DatasetName, ProjectHost};
use crate::state::AppState;

/// What an endpoint needs to know about its request before it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// Nothing: any host, no path segments (the 501 fallback).
    Unscoped,
    /// A valid `{version}` segment, on any host.
    Versioned,
    /// A project host and valid `{version}` and `{dataset}` segments.
    Dataset,
    /// A valid `{dataset}` segment, without a version (the asset CDN): on
    /// any host, and the only scope the CDN host serves. The `{project}`
    /// segment is checked by the project rule every `{project}` route gets
    /// (`framework::scoped`).
    Cdn,
}

/// How an endpoint answers.
#[derive(Clone, Copy)]
pub(crate) enum Handler {
    /// The shared 501 answer, after the [`Scope`] checks pass.
    NotImplemented,
    /// A real handler (with its method filter).
    Route(fn() -> MethodRouter<Arc<AppState>>),
}

/// Which request-body limit of [`RequestLimits`] an endpoint applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyLimit {
    /// `max_body_bytes`: every endpoint without its own limit.
    Default,
    /// `query_body_bytes`: `POST /data/query`.
    Query,
    /// `mutate_body_bytes`: `POST /data/mutate` and `/data/actions`.
    Mutation,
    /// None buffered: the handler streams the body and counts it against
    /// the upload limits (`Limits::assets`), never trusting
    /// `Content-Length`.
    Upload,
}

impl BodyLimit {
    /// The buffered-body layer this limit sets under `limits`.
    pub(crate) fn layer(self, limits: &RequestLimits) -> DefaultBodyLimit {
        match self {
            Self::Default => DefaultBodyLimit::max(limits.max_body_bytes),
            Self::Query => DefaultBodyLimit::max(limits.query_body_bytes),
            Self::Mutation => DefaultBodyLimit::max(limits.mutate_body_bytes),
            Self::Upload => DefaultBodyLimit::disable(),
        }
    }

    /// Whether the request timeout grows while the body arrives
    /// (`middleware::body_deadline::grow_with_body`): only for a streamed
    /// upload, whose body may be gigabytes; a buffered body is small, so
    /// its endpoint keeps the fixed `request_timeout`.
    pub(crate) fn grows_timeout(self) -> bool {
        matches!(self, Self::Upload)
    }
}

/// Whether an endpoint's responses may be gzipped
/// ([`crate::middleware::compression`]). Chosen per route, never by
/// content type: an uploaded `application/json` asset is served as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compression {
    /// Never: every endpoint unless it says otherwise.
    Off,
    /// gzip when the client accepts it and the body is large enough: the
    /// `/data` JSON answers (query results, documents).
    Gzip,
}

/// What authentication and authorization an endpoint requires, declared once
/// on its [`EndpointSpec`] and enforced centrally by `routes::registry`
/// (audit `api/authz-per-handler`; human review: auth).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuthNeed {
    /// Public endpoint: accepts anonymous callers without authenticating
    /// (health, ping, CORS check, login/auth flows, inert stubs).
    Public,
    /// Dataset read access: accepts anonymous callers (filtered by dataset
    /// ACL mode) and authenticated callers (filtered by compiled read grant);
    /// malformed or unknown credentials are still rejected (400/401).
    ReadAccess,
    /// A caller holding a role in the request's project (the host's, or the
    /// path's on the global host; any authenticated caller where there is
    /// none); anonymous callers receive 401 `SIO-401-ANF` and a signed-in
    /// caller without a role there (a non-member's session) 403, before
    /// the handler runs.
    Authenticated,
    /// Any signed-in caller, member of the host project or not: the
    /// user-wide endpoints Studio calls for a non-member (`/users/me`);
    /// anonymous callers receive 401 `SIO-401-ANF`.
    SignedIn,
    /// Management command: catalog host, persisted bearer proof and command policy.
    Management(super::management::ManagementRoute),
    /// A method the route declares a command for is [`Self::Management`]
    /// with bearer admission; any other method is [`Self::Authenticated`] (or
    /// [`Self::AuthenticatedAfterLookup`] when `after_lookup` is set).
    AuthenticatedOrManagement {
        /// Management commands for their declared HTTP methods.
        route: super::management::ManagementRoute,
        /// Whether non-management methods defer member authorization until
        /// after lookup (`GET /projects/{project}`).
        after_lookup: bool,
    },
    /// Authenticated caller required after the handler verifies resource
    /// existence (e.g. `GET /projects/{project}`, which answers `SIO-404-PNF`
    /// before 401); malformed or unknown credentials are still rejected first.
    AuthenticatedAfterLookup,
    /// History permission required; anonymous callers receive 401
    /// `unauthenticatedError` and callers without a role in the project 403
    /// before the handler runs, and the handler checks
    /// `Permission::History` on the caller's compiled role grants.
    History,
    /// Document write endpoint; anonymous callers receive 401 `SIO-401-ANF`
    /// and callers without a role in the project 403 before the handler
    /// runs, and the handler/store enforces write grants.
    Write,
    /// Project administration permission required; anonymous callers receive
    /// 401 `SIO-401-ANF` and callers without the grant receive 403 before the handler
    /// runs.
    ProjectAdmin(ProjectPermission),
    /// A project resource every authenticated caller may read (`GET`,
    /// `HEAD`: as [`Self::Authenticated`]) and only callers with this
    /// permission may change (every other method: as [`Self::ProjectAdmin`]).
    ProjectAdminToChange(ProjectPermission),
    /// Catch-all 501 stub (`Handler::NotImplemented` only).
    NotImplemented,
}

/// How an endpoint answers HTTP methods its [`MethodRouter`] does not handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MethodFallback {
    /// Axum's default 405 Method Not Allowed.
    MethodNotAllowed,
    /// Listed methods answer 404 JSON Boom (`NotFoundKind::Route`); other
    /// unhandled methods keep 405 Method Not Allowed.
    NotFoundOnly(&'static [Method]),
    /// Unhandled methods answer the shared Sanity-shaped 501, except any in
    /// `not_found`, which answer 404 JSON Boom (`NotFoundKind::Route`).
    NotImplemented {
        /// Methods answering 404 JSON Boom instead of 501.
        not_found: &'static [Method],
    },
}

/// One endpoint: its route, what it needs, and how it answers.
#[derive(Clone, Copy)]
pub(crate) struct EndpointSpec {
    /// The axum route; segments are named `{version}` and `{dataset}`.
    pub path: &'static str,
    /// What the request must resolve to.
    pub scope: Scope,
    /// Required authentication and authorization policy, enforced by the
    /// router (`framework::auth_rules`).
    pub auth: AuthNeed,
    /// How it answers.
    pub handler: Handler,
    /// The largest body it buffers.
    pub body: BodyLimit,
    /// Whether its responses may be gzipped.
    pub compression: Compression,
    /// How unhandled HTTP methods are answered (checked after [`Scope`],
    /// outside auth).
    pub method_fallback: MethodFallback,
}

impl EndpointSpec {
    /// An endpoint answered by the handlers `route` builds, declaring its
    /// [`AuthNeed`] explicitly so no route can omit authorization policy.
    pub(crate) const fn route(
        path: &'static str,
        scope: Scope,
        auth: AuthNeed,
        route: fn() -> MethodRouter<Arc<AppState>>,
    ) -> Self {
        Self {
            path,
            scope,
            auth,
            handler: Handler::Route(route),
            body: BodyLimit::Default,
            compression: Compression::Off,
            method_fallback: MethodFallback::MethodNotAllowed,
        }
    }

    /// Answer unhandled HTTP methods on this route with the shared 501
    /// (checked after [`Scope`], outside the auth middleware so e.g. `GET` on
    /// a `POST`-only endpoint still returns 501). Preserves any methods
    /// declared via [`Self::not_found_methods`].
    pub(crate) const fn fallback_501(self) -> Self {
        let not_found = match self.method_fallback {
            MethodFallback::MethodNotAllowed => &[],
            MethodFallback::NotFoundOnly(methods)
            | MethodFallback::NotImplemented { not_found: methods } => methods,
        };
        Self {
            method_fallback: MethodFallback::NotImplemented { not_found },
            ..self
        }
    }

    /// Answer these unhandled HTTP methods with 404 JSON Boom
    /// (`NotFoundKind::Route`), matching an unrouted method on the hosted API
    /// (checked after [`Scope`], outside auth). Other unhandled methods keep
    /// 405 unless [`Self::fallback_501`] is also set.
    pub(crate) const fn not_found_methods(self, methods: &'static [Method]) -> Self {
        let method_fallback = match self.method_fallback {
            MethodFallback::MethodNotAllowed | MethodFallback::NotFoundOnly(_) => {
                MethodFallback::NotFoundOnly(methods)
            }
            MethodFallback::NotImplemented { .. } => {
                MethodFallback::NotImplemented { not_found: methods }
            }
        };
        Self {
            method_fallback,
            ..self
        }
    }

    /// This endpoint with its own body limit.
    pub(crate) const fn with_body(self, body: BodyLimit) -> Self {
        Self { body, ..self }
    }

    /// This endpoint with its responses gzipped when the client accepts it.
    pub(crate) const fn compressed(self) -> Self {
        Self {
            compression: Compression::Gzip,
            ..self
        }
    }

    /// An endpoint Sanity has and Liberty does not yet: it checks its
    /// scope, then answers 501.
    pub(crate) const fn not_implemented(path: &'static str, scope: Scope) -> Self {
        Self {
            path,
            scope,
            auth: AuthNeed::NotImplemented,
            handler: Handler::NotImplemented,
            body: BodyLimit::Default,
            compression: Compression::Off,
            method_fallback: MethodFallback::MethodNotAllowed,
        }
    }
}

impl Scope {
    /// Runs this scope's extractors, failing with their error.
    pub(crate) async fn check(self, parts: &mut Parts) -> Result<(), ApiError> {
        use axum::extract::FromRequestParts;

        match self {
            Self::Unscoped => {}
            Self::Versioned => {
                ApiVersion::from_request_parts(parts, &()).await?;
            }
            Self::Dataset => {
                ProjectHost::from_request_parts(parts, &()).await?;
                ApiVersion::from_request_parts(parts, &()).await?;
                DatasetName::from_request_parts(parts, &()).await?;
            }
            Self::Cdn => {
                DatasetName::from_request_parts(parts, &()).await?;
            }
        }
        Ok(())
    }
}
