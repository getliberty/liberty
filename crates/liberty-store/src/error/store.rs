//! The store's one error type.

use liberty_core::{DatasetNameError, DatasetScope, Sha1Hex, Sha256Hex};

use super::kinds::{PlanViolation, ScanLimitKind, SchemaMismatchKind, amount};
use crate::catalog::AddonProfile;
use crate::sqlstate::Condition;

/// Why a store operation failed. Every variant is a typed outcome callers
/// map (the API turns `ProjectNotFound`/`DatasetNotFound` into 404s); none
/// is ever turned into an empty result.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// No project with that id.
    #[error("project not found")]
    ProjectNotFound,
    /// No dataset with that name in the project.
    #[error("dataset {0} not found")]
    DatasetNotFound(DatasetScope),
    /// A dataset with that name already exists in the project.
    #[error("dataset {0} already exists")]
    DatasetExists(DatasetScope),
    /// The parent dataset already has an addon dataset for `profile` (limit: 1).
    #[error("dataset {parent} already has an addon dataset for profile \"{profile}\"")]
    AddonLimitExceeded {
        /// The parent dataset.
        parent: DatasetScope,
        /// The addon profile that hit the limit.
        profile: AddonProfile,
    },
    /// The derived addon dataset name for `parent` is not a valid
    /// [`DatasetName`](liberty_core::DatasetName).
    #[error("invalid addon dataset name for {parent}: {reason}")]
    InvalidAddonDatasetName {
        /// The parent dataset.
        parent: DatasetScope,
        /// Why the derived name is invalid.
        reason: DatasetNameError,
    },
    /// No organization with that id in the caller's
    /// [`TenantScope`](crate::TenantScope): a foreign one answers the same
    /// as a missing one.
    #[error("organization not found")]
    OrganizationNotFound,
    /// Another organization already holds that URL slug (`organizations_slug_key`).
    #[error("an organization with that slug already exists")]
    OrganizationSlugExists,
    /// The organization still owns projects or non-empty collaboration data
    /// and cannot be deleted yet.
    #[error("organization still has projects or collaboration data")]
    OrganizationNotEmpty,
    /// The project still has datasets (live or awaiting purge) or asset claims
    /// and cannot be deleted yet.
    #[error("project is not empty")]
    ProjectNotEmpty,
    /// No CORS origin with that id in the project.
    #[error("CORS origin not found")]
    CorsOriginNotFound,
    /// The project already lists that origin.
    #[error("the project already allows origin {0}")]
    CorsOriginExists(String),
    /// The CORS origin is longer than
    /// [`KeyColumnBounds::MAX_CORS_ORIGIN_BYTES`](liberty_core::KeyColumnBounds::MAX_CORS_ORIGIN_BYTES)
    /// (a B-tree key column).
    #[error("CORS origin is {len} bytes long; at most {max} bytes are allowed")]
    CorsOriginTooLong {
        /// The origin's length in bytes.
        len: usize,
        /// The maximum allowed length in bytes.
        max: usize,
    },
    /// A sealed value names a key-encryption key that is not registered or is retired.
    #[error(
        "the sealing key is not registered or is retired: register it with `liberty key init` or `liberty key rotate`, or restart with the current key file"
    )]
    SealingKeyRefused,
    /// A live webhook of the project has that name already (ignoring case).
    #[error("the project has a webhook with this name already")]
    WebhookNameExists,
    /// No GraphQL API deployed at that dataset and tag.
    #[error("GraphQL API not found")]
    GraphqlApiNotFound,
    /// No role with that name in the project.
    #[error("role {role_name:?} not found")]
    RoleNotFound {
        /// The missing role name.
        role_name: String,
    },
    /// Built-in roles cannot be overwritten or deleted.
    #[error("built-in role {role_name:?} cannot be modified or deleted")]
    CannotModifyBuiltinRole {
        /// The built-in role name.
        role_name: String,
    },
    /// A custom role still has project memberships referencing it.
    #[error("role {role_name:?} is still assigned to one or more project members")]
    RoleInUse {
        /// The referenced role name.
        role_name: String,
    },
    /// A document cannot be stored (not an object, invalid `_id`, …).
    #[error("invalid document \"{id}\": {reason}")]
    InvalidDocument {
        /// The document's `_id`, or what stood in its place.
        id: String,
        /// What is wrong.
        reason: String,
    },
    /// The database schema is older than this binary: these migrations
    /// have not been applied (`liberty migrate`).
    #[error("database schema is out of date: migrations {0:?} are pending")]
    PendingMigrations(Vec<i64>),
    /// The database has migrations this binary does not know (a newer
    /// binary migrated it), or a migration it knows was changed or failed
    /// half-way.
    #[error("database schema does not match this binary: {0}")]
    SchemaMismatch(SchemaMismatchKind),
    /// A value read from (or generated for) a column does not fit its Rust
    /// type (a row written outside the store, or a bug): never skipped,
    /// always reported.
    #[error("stored {column} {value:?} is invalid: {reason}")]
    InvalidStoredValue {
        /// `table.column`.
        column: &'static str,
        /// The value's text, or the row's id when the value is a whole
        /// document body.
        value: String,
        /// Why it does not decode.
        reason: String,
    },
    /// A blob claim's SHA-1 and SHA-256 are not digests of the same bytes:
    /// the stored blob with this SHA-256 has another SHA-1 (a caller bug;
    /// nothing was written).
    #[error("blob {sha256}: the claimed SHA-1 is not the stored blob's SHA-1")]
    BlobDigestMismatch {
        /// The claimed SHA-256.
        sha256: Sha256Hex,
    },
    /// A blob claim kept meeting a row with its SHA-1 that appeared and
    /// disappeared again (concurrent colliding uploads and collection);
    /// retry the upload.
    #[error("claiming the blob with SHA-1 {sha1} was contended; retry the upload")]
    ClaimContention {
        /// The claimed SHA-1.
        sha1: Sha1Hex,
    },
    /// `mark_stored` found no blob row awaiting its bytes: none was claimed,
    /// or garbage collection is deleting it.
    #[error("blob {sha256} is not claimed (or is being collected); claim it again")]
    BlobNotClaimed {
        /// The blob's SHA-256.
        sha256: Sha256Hex,
    },
    /// `Store::from_pool` got a pool with open connections, which would
    /// run without the store's session settings.
    #[error("the pool already holds {0} connection(s); pass a fresh pool")]
    PoolInUse(u32),
    /// Reading an import's input failed (I/O or a line that is not JSON).
    #[error("reading the import failed: {0}")]
    ImportInput(#[from] crate::seed::NdjsonError),
    /// A chunked bulk import failed (existing id under `create`, resume
    /// mismatch, unknown or finished job, malformed `assets.json` key).
    #[error("bulk import failed: {0}")]
    Import(#[from] crate::seed::ImportError),
    /// A blocking-pool task (validation, effects) panicked or was
    /// cancelled.
    #[error("blocking task failed: {0}")]
    BlockingTask(#[from] tokio::task::JoinError),
    /// No database connection could be had in time (the pool's acquire
    /// timeout, or PostgreSQL's `too_many_connections`): the server is at
    /// capacity; retry later.
    #[error("no database connection is free: {0}")]
    Overloaded(#[source] sqlx::Error),
    /// PostgreSQL ended a statement at a time limit
    /// ([`StoreOptions::statement_timeout`](crate::StoreOptions) or the
    /// idle-in-transaction timeout).
    #[error("a database statement ran past its time limit: {0}")]
    TimedOut(#[source] sqlx::Error),
    /// The database cannot be reached or went away (I/O, a closed pool, a
    /// connection exception, a shutdown).
    #[error("the database is unavailable: {0}")]
    Unavailable(#[source] sqlx::Error),
    /// Any other database failure (a bug, a schema problem, a statement's
    /// own SQL).
    #[error("database error: {0}")]
    Database(#[source] sqlx::Error),
    /// The migration could not acquire a lock within the retry budget.
    #[error("migration lock unavailable, retry after conflicting transactions finish: {0}")]
    MigrationBlocked(#[source] sqlx::migrate::MigrateError),
    /// Applying migrations failed.
    #[error("migration failed: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// A query evaluation read more stored documents than its [`ScanLimits`](liberty_core::ScanLimits)
    /// or scan share allow; fails instead of returning a truncated result.
    #[error("the query reads more than {} of documents; narrow its filter or add a slice", amount(*.kind, *.limit))]
    ScanTooLarge {
        /// Which limit.
        kind: ScanLimitKind,
        /// Its value.
        limit: u64,
    },
    /// A pushed scan returned rows that break its own plan (a planner bug, logged at `error`).
    #[error(
        "a pushed scan broke its plan ({0}); this is a bug: run with pushdown off and report it"
    )]
    PlanViolated(PlanViolation),
    /// A snapshot ran a statement after its transaction was released
    /// (only its `Drop` releases it, so this is a bug).
    #[error("a snapshot ran a statement after its transaction was released; this is a bug")]
    SnapshotClosed,
    /// An export's snapshot ended at one of its bounds before the last
    /// page; the export ends with its error line.
    #[error("the export ended early: {0}")]
    ExportSnapshotEnded(super::ExportSnapshotEnd),
    /// The effects (mendoza patches) of a written document could not be
    /// computed: the commit fails rather than log a write without them.
    #[error("computing the effects of document \"{id}\" failed: {error}")]
    Effects {
        /// The document.
        id: String,
        /// What the differ reported.
        #[source]
        error: liberty_mendoza::Error,
    },
    /// The wall clock read an instant no document or log time can hold.
    #[error(transparent)]
    Clock(#[from] liberty_core::ClockError),
    /// The write path broke one of its own invariants (named): a bug.
    #[error("the write path broke an invariant ({0}); this is a bug")]
    Invariant(&'static str),
    /// PostgreSQL rejected a well-formedness invariant in an internal call.
    #[error(transparent)]
    RefusedWrite(super::RefusedWrite),
    /// A comment thread has more direct replies than `limit`.
    #[error("comment \"{parent_id}\" has more than {limit} direct replies")]
    TooManyCommentReplies {
        /// The parent comment id.
        parent_id: String,
        /// The configured maximum number of replies per cascade.
        limit: usize,
    },
    /// Active read-only mirror replica (`public.mirror_state`, `OL005`).
    #[error("dataset {0} is an active read-only mirror replica; promote it before writing")]
    ReadOnlyMirrorReplica(DatasetScope),
    /// Dataset lacks an active mirror row in a compatible state.
    #[error("dataset {0} does not have an active mirror")]
    MirrorNotActive(DatasetScope),
    /// Live mirror transaction failed revision continuity against the replica.
    #[error("mirror revision gap on document \"{id}\"; rebaseline required")]
    MirrorRevisionGap {
        /// Document whose revision did not match `previousRev`.
        id: String,
    },
    /// The requested historical point has been pruned by retention (`history_retention`).
    #[error("requested history point has been pruned by retention")]
    HistoryPruned,
    /// The requested transaction/revision id was not found in the dataset's sequenced log.
    #[error("revision \"{0}\" not found in dataset history")]
    RevisionNotFound(String),
    /// Another mirror daemon already holds the session lease on this dataset.
    #[error("another mirror daemon is already running for dataset {0}")]
    MirrorAlreadyRunning(DatasetScope),
    /// Fresh mirror bootstrap targeted a non-empty dataset without `--rebaseline`.
    #[error("dataset {0} already contains documents; pass --rebaseline to wipe and mirror into it")]
    MirrorTargetNotEmpty(DatasetScope),
    /// An asset document copied by a fork references a missing or deleting blob.
    #[error("asset \"{0}\" blob is unavailable or being garbage-collected")]
    ForkAssetUnavailable(String),
    /// A planned store operation is not implemented yet (M5 placeholders).
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}

impl StoreError {
    pub(crate) fn refused_write(dataset: i32, what: &'static str, source: sqlx::Error) -> Self {
        let error = Self::RefusedWrite(super::RefusedWrite { what, source });
        tracing::error!(dataset, error.type = %error.error_type(), "{what}");
        error
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        match Condition::of(&error) {
            Condition::Overloaded => Self::Overloaded(error),
            Condition::TimedOut => Self::TimedOut(error),
            Condition::Unavailable => Self::Unavailable(error),
            Condition::Failed => Self::Database(error),
        }
    }
}

impl From<std::convert::Infallible> for StoreError {
    fn from(never: std::convert::Infallible) -> Self {
        match never {}
    }
}

#[cfg(test)]
mod tests {
    use super::{ScanLimitKind, StoreError};

    fn message(kind: ScanLimitKind, limit: u64) -> String {
        StoreError::ScanTooLarge { kind, limit }.to_string()
    }

    #[test]
    fn database_errors_are_classified_once() {
        assert!(matches!(
            StoreError::from(sqlx::Error::PoolTimedOut),
            StoreError::Overloaded(_)
        ));
        assert!(matches!(
            StoreError::from(sqlx::Error::PoolClosed),
            StoreError::Unavailable(_)
        ));
        assert!(matches!(
            StoreError::from(sqlx::Error::RowNotFound),
            StoreError::Database(_)
        ));
    }

    #[test]
    fn invalid_document_quotes_the_id_as_written() {
        let error = StoreError::InvalidDocument {
            id: "a\u{200b}b".to_owned(),
            reason: "r".to_owned(),
        };
        assert_eq!(error.to_string(), "invalid document \"a\u{200b}b\": r");
    }

    #[test]
    fn scan_limits_read_as_people_say_them() {
        let says = |kind, limit, text: &str| assert!(message(kind, limit).contains(text));
        says(ScanLimitKind::Rows, 1_000_000, "more than 1000000 rows of");
        says(ScanLimitKind::Bytes, 128 << 20, "more than 128 MiB of");
        says(ScanLimitKind::Bytes, 3 << 19, "more than 1.5 MiB of");
        says(ScanLimitKind::Bytes, 1000, "more than 1000 bytes of");
    }
}
