//! [`Store`]: the pool, the catalog and every read entry point. Each method
//! delegates to the module that owns it, so parallel tasks never edit this
//! file.

use std::sync::Arc;

use liberty_core::{
    AclMode, DatasetScope, EvaluationMemory, Perspective, ReleaseLimits, WriteLimits,
};
use sqlx::PgPool;
use sqlx::postgres::PgConnectOptions;

use crate::access::AccessCatalog;
use crate::catalog::{Catalog, DatasetHandle};
use crate::config::{StoreConfig, StoreOptions};
use crate::documents::{FetchRequest, Fetched, ReadAccess, fetch};
use crate::error::{ScanLimitKind, StoreError};
use crate::log::Sequencer;
use crate::manage::ManageCatalog;
use crate::migrations;
use crate::pool::{PRIMARY_POOL_NAME, PoolObserver, PoolStats, TrackedPool, pool_options, session};
use crate::pushdown::{SortKeyIndexes, SqlPlanner};
use crate::seed::import;
use crate::source::PgSource;
use crate::write::{
    CommitBody, CommitError, CommitOutcome, CommitRequest, GrantAuthorizer, WritePool, Writer,
};

/// The PostgreSQL document store. Cheap to clone (the pool is shared).
#[derive(Debug, Clone)]
pub struct Store {
    pub(crate) pool: TrackedPool,
    catalog: Catalog,
    manage: ManageCatalog,
    /// Boxed: the write path's pools and limits would otherwise grow every
    /// future that holds a `Store`. Its `options` are the store's (one
    /// copy, read as `self.writer.options`).
    pub(crate) writer: Arc<Writer>,
    pub(crate) planner: Arc<SqlPlanner>,
}

impl Store {
    /// Connects a pool of at most `config.max_connections` connections
    /// (opened on demand; sqlx caches prepared statements per connection)
    /// and checks that the database answers.
    pub async fn connect(config: StoreConfig) -> Result<Self, StoreError> {
        let url = config.database_url.expose().parse::<PgConnectOptions>()?;
        let pool = pool_options(&config)
            .connect_with(session(url, &config.options))
            .await?;
        Ok(Self::new(pool, &config.options))
    }

    /// Like [`Store::connect`], but opens no connection until the first
    /// query (tests that never touch the database).
    pub fn connect_lazy(config: &StoreConfig) -> Result<Self, StoreError> {
        let url = config.database_url.expose().parse::<PgConnectOptions>()?;
        let pool = pool_options(config).connect_lazy_with(session(url, &config.options));
        Ok(Self::new(pool, &config.options))
    }

    /// A store over an existing pool (tests, benchmarks). Every connection
    /// the pool opens from now on gets the session settings of
    /// [`Store::connect`]; a pool that already holds connections is refused
    /// ([`StoreError::PoolInUse`]), since those would run without them.
    pub fn from_pool(pool: PgPool, options: StoreOptions) -> Result<Self, StoreError> {
        let open = pool.size();
        if open > 0 {
            return Err(StoreError::PoolInUse(open));
        }
        pool.set_connect_options(session((*pool.connect_options()).clone(), &options));
        Ok(Self::new(pool, &options))
    }

    /// The write path's pools open lazily, beside `pool` and like it
    /// (`write::session`).
    fn new(pool: PgPool, options: &StoreOptions) -> Self {
        let options = *options;
        let (connect, pooling) = (pool.connect_options(), pool.options());
        let sequencer_pool = WritePool::Sequencer.open(&connect, pooling, &options);
        let write_pool = WritePool::open_commit(&connect, pooling, &options);
        let pool = TrackedPool::new(pool, PRIMARY_POOL_NAME);
        let writer = Writer {
            write_pool,
            commit_statements: pool.statements_for(WritePool::Commit.name()),
            read_pool: pool.clone(),
            options,
            releases: ReleaseLimits::DEFAULT,
            sequencer: Sequencer::new(sequencer_pool, &options.write),
            authorizer: Arc::new(GrantAuthorizer),
        };
        Self {
            catalog: Catalog::new(pool.clone()),
            manage: ManageCatalog::new(pool.clone()),
            pool,
            writer: Arc::new(writer),
            planner: Arc::default(),
        }
    }

    /// Observes primary pool acquires, timeouts and statements, and every
    /// `commit_txn` statement on the write pool. Call before cloning the store
    /// into services or background workers so every handle shares one
    /// observer.
    #[must_use]
    pub fn with_pool_observer(mut self, observer: Arc<dyn PoolObserver>) -> Self {
        let pool = self.pool.with_observer(observer);
        self.catalog = Catalog::new(pool.clone());
        self.manage = self.manage.with_tracked_pool(pool.clone());
        let mut writer = (*self.writer).clone();
        writer.commit_statements = pool.statements_for(WritePool::Commit.name());
        writer.read_pool = pool.clone();
        self.writer = Arc::new(writer);
        self.pool = pool;
        self
    }

    /// Point-in-time occupancy and pending waiters of the primary connection
    /// pool (`used`, `idle`, `max`, `pending`). `O(1)`, lock-free.
    pub fn pool_stats(&self) -> PoolStats {
        self.pool.stats()
    }

    /// This store, ordering through the sort-key indexes of `indexes`
    /// ([`index_ddl`](crate::index_ddl)), split ones in two branches.
    /// Without it only the built-in indexes order (scan order, `_id`,
    /// `_updatedAt` of one type), which is right for a database without
    /// them.
    #[must_use]
    pub fn with_sort_key_indexes(mut self, indexes: SortKeyIndexes) -> Self {
        self.planner = Arc::new(SqlPlanner::new(indexes));
        self
    }

