//! [`AttributeKey`]: the closed allowlist of keys telemetry may carry, one
//! row of the `attributes!` table each. A key not in the table cannot be
//! recorded (the recording port takes an `AttributeKey`), and a span or
//! log field name is checked against it by parsing ([`str::parse`]).
//!
//! Never listed, so never recorded: `url.query` (GROQ text and `$params`
//! travel there), `db.query.text`, header values, document ids, bodies,
//! tokens, cookies, client addresses and user ids. `url.path` holds the
//! route template, never the raw path: the semantic conventions' scrubbing
//! allowance, documented in the reference doc.

use std::str::FromStr;

/// What values an attribute may hold; every kind is bounded or comes from
/// the server's own catalog, never from free client text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttributeValues {
    /// A name from a closed Rust enum (an outcome, a gate, an HTTP method).
    Closed,
    /// A catalog identifier admitted by the tenant rule (a project id or a
    /// dataset name), or a [`TenantPlaceholder`].
    Tenant,
    /// A value of the server's own configuration (the database name, the
    /// pool name).
    Configured,
    /// A route template as the router registers it
    /// (`/{version}/data/query/{dataset}`), never a path.
    RouteTemplate,
    /// An integer (an HTTP status code).
    Integer,
    /// A value unique to one request (the request id): unbounded, so spans
    /// and logs may carry it but no instrument may (each value would be a
    /// new series).
    PerRequest,
}

/// Declares [`AttributeKey`] from its rows: `Name = "key", ValueKind;`.
macro_rules! attributes {
    ($( $(#[doc = $doc:literal])* $name:ident = $key:literal, $values:ident; )+) => {
        /// A key telemetry may carry: the allowlist. One variant per row of
        /// the `attributes!` table in `liberty-core/src/telemetry/attribute.rs`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum AttributeKey {
            $( $(#[doc = $doc])* $name, )+
        }

        impl AttributeKey {
            /// Every key, in table order.
            pub const ALL: &'static [Self] = &[$(Self::$name),+];

            /// The key as exported (`liberty.project`).
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$name => $key,)+
                }
            }

            /// What values the key may hold.
            pub const fn values(self) -> AttributeValues {
                match self {
                    $(Self::$name => AttributeValues::$values,)+
                }
            }

            /// The listed key spelled `key`, if any: one compiled `match`
            /// over the table's literals, so the log export can ask it for
            /// every event field.
            fn listed(key: &str) -> Option<Self> {
                match key {
                    $($key => Some(Self::$name),)+
                    _ => None,
                }
            }
        }
    };
}

attributes! {
    /// The request method (HTTP semconv, Stable); unknown methods as `_OTHER`.
    HttpRequestMethod = "http.request.method", Closed;
    /// The matched route template (HTTP semconv, Stable).
    HttpRoute = "http.route", RouteTemplate;
    /// The response status code (HTTP semconv, Stable).
    HttpResponseStatusCode = "http.response.status_code", Integer;
    /// The class of error that ended an operation (semconv, Stable): an
    /// Liberty outcome name.
    ErrorType = "error.type", Closed;
    /// The route template again, where semconv asks for the path (spans).
    UrlPath = "url.path", RouteTemplate;
    /// `http` or `https` (HTTP semconv, Stable).
    UrlScheme = "url.scheme", Closed;
    /// `postgresql` (DB semconv, Stable).
    DbSystemName = "db.system.name", Closed;
    /// The database name (DB semconv, Stable).
    DbNamespace = "db.namespace", Configured;
    /// The SQL operation of a statement (`SELECT`), from the store's
    /// statement catalog (DB semconv, Stable).
    DbOperationName = "db.operation.name", Closed;
    /// A statement's fixed summary from the store's statement catalog,
    /// never derived from SQL text (DB semconv, Stable).
    DbQuerySummary = "db.query.summary", Closed;
    /// `idle` or `used` (DB semconv, Development).
    DbClientConnectionState = "db.client.connection.state", Closed;
    /// The pool's name (DB semconv, Development).
    DbClientConnectionPoolName = "db.client.connection.pool.name", Configured;
    /// The request id: the client's `x-request-id` when it is at most 128
    /// visible ASCII characters, else `[invalid]` (spans and logs only).
    LibertyRequestId = "liberty.request.id", PerRequest;
    /// Evaluation steps spent by a query (spans only; unbounded, so never
    /// an instrument attribute).
    LibertyQuerySteps = "liberty.query.steps", PerRequest;
    /// The log sequence number of a transaction (logs only; unbounded, so
    /// never an instrument attribute): correlates a listener event with
    /// the log without naming a document.
    LibertyTransactionSeq = "liberty.transaction.seq", PerRequest;
    /// The project of an admitted tenant pair (tenant instruments only).
    LibertyProject = "liberty.project", Tenant;
    /// The dataset of an admitted tenant pair (tenant instruments only).
    LibertyDataset = "liberty.dataset", Tenant;
    /// The endpoint family a request was routed to.
    LibertyEndpointFamily = "liberty.endpoint.family", Closed;
    /// How a request or import ended (`ok`, `unauthorized`, `overloaded`, …).
    LibertyOutcome = "liberty.outcome", Closed;
    /// The per-node cache counted: `credential`, `grant_filter`,
    /// `cors_origins` or `groq_compile`.
    LibertyCacheName = "liberty.cache.name", Closed;
    /// The transform cache layer that answered: `memory` or `derived`.
    LibertyCacheLayer = "liberty.cache.layer", Closed;
    /// How a background write of a render ended: `written`, `failed` or
    /// `skipped` (queue full).
    LibertyCacheWrite = "liberty.cache.write", Closed;
    /// Supervised database worker, from the server's closed worker names.
    LibertyWorker = "liberty.worker", Closed;
    /// How one bounded pass ended: `completed`, `more_work` or `error`.
    LibertyWorkerResult = "liberty.worker.result", Closed;
    /// Scheduled release attempt: `published`, `failed` or `cleaned`.
    LibertySchedulerResult = "liberty.release.scheduler.result", Closed;
    /// How a garbage-collection sweep ended: `completed` or `stopped`.
    LibertyGcResult = "liberty.gc.result", Closed;
    /// What the garbage collector decided for a blob (`deleted`, `released`,
    /// `referenced`, `recently_claimed`, `missing`).
    LibertyGcVerdict = "liberty.gc.verdict", Closed;
    /// How deleting a stale staging upload ended: `deleted` or `failed`.
    LibertyGcStagingResult = "liberty.gc.staging.result", Closed;
    /// How a document commit ended: `committed`, `exists` (the transaction
    /// id was used), `conflict` (concurrent writes, retry), `rejected` (the
    /// request cannot be applied), `unavailable` (sequencing halted or the
    /// outcome unknown) or `failed` (a store error).
    LibertyCommitResult = "liberty.commit.result", Closed;
    /// How a webhook attempt ended: `delivered`, `retry` (tried again
    /// later) or `failed` (for good).
    LibertyWebhookResult = "liberty.webhook.result", Closed;
    /// The admission gate that held or refused work.
    LibertyGate = "liberty.gate", Closed;
    /// How much of a query's scan the database answered exactly.
    LibertyPushdownCoverage = "liberty.pushdown.coverage", Closed;
    /// Why a scan fell back to evaluating in process.
    LibertyPushdownFallback = "liberty.pushdown.fallback", Closed;
}

