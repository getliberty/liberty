//! [`RequestLimits`] (what one HTTP request may send), [`SettingsLimits`]
//! (per-user settings) and [`ManagementLimits`] (management commands per
//! caller, plan `2026-12-04-mgmt-plane`, "Rate limits"), and their defaults.

use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

/// Bounds on one HTTP request. Body limits are per endpoint: a longer
/// body is 400 `httpInvalidRequestBody` with `bodyTruncated: true`.
/// Sanity's own limits are unrecorded (oracle-needed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestLimits {
    /// Bytes of a buffered body on every endpoint without its own limit
    /// below. 2 MiB, axum's own default, made explicit.
    pub max_body_bytes: usize,
    /// Bytes of a `POST /data/query` body. 10 MiB: `@sanity/client` posts
    /// only queries of 11 KiB or more, with their parameters.
    pub query_body_bytes: usize,
    /// Bytes of a `POST /data/mutate` body (and the actions body), the
    /// endpoint's `BodyLimit::Mutation`; a larger body is cut off unread,
    /// 400 `httpInvalidRequestBody` with `bodyTruncated`.
    pub mutate_body_bytes: usize,
    /// Document ids in one `/data/doc` request; more are 400
    /// `validationError`.
    pub max_doc_ids: usize,
    /// Transactions one `/data/history/…/transactions` request lists at
    /// most: its `limit` is capped here and a request without one gets
    /// this many, so one stream's work is bounded (Liberty's own; Sanity's
    /// is unrecorded, OQ-12).
    pub max_history_transactions: NonZeroU64,
    /// How long one cursor-mode `/data/export` request streams before ending
    /// with `{"nextCursor":"…"}` (~30 s).
    pub export_cursor_window: Duration,
    /// Documents fetched per keyset page during `/data/export` (bounds the
    /// memory of one chunk).
    pub export_page_size: NonZeroUsize,
    /// How long one `/data/export` snapshot lives at most, when an
    /// operator sets it (`None`, the default: no limit). The hosted export
    /// has none (a stream export runs as long as its data takes), so this
    /// is an opt-in deviation; an export past it ends with the export error
    /// line. Without it a snapshot is bounded by its reader: the result
    /// rate floor (`HttpLimits::result_rate`) and the idle-in-transaction
    /// timeout. Cursor mode reads one snapshot
    /// per request.
    pub export_max_snapshot: Option<Duration>,
}

impl RequestLimits {
    /// Maximum referring documents returned in one
    /// `GET /data/references/{dataset}/documents/{id}/to` response (matching
    /// Studio's 100-item references list cap; `totalCount` still reports the
    /// exact visible total).
    pub const MAX_INCOMING_REFERENCES: NonZeroUsize = NonZeroUsize::MIN.saturating_add(99);
    /// Maximum candidate referring documents scanned globally across all source
    /// datasets in one incoming-references request, bounding work on very high
    /// fan-in targets.
    pub const MAX_INCOMING_REFERENCE_CANDIDATES: usize = 10_000;

    /// The defaults (`Limits::DEFAULT.request`).
    pub const DEFAULT: Self = Self {
        max_body_bytes: 2 * 1024 * 1024,
        query_body_bytes: 10 * 1024 * 1024,
        mutate_body_bytes: 10 * 1024 * 1024,
        max_doc_ids: 1000,
        max_history_transactions: NonZeroU64::MIN.saturating_add(9_999),
        export_cursor_window: Duration::from_secs(30),
        export_page_size: NonZeroUsize::MIN.saturating_add(499),
        export_max_snapshot: None,
    };

    /// The largest body any endpoint buffers: what request text memory
    /// must hold for one request (`HttpLimits::body_memory_for`).
    pub const fn largest_body_bytes(&self) -> usize {
        let mut largest = self.max_body_bytes;
        if self.query_body_bytes > largest {
            largest = self.query_body_bytes;
        }
        if self.mutate_body_bytes > largest {
            largest = self.mutate_body_bytes;
        }
        largest
    }
}

/// Bounds on per-user settings (key-value pairs and preferences).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SettingsLimits {
    /// Keys read or written by one request.
    pub max_keys: usize,
    /// Bytes in one key (the clients' keys are well under this).
    pub max_key_bytes: usize,
    /// Bytes in one value's JSON text: every key's `maxBytes` in
    /// `@sanity/sdk` `preferences/definitions.json`.
    pub max_value_bytes: usize,
}

impl SettingsLimits {
    /// The defaults (`Limits::DEFAULT.settings`).
    pub const DEFAULT: Self = Self {
        max_keys: 100,
        max_key_bytes: 256,
        max_value_bytes: 16 * 1024,
    };
}

/// Calls one caller may make per [`window`](Self::window), by what the
/// command does to stored state. A caller is a principal, and separately a
/// client address; each must stay within its quota. Liberty's own: Sanity
/// publishes no management rate limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ManagementLimits {
    /// The window the quotas count in.
    pub window: Duration,
    /// Commands that only read.
    pub reads: u32,
    /// Commands that create or change something.
    pub writes: u32,
    /// Commands that delete or revoke.
    pub destructive: u32,
}

impl ManagementLimits {
    /// Maximum size of an operator-supplied backup status report.
    pub const BACKUP_REPORT_BYTES: u64 = 1024;
    /// Read a configured backup report once per interval across all Console sessions.
    pub const BACKUP_REPORT_INTERVAL: Duration = Duration::from_secs(30);