    /// Applies every pending migration. A persistent lock conflict returns
    /// [`StoreError::MigrationBlocked`] after the configured retries.
    pub async fn migrate(&self) -> Result<(), StoreError> {
        migrations::migrate(self.pool.raw()).await
    }

    /// Fails unless the schema is exactly this binary's
    /// ([`StoreError::PendingMigrations`], [`StoreError::SchemaMismatch`]);
    /// `serve` refuses to start otherwise.
    pub async fn ensure_migrated(&self) -> Result<(), StoreError> {
        migrations::ensure_migrated(self.pool.raw()).await
    }

    /// Projects, datasets and key-value settings.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The tenant-scoped management catalog: organizations, projects,
    /// datasets, CORS origins and GraphQL APIs.
    pub fn manage(&self) -> &ManageCatalog {
        &self.manage
    }

    /// Access-control storage: users, memberships, sessions, roles and
    /// projected `system.group` rows (`0013_access.sql`).
    pub fn access(&self) -> AccessCatalog<'_> {
        AccessCatalog::new(&self.pool)
    }

    /// The dataset `scope` names, with its current ACL mode (not cached);
    /// [`StoreError::DatasetNotFound`] when it does not exist.
    pub async fn dataset(&self, scope: &DatasetScope) -> Result<DatasetHandle, StoreError> {
        self.catalog.resolve(scope).await
    }

    /// Documents by id from the dataset `scope` names, in **one**
    /// statement that also reads the dataset's current ACL mode:
    /// `access_for` turns it into the caller's [`ReadAccess`]
    /// (`liberty_auth::read_access`). [`StoreError::DatasetNotFound`] when
    /// the dataset does not exist, [`StoreError::ProjectNotFound`] when
    /// the project does not. The only fetch: `/data/doc` needs no separate
    /// [`Store::dataset`] round trip, and no access decided from an older
    /// handle can be applied to rows read later.
    pub async fn fetch_in(
        &self,
        scope: &DatasetScope,
        request: &FetchRequest,
        access_for: impl FnOnce(AclMode) -> ReadAccess + Send,
    ) -> Result<Vec<Fetched>, StoreError> {
        fetch::fetch(&self.pool, scope, request, access_for).await
    }

    /// The document source of one query evaluation of the dataset `scope`
    /// names, which may read `memory.scan` bytes (stored text and the
    /// values parsed from it; past it [`StoreError::ScanTooLarge`]), opened
    /// now: it takes one pooled connection (waiting at most
    /// the pool's acquire timeout: [`StoreError::Overloaded`]), opens the
    /// evaluation's snapshot and resolves the dataset in it, so
    /// `access_for` (`liberty_auth::read_access`) decides the caller's
    /// [`ReadAccess`] from the ACL mode of the snapshot the rows come from.
    /// [`StoreError::DatasetNotFound`] / [`StoreError::ProjectNotFound`]
    /// when either is missing. The source's SQL runs on the current tokio
    /// runtime while the (synchronous) evaluator blocks in
    /// `spawn_blocking`.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime.
    pub async fn open_source(
        &self,
        scope: &DatasetScope,
        perspective: &Perspective,
        memory: EvaluationMemory,
        access_for: impl FnOnce(AclMode) -> ReadAccess + Send,
    ) -> Result<PgSource, StoreError> {
        PgSource::open(
            &self.pool,
            &self.writer.options,
            memory,
            scope,
            perspective,
            access_for,
            self.planner.clone(),
        )
        .await
    }

    /// Commits `req` into `ds` as one atomic transaction (write-path
    /// design D*, W4 brief §1): one read and one `commit_txn` statement
    /// per attempt, at most `WriteLimits::commit_retries` more attempts
    /// when a concurrent writer made the plan stale. On success the
    /// documents are written and queryable; sequencing for listeners and
    /// history follows asynchronously (never awaited here). Human review:
    /// transactions and concurrency.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime.
    pub async fn commit(
        &self,
        ds: &DatasetHandle,
        req: CommitRequest,
    ) -> Result<CommitOutcome, CommitError> {
        if matches!(req.body, CommitBody::Release(_)) {
            return crate::release::commit_release(self, ds, req).await;
        }
        self.writer.commit(ds, req).await
    }

    /// The write path's limits (`StoreOptions::write`): the commit
    /// endpoints admit and parse requests by them.
    pub fn write_limits(&self) -> &WriteLimits {
        &self.writer.options.write
    }

    /// Whether `ds` holds no document at all (any id, any variant): the
    /// seed command imports only into an empty dataset unless told to
    /// replace.
    pub async fn is_empty(&self, ds: &DatasetHandle) -> Result<bool, StoreError> {
        import::is_empty(&self.pool, ds).await
    }

    /// The most connections its pool opens (`StoreConfig::max_connections`,
    /// or the pool's own setting for [`Store::from_pool`]).
    pub fn max_connections(&self) -> u32 {
        self.pool.raw().options().get_max_connections()
    }

    /// The read options this store was built with.
    pub fn options(&self) -> StoreOptions {
        self.writer.options
    }

    /// The error a query evaluation of this store with `memory` fails with
    /// when it reads past its `kind` limit ([`StoreError::ScanTooLarge`]),
    /// so a client can recognise that refusal exactly.
    pub fn scan_limit_refusal(&self, kind: ScanLimitKind, memory: EvaluationMemory) -> StoreError {
        let limit = match kind {
            ScanLimitKind::Rows => self.writer.options.scan.max_rows,
            ScanLimitKind::Bytes => memory.scan,
        };
        StoreError::ScanTooLarge { kind, limit }
    }
}
