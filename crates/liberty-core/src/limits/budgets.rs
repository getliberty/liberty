//! [`Limits`]: every group of budgets. Each group's defaults live in its
//! own file, next to its type (`QueryLimits::DEFAULT`, …), so a task that
//! changes one budget touches one domain file.

use std::time::Duration;

use super::{
    AssetLimits, AuthLimits, DatabaseLimits, GraphqlLimits, HistoryLimits, HttpLimits, ImageLimits,
    ImportLimits, ListenLimits, ManagementLimits, McpLimits, PatchLimits, PresenceLimits,
    QueryCacheLimits, QueryLimits, ReleaseLimits, RequestLimits, ScanLimits, SettingsLimits,
    TelemetryLimits, WebhookLimits, WriteLimits,
};

/// Every operational budget, grouped by the subsystem that spends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Limits {
    /// GROQ parsing, lowering and evaluation.
    pub query: QueryLimits,
    /// Compiled GROQ queries kept for reuse across requests.
    pub query_cache: QueryCacheLimits,
    /// Applying one patch.
    pub patch: PatchLimits,
    /// Image transformation parameters and decoding.
    pub image: ImageLimits,
    /// The asset service: uploads, transform compute, caches and blob
    /// garbage collection.
    pub assets: AssetLimits,
    /// Documents one query evaluation reads from the database.
    pub scan: ScanLimits,
    /// The read pool and the PostgreSQL timeouts of its connections.
    pub database: DatabaseLimits,
    /// Per-user settings: `/users/me/keyvalue` and the project
    /// preferences API.
    pub settings: SettingsLimits,
    /// HTTP requests.
    pub request: RequestLimits,
    /// What one HTTP request may hold of the server.
    pub http: HttpLimits,
    /// Management commands per caller.
    pub management: ManagementLimits,
    /// One MCP tool call: confirmation time, result size.
    pub mcp: McpLimits,
    /// Mutations, commits, the sequencer and the sweeper.
    pub write: WriteLimits,
    /// The listener stream and its tailer.
    pub listen: ListenLimits,
    /// Studio live presence WebSocket connections and cross-node fan-out.
    pub presence: PresenceLimits,
    /// History retention maintenance and optional snapshots.
    pub history: HistoryLimits,
    /// Content releases and the scheduled-publish worker.
    pub releases: ReleaseLimits,
    /// Telemetry: tenant attributes and export.
    pub telemetry: TelemetryLimits,
    /// GraphQL API deploys and requests.
    pub graphql: GraphqlLimits,
    /// Authentication: token cache, Argon2id hashing, sessions, throttling
    /// and per-user/per-project access caps.
    pub auth: AuthLimits,
    /// Imports of `sanity dataset export` archives: chunks, archive caps,
    /// asset uploads in flight.
    pub import: ImportLimits,
    /// Webhook delivery: request timeout, retries, batches, retention.
    pub webhooks: WebhookLimits,
}

