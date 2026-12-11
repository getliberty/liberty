//! [`AppState`]: what every request handler shares.

use std::num::NonZeroUsize;
use std::sync::Arc;

use liberty_assets::{
    ComputePool, ObjectStoreBlobs, ServeService, StoreAssetCatalog, StoreAssetDocuments,
    UploadService,
};
use liberty_auth::{Authenticator, DevLogin};
use liberty_core::{GraphqlLimits, HttpLimits, QueryLimits, RequestLimits};
use liberty_groq::QueryCache;
use liberty_listen::{Hub, PresenceHub};
use liberty_store::Store;

use super::password_login::PasswordLogin;
use crate::admission::AdmissionGates;
use crate::admission::commit_permits::CommitPermits;
use crate::admission::peer::TrustedProxies;
use crate::host::HostConfig;
use crate::middleware::cors::{CorsPolicy, CorsRevalidation, ProjectOrigins};
use crate::routes::GraphqlSchemaCache;
use crate::telemetry::{NodeCaches, Telemetry};

/// State shared by every request handler, as `State<Arc<AppState>>`.
///
/// No `Default`: a server always names its store and authenticator, and
/// [`AppState::builder`] is the only way to build one, so every state has
/// passed its cross-field rules (`rules`). Fields are read through the
/// getters below.
#[derive(Debug)]
pub struct AppState {
    /// The host suffixes served.
    pub(crate) hosts: HostConfig,
    /// The operator's CORS settings, added to each project's own origins.
    pub(crate) cors: Arc<CorsPolicy>,
    /// Each project's stored CORS origins, cached per node.
    pub(crate) cors_origins: ProjectOrigins,
    /// Documents, datasets and projects.
    pub(crate) store: Store,
    pub(crate) grants: crate::framework::GrantResolver,
    /// Who a request acts as (called once per request with the resolved
    /// project).
    pub(crate) auth: Arc<dyn Authenticator>,
    /// Management HTTP, when this router owns the store scope issuer.
    pub(crate) management: Option<Arc<crate::framework::Management>>,
    /// The dev login flow; `None` unless enabled for local development.
    pub(crate) dev_login: Option<DevLogin>,
    /// Password login and Bearer session management; `None` when disabled.
    pub(crate) password_login: Option<PasswordLogin>,
    /// Server-level resource bounds (concurrency, listeners, timeout),
    /// applied once in the router.
    pub(crate) limits: HttpLimits,
    /// Shared semaphore-backed admission gates (requests, listeners,
    /// query slots and store reserve slots), rebuilt whenever
    /// [`AppStateBuilder::limits`](super::AppStateBuilder::limits) is called.
    pub(crate) admission: AdmissionGates,
    /// The reverse proxies whose `X-Forwarded-For` names a request's client
    /// (default: none); read by [`serve`](crate::serve) for every request.
    pub(crate) trusted_proxies: Arc<TrustedProxies>,
    /// Per-request bounds: each endpoint's body limit, ids per doc request.
    pub(crate) request_limits: RequestLimits,
    /// GROQ evaluations that run at once, from the store's pool
    /// ([`PoolPartition`](crate::PoolPartition)), computed by the builder:
    /// the query slot semaphore, the result memory and the query memory's
    /// split all use this number.
    pub(crate) query_slots: NonZeroUsize,
    /// The limits every query evaluation and listener filter compiles and
    /// runs under; `memory` is the query memory split over
    /// [`query_slots`](Self::query_slots) (`AppStateBuilder::query_memory`).
    pub(crate) query_limits: QueryLimits,
    /// The compiled GROQ queries every query, listener filter and webhook
    /// rule reuses (`Limits::query_cache`): one per process and one byte
    /// budget, its entries kept per project (`routes::data::engine::compile`).
    pub(crate) compiled_queries: Arc<QueryCache>,
    /// How many commits each dataset runs at once, from the store's
    /// `WriteLimits::max_concurrent_commits_per_dataset`.
    pub(crate) commit_permits: CommitPermits,
    /// Where metrics go, and which tenants they name.
    pub(crate) telemetry: Telemetry,
    /// The node's listeners (`/data/listen`): one tailer per dataset
    /// with listeners, over `store`.
    pub(crate) listen: Hub,
    /// Studio live presence hub (`/socket/{dataset}`): dataset-scoped rooms
    /// backed by PostgreSQL `LISTEN`/`NOTIFY` for horizontal scaling.
    pub(crate) presence: PresenceHub,
    /// Bounded semaphore capping concurrent unauthenticated presence WebSocket
    /// connections awaiting in-band `authorization` (`PresenceLimits::max_pending_auth`),
    /// isolated from the authenticated `ListenerSlot` pool.
    pub(crate) presence_pending_auth: Arc<tokio::sync::Semaphore>,
    /// The asset CDN (`/images/…`, `/files/…`); `None` until the server
    /// configures blob storage (M4 Task A13), and the CDN routes answer
    /// 501.
    pub(crate) assets: Option<Arc<AssetServing>>,
    /// The asset uploads (`POST /assets/{images,files}/…`); `None` until
    /// the server configures blob storage, and the upload route answers
    /// 501.
    pub(crate) uploads: Option<Arc<AssetUploads>>,
    /// The compute pool uploads and renders share; `None` with the CDN.
    /// Read by the admission telemetry (`liberty.gate=compute`).
    pub(crate) compute: Option<Arc<ComputePool>>,
    /// Bounds on GraphQL deploy specifications and operation compilation.
    pub(crate) graphql_limits: GraphqlLimits,
    /// Bounded compile-once / run-many cache of deployed GraphQL schemas and
    /// parsed operation documents.
    pub(crate) graphql_cache: GraphqlSchemaCache,
}