    /// Concurrent SMTP connections per Console process. Each send opens one.
    pub const INVITATION_SENDS: usize = 4;
    /// End-to-end SMTP deadline within the Console request timeout.
    pub const INVITATION_TIMEOUT: Duration = Duration::from_secs(10);
    /// Default and tagged workspace deployments per live dataset.
    pub const MAX_WORKSPACE_SCHEMAS: i64 = 64;
    /// Combined manifest and title bytes, bounding the CLI's unpaginated list.
    pub const MAX_SCHEMA_BYTES: i64 = 8 * 1024 * 1024;
    /// Pending access requests one user may hold across every project: a
    /// further request is 429, the client's "over their cross-project
    /// request limit". Liberty's own; Sanity's number is unpublished.
    pub const MAX_PENDING_ACCESS_REQUESTS: i64 = 10;
    /// Characters in an access request's note: Sanity's Access API limit
    /// (`MAX_ACCESS_REQUEST_NOTE_LENGTH`, `@sanity/access-ui`
    /// `accessRequests.ts`).
    pub const MAX_ACCESS_REQUEST_NOTE_CHARS: usize = 150;
    /// Bytes in an access request's `requestUrl` (the page the request was
    /// made from). Liberty's own; a browser address fits.
    pub const MAX_ACCESS_REQUEST_URL_BYTES: usize = 8 * 1024;
    /// Characters in an API token's label (`token.create`). Liberty's
    /// own; Sanity's number is unpublished (unverified: settle with
    /// fixture `mgmt-robot-answers`).
    pub const MAX_ROBOT_LABEL_CHARS: usize = 200;
    /// Characters in a webhook's name (`hook.create`). Liberty's own;
    /// Sanity's number is unpublished (unverified: settle with fixture
    /// `mgmt-hook-answers`).
    pub const MAX_WEBHOOK_NAME_CHARS: usize = 200;
    /// Characters in a webhook's description. Liberty's own, as above.
    pub const MAX_WEBHOOK_DESCRIPTION_CHARS: usize = 2000;
    /// Entries of a webhook log page (`hook.messages`, `hook.attempts`)
    /// when the request names no `limit`: `D:hooks-api`'s default.
    pub const WEBHOOK_LOG_PAGE: u32 = 25;
    /// The largest `limit` a webhook log page takes. Liberty's own
    /// (unverified: settle with fixture `mgmt-hook-log-pages`).
    pub const MAX_WEBHOOK_LOG_PAGE: u32 = 100;
    /// Characters in a project's display name (`project.create`, `project.update`): the
    /// Sanity CLI's own bound (`actions/projects/validateProjectName.js`).
    pub const MAX_PROJECT_NAME_CHARS: usize = 80;
    /// Maximum display name length for a human account.
    pub const MAX_USER_NAME_CHARS: usize = 80;
    /// Minimum password length on invitation-based account creation.
    pub const MIN_SIGNUP_PASSWORD_CHARS: usize = 15;
    /// Characters in an organization's display name (`org.create`, `org.update`).
    pub const MAX_ORGANIZATION_NAME_CHARS: usize = 80;
    /// Characters in an organization's URL slug (`org.create`, `org.update`):
    /// matches `OrganizationId` segment length and Sanity's slug rules.
    pub const MAX_ORGANIZATION_SLUG_CHARS: usize = 64;
    /// Days of audit rows `audit.prune` always keeps: a shorter retention
    /// is refused, so no prune erases recent activity. Liberty's own
    /// (owner decision, `2026-12-18-org-roles-bootstrap-audit-prune`).
    pub const MIN_AUDIT_RETENTION_DAYS: u16 = 90;
    /// Audit rows one `audit.prune` call deletes at most, in its own
    /// transaction, so its row locks stay bounded however old the log is.
    pub const AUDIT_PRUNE_BATCH: std::num::NonZeroU32 =
        std::num::NonZeroU32::MIN.saturating_add(9_999);
    /// Hooks one `key.rewrap` batch re-wraps at most (each up to two sealed
    /// values), in its own transaction: its row locks and its share of a
    /// node's CPU stay bounded (`liberty serve` runs one batch per
    /// worker period).
    pub const KEY_REWRAP_BATCH: std::num::NonZeroU16 = std::num::NonZeroU16::MIN.saturating_add(99);
    /// Datasets `project.overview` describes at most, most recently
    /// committed first: bounds its document counts to this many datasets.
    pub const OVERVIEW_DATASETS: std::num::NonZeroU8 = std::num::NonZeroU8::MIN.saturating_add(7);
    /// The most rows one `project.overview` count reads: a larger count
    /// answers this value, marked capped ("10,000+"), so the read stays
    /// bounded however large a dataset or a webhook backlog grows.
    pub const OVERVIEW_COUNT_CAP: u32 = 10_000;
    /// How far back `project.overview` counts webhook delivery attempts.
    pub const OVERVIEW_WINDOW: Duration = Duration::from_hours(24);

    /// The defaults (`Limits::DEFAULT.management`): 600 reads, 120 writes
    /// and 20 destructive commands a minute.
    pub const DEFAULT: Self = Self {
        window: Duration::from_mins(1),
        reads: 600,
        writes: 120,
        destructive: 20,
    };
}