impl Limits {
    /// The defaults, usable in `const` items: `Limits::DEFAULT.query.max_steps`.
    pub const DEFAULT: Self = Self {
        query: QueryLimits::DEFAULT,
        query_cache: QueryCacheLimits::DEFAULT,
        patch: PatchLimits::DEFAULT,
        image: ImageLimits::DEFAULT,
        assets: AssetLimits::DEFAULT,
        scan: ScanLimits::DEFAULT,
        database: DatabaseLimits::DEFAULT,
        settings: SettingsLimits::DEFAULT,
        request: RequestLimits::DEFAULT,
        http: HttpLimits::DEFAULT,
        management: ManagementLimits::DEFAULT,
        mcp: McpLimits::DEFAULT,
        write: WriteLimits::DEFAULT,
        listen: ListenLimits::DEFAULT,
        presence: PresenceLimits::DEFAULT,
        history: HistoryLimits::DEFAULT,
        releases: ReleaseLimits::DEFAULT,
        telemetry: TelemetryLimits::DEFAULT,
        graphql: GraphqlLimits::DEFAULT,
        auth: AuthLimits::DEFAULT,
        import: ImportLimits::DEFAULT,
        webhooks: WebhookLimits::DEFAULT,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Clock skew allowed between the blob store and this host when the GC
/// compares a staging object's `LastModified` with our clock (a working
/// store is seconds off; this is generous).
const STAGING_CLOCK_SKEW: Duration = Duration::from_mins(5);

impl Limits {
    /// The most request text one request can send: the largest body any
    /// endpoint buffers (`request.largest_body_bytes()`) plus the longest
    /// request head, and so query string (`http.largest_request_head()`;
    /// saturating).
    pub const fn largest_request_text(&self) -> usize {
        self.request
            .largest_body_bytes()
            .saturating_add(self.http.largest_request_head())
    }

    /// The longest a file upload may take to arrive in full: the body read
    /// deadline (`http.body_read`) of the largest file
    /// (`assets.max_file_upload_bytes`); `None` when that overflows.
    pub fn longest_upload(&self) -> Option<Duration> {
        let mib = self.assets.max_file_upload_bytes.div_ceil(1 << 20);
        let per_mib = self.http.body_read.per_mib;
        let body = per_mib.checked_mul(u32::try_from(mib).ok()?)?;
        self.http.body_read.base.checked_add(body)
    }

    /// Checks that `assets.staging_max_age` exceeds the longest upload plus
    /// twice `gc_delete_deadline` plus the allowed clock skew: an upload is
    /// staged while its body arrives, then claimed (a claim may wait for an
    /// abandoned deletion mark, twice the deadline) and promoted, so a
    /// younger staging object may still be promoted and must not be
    /// deleted.
    pub fn check_staging_age(&self) -> Result<(), StagingAgeBelowUploads> {
        let age = self.assets.staging_max_age.get();
        let needed = self
            .longest_upload()
            .and_then(|upload| upload.checked_add(self.assets.gc_delete_deadline.checked_mul(2)?))
            .and_then(|upload| upload.checked_add(STAGING_CLOCK_SKEW));
        match needed {
            Some(needed) if age > needed => Ok(()),
            needed => Err(StagingAgeBelowUploads { age, needed }),
        }
    }
}

impl Limits {
    /// Checks that an MCP request over HTTP (`mcp.max_request_bytes`) can
    /// carry the largest tool input, a GraphQL deploy specification
    /// (`graphql.max_spec_bytes`), plus its envelope
    /// (`McpLimits::ENVELOPE_BYTES`): otherwise a deploy the GraphQL limit
    /// admits is refused with 413 over MCP.
    pub fn check_mcp_request(&self) -> Result<(), McpRequestBelowSpec> {
        let needed = self
            .graphql
            .max_spec_bytes
            .saturating_add(McpLimits::ENVELOPE_BYTES);
        let max_request_bytes = self.mcp.max_request_bytes;
        if max_request_bytes >= needed {
            Ok(())
        } else {
            Err(McpRequestBelowSpec {
                max_request_bytes,
                needed,
            })
        }
    }
}

/// `mcp.max_request_bytes` cannot carry the largest GraphQL specification
/// ([`Limits::check_mcp_request`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "mcp.max_request_bytes ({max_request_bytes}) must be at least graphql.max_spec_bytes plus \
     {} bytes of envelope ({needed}): raise mcp.max_request_bytes or lower \
     graphql.max_spec_bytes",
    McpLimits::ENVELOPE_BYTES
)]
pub struct McpRequestBelowSpec {
    /// The configured request cap.
    pub max_request_bytes: usize,
    /// What it must reach (saturated at `usize::MAX`).
    pub needed: usize,
}

/// `assets.staging_max_age` is not above what an upload may need
/// ([`Limits::check_staging_age`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "the staging GC age {age:?} must exceed the longest upload plus twice the GC delete deadline \
     plus clock skew ({needed:?}; none when the upload size overflows the body read deadline): \
     raise staging_max_age or lower max_file_upload_bytes"
)]
pub struct StagingAgeBelowUploads {
    /// The configured age.
    pub age: Duration,
    /// What it must exceed; `None` when that is unbounded.
    pub needed: Option<Duration>,
}
