//! [`InternalKind`]: what an `ApiError::Internal` (HTTP 500) is, as data.
//! Clients only ever see "Internal Server Error"; the detail stays private.

/// Why a request failed inside the server.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InternalKind {
    /// A router built wrongly: a bug caught at the first request, never a
    /// condition a client can cause.
    #[error("wiring bug: {0}")]
    Wiring(Wiring),
    /// A runtime failure (store, encoding, clock, evaluation); the text
    /// is the failure's own message, with context.
    #[error("{0}")]
    Failure(String),
    /// An export's snapshot ended at one of its bounds (its maximum
    /// lifetime, or its reader idle past the store's bound): load or a slow
    /// client, not a bug, so logged at `warn`; the client sees the hosted
    /// export error line.
    #[error("{0}")]
    ExportSnapshotEnded(liberty_store::ExportSnapshotEnd),
}

/// The router-wiring bugs the extractors and handlers can detect.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Wiring {
    /// `used_by` ran on a router without the `needs` extension it reads.
    #[error("{used_by} used on a router without the {needs}")]
    MissingLayer {
        /// The extractor or handler that needs the layer.
        used_by: &'static str,
        /// The extension it needs.
        needs: RequiredExtension,
    },
    /// A handler asked for a `{name}` path segment its route does not have.
    #[error("route has no {{{name}}} segment")]
    MissingRouteSegment {
        /// The segment name asked for.
        name: String,
    },
    /// The inert handler ran without a matched route.
    #[error("inert handler without a matched route")]
    UnmatchedRoute,
    /// The inert handler matched a path that has no row in its table.
    #[error("no inert row for {path}")]
    NoInertRow {
        /// The matched route path.
        path: String,
    },
}

/// The middleware whose request extensions extractors read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequiredExtension {
    /// The host middleware: resolves the `Host` header into a `HostTarget`.
    Host,
    /// The bounds middleware: installs the request budget and listener slots.
    Bounds,
    /// The router: records the matched route (`MatchedPath`).
    Route,
    /// The connection service of `serve`: records the connection's scheme.
    Connection,
}

impl std::fmt::Display for RequiredExtension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Host => "host middleware",
            Self::Bounds => "bounds middleware",
            Self::Route => "router's matched route",
            Self::Connection => "connection service of `serve`",
        })
    }
}
