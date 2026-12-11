//! [`AppStateBuilder`]: the one way to build an [`AppState`].

use std::num::NonZeroUsize;
use std::sync::Arc;

use liberty_assets::{
    ComputePool, ObjectStoreBlobs, PublicCdnUrl, ServeService, StoreAssetCatalog,
    StoreAssetDocuments, UploadService,
};
use liberty_auth::{Authenticator, DevLogin};
use liberty_core::{
    GraphqlLimits, HttpLimits, Limits, ListenLimits, PresenceLimits, QueryCacheLimits, QueryLimits,
    QueryMemory, RequestLimits,
};
use liberty_groq::QueryCache;
use liberty_listen::{Hub, PresenceHub};
use liberty_manage::Service;
use liberty_store::Store;
use tokio::sync::Semaphore;

use super::password_login::PasswordLogin;
use super::rules::{self, AppStateError};
use super::{AppState, AssetServing, AssetUploads};
use crate::admission::AdmissionGates;
use crate::admission::commit_permits::CommitPermits;
use crate::admission::peer::TrustedProxies;
use crate::admission::pool_partition::PoolPartition;
use crate::host::HostConfig;
use crate::middleware::cors::{CorsPolicy, ProjectOrigins};
use crate::routes::GraphqlSchemaCache;
use crate::telemetry::Telemetry;

impl AppState {
    /// A builder over `store` and `auth`, with every other field at its
    /// default: the default hosts and CORS policy, no dev login, telemetry
    /// off and the limits of [`Limits::DEFAULT`]. The query and export
    /// slots are derived from the store's pool and the final limits once,
    /// by [`AppStateBuilder::build`].
    pub fn builder(store: Store, auth: Arc<dyn Authenticator>) -> AppStateBuilder {
        let limits = Limits::DEFAULT.http;
        let (query_slots, admission) = partitioned(store.max_connections(), &limits);
        AppStateBuilder {
            query_memory: None,
            state: Self {
                query_slots,
                commit_permits: CommitPermits::new(
                    store.write_limits().commit_connections,
                    store.write_limits().max_concurrent_commits_per_dataset,
                ),
                grants: crate::framework::GrantResolver::new(store.clone()),
                listen: Hub::new(store.clone(), Limits::DEFAULT.listen),
                presence: PresenceHub::pg(store.clone(), Limits::DEFAULT.presence),
                presence_pending_auth: Arc::new(Semaphore::new(
                    Limits::DEFAULT.presence.max_pending_auth,
                )),
                hosts: HostConfig::default(),
                cors: Arc::new(CorsPolicy::default()),
                cors_origins: ProjectOrigins::new(store.clone()),
                store,
                auth,
                management: None,
                dev_login: None,
                password_login: None,
                limits,
                admission,
                trusted_proxies: Arc::default(),
                request_limits: Limits::DEFAULT.request,
                query_limits: Limits::DEFAULT.query,
                compiled_queries: Arc::new(QueryCache::new(Limits::DEFAULT.query_cache)),
                telemetry: Telemetry::disabled(),
                assets: None,
                compute: None,
                uploads: None,
                graphql_limits: Limits::DEFAULT.graphql,
                graphql_cache: GraphqlSchemaCache::new(),
            },
        }
    }
}

/// Builds an [`AppState`]; each setter replaces one default, and
/// [`build`](Self::build) checks the rules between fields.
#[derive(Debug)]
#[must_use = "a builder does nothing until `build` is called"]
pub struct AppStateBuilder {
    state: AppState,
    /// Split over the query slots by `build`, once they are known.
    query_memory: Option<QueryMemory>,
}

impl AppStateBuilder {
    /// Who a request acts as (replaces the one given to
    /// [`AppState::builder`]).
    pub fn auth(mut self, auth: Arc<dyn Authenticator>) -> Self {
        self.state.auth = auth;
        self
    }

    /// Enable management HTTP for this store without keys (hooks with a
    /// signing secret or headers are refused). Bind once per process, since
    /// the management service owns the store's sole scope issuer.
    pub fn management(mut self, limits: &Limits) -> Result<Self, AppStateError> {
        self.state.management = Some(Arc::new(crate::framework::Management::new(
            &self.state.store,
            limits,
        )?));
        Ok(self)
    }

    /// Enable management HTTP over `service` (shared with `liberty serve`).
    pub fn management_service(mut self, limits: &Limits, service: Arc<Service>) -> Self {
        let mgmt = crate::framework::Management::with_service(&self.state.store, limits, service);
        self.state.management = Some(Arc::new(mgmt));
        self
    }

    /// The host suffixes served.
    pub fn hosts(mut self, hosts: HostConfig) -> Self {
        self.state.hosts = hosts;
        self
    }

    /// The operator's CORS settings, added to each project's own origins
    /// (default: none).
    pub fn cors(mut self, cors: CorsPolicy) -> Self {
        self.state.cors = Arc::new(cors);
        self
    }

    /// The dev login flow (`None`: disabled).
    pub fn dev_login(mut self, dev_login: Option<DevLogin>) -> Self {
        self.state.dev_login = dev_login;
        self
    }

    /// Password login and Bearer session management (`None`: disabled).
    pub fn password_login(mut self, password_login: Option<PasswordLogin>) -> Self {
        self.state.password_login = password_login;
        self
    }

    /// Server-level resource bounds (the export cap among them: the
    /// pool's partition follows it, in [`build`](Self::build)).
    pub fn limits(mut self, limits: HttpLimits) -> Self {
        self.state.limits = limits;
        self
    }