impl AttributeKey {
    /// Whether the key names a tenant (only `liberty.tenant.*` instruments
    /// carry these; plan §3).
    pub const fn is_tenant(self) -> bool {
        matches!(self.values(), AttributeValues::Tenant)
    }

    /// The allowlist check for a field written at `site`: a listed key, or
    /// on a span one of [`SPAN_CONTROL_FIELDS`]. The one check tidy's
    /// `telemetry-allowlist`, the span tests and the server's log export
    /// share. `O(keys)` comparisons at worst; never allocates.
    pub fn allows_field(name: &str, site: FieldSite) -> bool {
        Self::listed(name).is_some()
            || (site == FieldSite::Span && SPAN_CONTROL_FIELDS.contains(&name))
    }
}

/// Where a telemetry field is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldSite {
    /// A span's field (exported as a span attribute, or read by the
    /// exporter when it is a control field).
    Span,
    /// An event's field (a log-record attribute when listed; the server's
    /// log export drops any other, which stays on the local line).
    Event,
}

/// The allowlist check: a key parses only when it is listed. One `match`
/// over the table's literals (`O(keys)` comparisons at worst, each ruled
/// out by its length or first bytes); the log export runs it per event
/// field, and the error allocates only for an unlisted key.
impl FromStr for AttributeKey {
    type Err = UnlistedAttribute;

    fn from_str(key: &str) -> Result<Self, Self::Err> {
        Self::listed(key).ok_or_else(|| UnlistedAttribute(key.to_owned()))
    }
}

/// A key that is not on the telemetry allowlist.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "`{0}` is not a telemetry attribute: list it in liberty-core/src/telemetry/attribute.rs \
     (only bounded, content-free values) or drop it"
)]
pub struct UnlistedAttribute(pub String);

/// The span fields `tracing-opentelemetry` reads to set an exported span's
/// name, kind and status (`otel.name`, `otel.kind`, `otel.status_code`):
/// consumed by the exporter, never exported as attributes, so not on the
/// allowlist. The only span field names that are not [`AttributeKey`]s.
pub const SPAN_CONTROL_FIELDS: [&str; 3] = ["otel.name", "otel.kind", "otel.status_code"];

/// The values a tenant attribute holds when the pair is not an admitted one
/// (plan §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TenantPlaceholder {
    /// The pair has not yet had a successful response.
    Unresolved,
    /// The pair succeeded after the table was full.
    Overflow,
    /// The endpoint names a project but no dataset (`liberty.dataset` only).
    NoDataset,
}

impl TenantPlaceholder {
    /// The value as exported. The leading `_` cannot start a project id or
    /// a dataset name, so a placeholder never equals a real tenant.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unresolved => "_unresolved",
            Self::Overflow => "_overflow",
            Self::NoDataset => "_none",
        }
    }
}