/// The asset CDN over the object store and the store's asset documents.
pub type AssetServing = ServeService<ObjectStoreBlobs, StoreAssetDocuments>;

/// Asset uploads into the object store, the store's blob catalog and its
/// asset documents (created through the commit path).
pub type AssetUploads = UploadService<ObjectStoreBlobs, StoreAssetCatalog, StoreAssetDocuments>;

impl AppState {
    /// The host suffixes served.
    pub fn hosts(&self) -> &HostConfig {
        &self.hosts
    }

    /// The operator's CORS settings, added to each project's own origins.
    pub fn cors(&self) -> &CorsPolicy {
        &self.cors
    }

    /// The CORS origin cache's revalidation, for the server's periodic
    /// worker (without passes the cache serves nothing: fail closed).
    pub fn cors_revalidation(&self) -> CorsRevalidation {
        self.cors_origins.revalidation()
    }

    /// Documents, datasets and projects.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Who a request acts as.
    pub fn auth(&self) -> &dyn Authenticator {
        self.auth.as_ref()
    }

    /// The dev login flow, when enabled.
    pub fn dev_login(&self) -> Option<&DevLogin> {
        self.dev_login.as_ref()
    }

    /// Whether password login and session management are enabled.
    pub fn password_login_enabled(&self) -> bool {
        self.password_login.is_some()
    }

    /// Server-level resource bounds.
    pub fn limits(&self) -> &HttpLimits {
        &self.limits
    }

    /// Read-only handle to the server's admission gates (for observable
    /// telemetry callbacks).
    pub fn admission_gates(&self) -> AdmissionGates {
        self.admission.clone()
    }

    /// The reverse proxies whose `X-Forwarded-For` is believed.
    pub fn trusted_proxies(&self) -> &TrustedProxies {
        &self.trusted_proxies
    }

    /// Per-request bounds.
    pub fn request_limits(&self) -> &RequestLimits {
        &self.request_limits
    }

    /// GROQ evaluations that run at once.
    pub fn query_slots(&self) -> NonZeroUsize {
        self.query_slots
    }

    /// The limits queries and listener filters compile and run under.
    pub fn query_limits(&self) -> &QueryLimits {
        &self.query_limits
    }

    /// Where metrics go, and which tenants they name.
    pub fn telemetry(&self) -> &Telemetry {
        &self.telemetry
    }

    /// The process's compiled GROQ queries, which the server's webhook
    /// workers share with queries and listeners (one byte budget, entries
    /// kept per project, counted as `groq_compile`).
    pub fn compiled_queries(&self) -> &Arc<QueryCache> {
        &self.compiled_queries
    }

    /// The node's request-path caches, for `liberty.cache.*`.
    pub fn node_caches(&self) -> NodeCaches {
        NodeCaches {
            credentials: Arc::clone(&self.auth),
            grant_filters: Arc::clone(&self.grants.compiler),
            cors_origins: self.cors_origins.clone(),
            compiled_queries: Arc::clone(&self.compiled_queries),
        }
    }

    /// The compute pool uploads and renders share, when blob storage is
    /// configured.
    pub fn compute_pool(&self) -> Option<&Arc<ComputePool>> {
        self.compute.as_ref()
    }

    /// The asset CDN, when the server configures blob storage.
    pub fn assets(&self) -> Option<&Arc<AssetServing>> {
        self.assets.as_ref()
    }

    /// Bounds on GraphQL deploy specifications and operation compilation.
    pub fn graphql_limits(&self) -> &GraphqlLimits {
        &self.graphql_limits
    }

    /// The node's Studio live presence hub.
    pub fn presence(&self) -> &PresenceHub {
        &self.presence
    }
}