    /// The reverse proxies whose `X-Forwarded-For` names a request's client
    /// (default: none, so every connection's TCP peer is its client).
    pub fn trusted_proxies(mut self, proxies: TrustedProxies) -> Self {
        self.state.trusted_proxies = Arc::new(proxies);
        self
    }

    /// Per-request bounds.
    pub fn request_limits(mut self, request_limits: RequestLimits) -> Self {
        self.state.request_limits = request_limits;
        self
    }

    /// Listener hub bounds; replaces the default hub before serving starts.
    pub fn listen_limits(mut self, limits: ListenLimits) -> Self {
        self.state.listen = Hub::new(self.state.store.clone(), limits);
        self
    }

    /// Studio live presence bounds; replaces the default presence hub before serving starts.
    pub fn presence_limits(mut self, limits: PresenceLimits) -> Self {
        self.state.presence_pending_auth = Arc::new(Semaphore::new(limits.max_pending_auth));
        self.state.presence = PresenceHub::pg(self.state.store.clone(), limits);
        self
    }

    /// The limits queries and listener filters compile and run under.
    pub fn query_limits(mut self, query_limits: QueryLimits) -> Self {
        self.state.query_limits = query_limits;
        self
    }

    /// The bounds of the compiled queries this state keeps for reuse,
    /// those of the configured limits (`Limits::query_cache`): a new, empty
    /// cache under `limits` replaces the default one. Call it before the
    /// state serves anything.
    pub fn query_cache(mut self, limits: QueryCacheLimits) -> Self {
        self.state.compiled_queries = Arc::new(QueryCache::new(limits));
        self
    }

    /// The memory all query evaluations may hold together, split over this
    /// state's query slots into each evaluation's shares by
    /// [`build`](Self::build) (it replaces `QueryLimits::memory`, whatever
    /// the order of the setters).
    pub fn query_memory(mut self, memory: QueryMemory) -> Self {
        self.query_memory = Some(memory);
        self
    }

    /// Where metrics go (default: [`Telemetry::disabled`]).
    pub fn telemetry(mut self, telemetry: Telemetry) -> Self {
        self.state.telemetry = telemetry;
        self
    }

    /// The asset CDN.
    pub fn assets(mut self, assets: Arc<AssetServing>) -> Self {
        self.state.assets = Some(assets);
        self
    }

    /// The compute pool the asset CDN and uploads share, for the compute
    /// gate's telemetry; only [`AppStateBuilder::blob_storage`] sets it, so it is
    /// always the pool the CDN and uploads use.
    pub(crate) fn compute_pool(mut self, pool: Arc<ComputePool>) -> Self {
        self.state.compute = Some(pool);
        self
    }

    /// The asset uploads.
    pub fn uploads(mut self, uploads: Arc<AssetUploads>) -> Self {
        self.state.uploads = Some(uploads);
        self
    }

    /// The asset CDN and uploads over `blobs` and the store's blob catalog
    /// and asset documents, sharing one compute pool sized for `cores`,
    /// within `limits` (`assets` and `image`; the server's sized from the
    /// host, `liberty_core::MemoryPlan`); asset documents' URLs start
    /// with `cdn`. Refused when those limits cannot hold one decode or one
    /// image upload.
    pub fn blob_storage(
        self,
        blobs: ObjectStoreBlobs,
        cdn: PublicCdnUrl,
        cores: NonZeroUsize,
        limits: &Limits,
    ) -> Result<Self, AppStateError> {
        let limits = *limits;
        let pool = Arc::new(ComputePool::new(&limits, cores).map_err(AppStateError::DecodeMemory)?);
        let store = &self.state.store;
        let documents = StoreAssetDocuments::new(store.clone());
        let uploads = UploadService::new(
            blobs.clone(),
            StoreAssetCatalog::new(store.clone()),
            documents.clone(),
            Arc::clone(&pool),
            cdn,
            limits,
        )
        .map_err(AppStateError::UploadMemory)?;
        let serving = ServeService::new(
            Arc::new(blobs),
            documents,
            Arc::clone(&pool),
            &limits,
            cores,
        );
        Ok(self
            .assets(Arc::new(serving))
            .uploads(Arc::new(uploads))
            .compute_pool(pool))
    }

    /// Bounds on GraphQL deploy specifications and operation compilation.
    pub fn graphql_limits(mut self, graphql_limits: GraphqlLimits) -> Self {
        self.state.graphql_limits = graphql_limits;
        self
    }

    /// The state, once it passes every cross-field rule: the pool's
    /// partition (query and export slots, the reserve) is derived here
    /// from the final limits, and the query memory split over it.
    pub fn build(mut self) -> Result<AppState, AppStateError> {
        let state = &mut self.state;
        (state.query_slots, state.admission) =
            partitioned(state.store.max_connections(), &state.limits);
        if let Some(memory) = self.query_memory {
            state.query_limits.memory = memory.per_evaluation(state.query_slots);
        }
        rules::check(&self.state)?;
        Ok(self.state)
    }
}

/// The query slots and admission gates of a pool of `pool_connections`
/// under `limits` ([`PoolPartition`]).
pub(crate) fn partitioned(
    pool_connections: u32,
    limits: &HttpLimits,
) -> (NonZeroUsize, AdmissionGates) {
    let partition = PoolPartition::of(pool_connections, limits.max_concurrent_exports);
    let gates = AdmissionGates::new(
        limits.max_concurrent_requests,
        limits.max_listeners,
        partition,
        limits.max_exports_per_peer,
        limits.max_store_slot_requests_per_peer,
    );
    (partition.queries(), gates)
}
