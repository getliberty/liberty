//! Typed server configuration: command-line flags, each with an `LIBERTY_*`
//! environment variable, through clap. One config path, read once.
//! - `identity`: Studio identity provider flags and bounded credential files.
//! - `error`: [`ConfigError`], why the flags cannot build an API state.
//! - `retention`: how long audit rows are kept (the daily prune).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use clap::Args;
use liberty_api::telemetry::Telemetry;
use liberty_api::{AppState, CorsPolicy, HostConfig, PasswordLogin};
use liberty_assets::ComputePool;
use liberty_auth::Authenticator;
use liberty_core::{AssetDemand, HttpLimits, Limits, LimitsError, MemoryPlan, RequestLimits};
use liberty_manage::Service;
use liberty_store::Store;
use liberty_wire::hosts::LOCAL_API_SUFFIX;

pub(crate) use self::error::ConfigError;
use self::exports::ExportFlags;
use self::retention::RetentionFlags;
use super::assets::{AssetFlags, ConnectedAssets};
use super::bootstrap::{DevConfig, DevConfigError, DevSetup};
use super::connections::{FileLimit, ProxyConfig, connection_cap};
use super::cors::CorsConfig;
use super::keys::KeyFlags;
use super::lifetime::{LifetimeFlags, millis_or};
use super::memory::{Budgets, MemoryFlags};
use super::telemetry::TelemetryFlags;
use super::tls::TlsFlags;
use crate::database::DatabaseConfig;
use crate::host_memory::HostMemory;

/// The default bounds (`liberty_core::Limits`, their one home).
const DEFAULT: HttpLimits = Limits::DEFAULT.http;

/// The default per-request bounds.
const REQUEST: RequestLimits = Limits::DEFAULT.request;

/// Everything `liberty serve` needs to start.
#[derive(Debug, Clone, PartialEq, Args)]
pub(crate) struct ServeConfig {
    /// The address to bind. Loopback only unless set otherwise.
    #[arg(long, env = "LIBERTY_LISTEN", default_value = "127.0.0.1:7350")]
    pub(crate) listen: SocketAddr,
    /// Comma-separated host suffixes served: `<projectId>.<suffix>` is a
    /// project, `<suffix>` the global API. Sanity's own hosts are only
    /// served when listed (the interception harness passes them).
    #[arg(
        long,
        env = "LIBERTY_API_SUFFIXES",
        value_delimiter = ',',
        default_value = LOCAL_API_SUFFIX
    )]
    pub(crate) api_suffixes: Vec<String>,
    /// TLS: plain HTTP unless a certificate and key are given.
    #[command(flatten)]
    pub(crate) tls: TlsFlags,
    /// Optional provider for linked Studio identities.
    #[command(flatten)]
    pub(crate) oidc: identity::IdentityFlags,
    /// Which browser origins may call the API.
    #[command(flatten)]
    pub(crate) cors: CorsConfig,
    /// Wall-clock limit per request until its response head, waiting for
    /// a query slot included; query evaluation stops at the same instant.
    /// Default: [`HttpLimits::request_timeout`].
    #[arg(long, env = "LIBERTY_REQUEST_TIMEOUT_MS")]
    pub(crate) request_timeout_ms: Option<u64>,
    /// Requests worked on at once; more are shed with a 503.
    #[arg(long, env = "LIBERTY_MAX_CONCURRENT_REQUESTS", default_value_t = DEFAULT.max_concurrent_requests)]
    pub(crate) max_concurrent_requests: usize,
    /// Listener streams open at once; more are refused with a 503.
    #[arg(long, env = "LIBERTY_MAX_LISTENERS", default_value_t = DEFAULT.max_listeners)]
    pub(crate) max_listeners: usize,
    /// TCP connections open at once; at the cap the server stops accepting
    /// until one closes. At least listeners + requests + 1, and within the
    /// file-descriptor limit. Default: [`HttpLimits::max_connections`],
    /// lowered to what the file-descriptor limit allows (`connections.rs`).
    #[arg(long, env = "LIBERTY_MAX_CONNECTIONS")]
    pub(crate) max_connections: Option<usize>,
    #[command(flatten)]
    pub(crate) proxies: ProxyConfig,
    /// Connections of `--max-connections` the trusted proxies may not take,
    /// kept for direct peers (probes, operators); the proxies together hold
    /// the rest. Used only with `--trusted-proxies`: then at least 1 and
    /// below `--max-connections`.
    #[arg(long, env = "LIBERTY_DIRECT_CONNECTION_RESERVE", default_value_t = DEFAULT.direct_connection_reserve)]
    pub(crate) direct_connection_reserve: usize,
    /// TCP connections one client address may hold (IPv6 by its /64).
    /// Behind a reverse proxy, list it in `--trusted-proxies`.
    #[arg(long, env = "LIBERTY_MAX_CONNECTIONS_PER_PEER", default_value_t = DEFAULT.max_connections_per_peer)]
    pub(crate) max_connections_per_peer: usize,
    /// TCP connections one network may hold (an IPv6 /48, an IPv4 /24); at
    /// least `--max-connections-per-peer`.
    #[arg(long, env = "LIBERTY_MAX_CONNECTIONS_PER_NETWORK", default_value_t = DEFAULT.max_connections_per_network)]
    pub(crate) max_connections_per_network: usize,
    /// The memory budgets (each sized from the host unless set).
    #[command(flatten)]
    pub(crate) memory: MemoryFlags,
    /// Connection, body and response timing.
    #[command(flatten)]
    pub(crate) lifetime: LifetimeFlags,
    /// Concurrent exports and their snapshot's lifetime.
    #[command(flatten)]
    pub(crate) exports: ExportFlags,
    /// Largest request body in bytes on endpoints without their own limit.
    #[arg(long, env = "LIBERTY_MAX_BODY_BYTES", default_value_t = REQUEST.max_body_bytes)]
    pub(crate) max_body_bytes: usize,
    /// Largest `POST /data/query` body in bytes.
    #[arg(long, env = "LIBERTY_MAX_QUERY_BODY_BYTES", default_value_t = REQUEST.query_body_bytes)]
    pub(crate) max_query_body_bytes: usize,
    /// Largest `POST /data/mutate` body in bytes (applied from M2).
    #[arg(long, env = "LIBERTY_MAX_MUTATE_BODY_BYTES", default_value_t = REQUEST.mutate_body_bytes)]
    pub(crate) max_mutate_body_bytes: usize,
    /// Document ids in one `/data/doc` request.
    #[arg(long, env = "LIBERTY_MAX_DOC_IDS", default_value_t = REQUEST.max_doc_ids)]
    pub(crate) max_doc_ids: usize,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
    /// The dev identity (token, user, project, login).
    #[command(flatten)]
    pub(crate) dev: DevConfig,
    /// Where telemetry is exported.
    #[command(flatten)]
    pub(crate) telemetry: TelemetryFlags,
    /// Where uploaded assets live and the URL they are served under.
    #[command(flatten)]
    pub(crate) assets: AssetFlags,
    #[command(flatten)]
    pub(crate) keys: KeyFlags,
    /// How long audit rows are kept.
    #[command(flatten)]
    pub(crate) retention: RetentionFlags,
}

impl ServeConfig {
    /// The dev identity these flags configure, checked against `--listen`
    /// and the served host suffixes.
    pub(crate) fn dev_setup(&self) -> Result<DevSetup, DevConfigError> {
        self.dev.setup(self.listen, &self.api_suffixes)
    }

    /// The API state this configuration describes, over `store`, within
    /// `budgets` (from [`ServeConfig::budgets`]), with the dev identity
    /// `dev` (from [`ServeConfig::dev_setup`]) and the token authenticator
    /// `auth` (`DevSetup::authenticator`), recording into `telemetry`,
    /// serving uploads and the asset CDN from `assets` when storage is
    /// configured, managed by `service` (`KeyFlags::service`, shared with
    /// the key re-wrap worker).
    #[expect(
        clippy::too_many_arguments,
        reason = "wiring ServeConfig into AppStateBuilder takes the resolved runtime pieces"
    )]
    pub(crate) fn app_state(
        &self,
        store: Store,
        budgets: &Budgets,
        dev: DevSetup,
        auth: Arc<dyn Authenticator>,
        password_login: Option<PasswordLogin>,
        telemetry: Telemetry,
        assets: Option<ConnectedAssets>,
        service: Arc<Service>,
    ) -> Result<AppState, ConfigError> {
        let cors = self.cors.policy(self.listen).map_err(ConfigError::Cors)?;
        if cors == CorsPolicy::DevPermissive {
            tracing::warn!(
                "LIBERTY_CORS_DEV_PERMISSIVE is on: every origin may call this server with \
                 credentials (local development only)"
            );
        }
        let limits = budgets.limits.get();
        let hosts = HostConfig::new(&self.api_suffixes).map_err(ConfigError::Hosts)?;
        let hosts = self
            .assets
            .apply_cdn_hosts(hosts, assets.as_ref().map(|connected| &connected.cdn))
            .map_err(ConfigError::CdnHosts)?;
        let builder = AppState::builder(store, auth).management_service(limits, service);
        let builder = match assets {
            Some(assets) => builder
                .blob_storage(assets.blobs, assets.cdn, assets.cores, limits)
                .map_err(ConfigError::State)?,
            None => builder,
        };
        builder
            .hosts(hosts)
            .cors(cors)
            .dev_login(dev.dev_login)
            .password_login(password_login)
            .limits(limits.http)
            .trusted_proxies(self.proxies.trusted())
            .request_limits(limits.request)
            .presence_limits(limits.presence)
            .query_memory(budgets.query_memory())
            .query_cache(limits.query_cache)
            .telemetry(telemetry)
            .build()
            .map_err(ConfigError::State)
    }

    /// The limits `serve` runs with: these flags' HTTP, request and
    /// database bounds (the connection cap checked against `files`), every
    /// memory budget not set by a flag sized from `host`'s memory for the
    /// asset service when `assets` runs (`MemoryPlan`), every rule between
    /// them checked once (`Limits::check`).
    pub(crate) fn budgets(
        &self,
        files: FileLimit,
        host: HostMemory,
        assets: bool,
    ) -> Result<Budgets, ConfigError> {
        let mut limits = Limits {
            http: self.http_limits(files)?,
            request: self.request_limits(),
            database: self.database.limits(),
            ..Limits::DEFAULT
        };
        let query = self
            .database
            .query_memory_override()
            .map_err(ConfigError::QueryMemory)?;
        let demand = assets.then(|| AssetDemand {
            one_decode_bytes: ComputePool::one_decode_bytes(&limits),
        });
        let plan =
            MemoryPlan::for_host(host.bytes(), &limits, demand, self.memory.overrides(query));
        plan.apply(&mut limits).map_err(|violation| {
            ConfigError::Limits(LimitsError {
                violations: vec![violation],
            })
        })?;
        let limits = limits.check().map_err(ConfigError::Limits)?;
        let proxied = !self.proxies.trusted_proxies.is_empty();
        admission::check(&limits.http, proxied).map_err(ConfigError::Admission)?;
        Ok(Budgets { limits, plan, host })
    }

    fn request_limits(&self) -> RequestLimits {
        self.exports.request(RequestLimits {
            max_body_bytes: self.max_body_bytes,
            query_body_bytes: self.max_query_body_bytes,
            mutate_body_bytes: self.max_mutate_body_bytes,
            max_doc_ids: self.max_doc_ids,
            ..RequestLimits::DEFAULT
        })
    }
}

impl ServeConfig {
    /// The HTTP bounds these flags set, with the connection cap checked
    /// against `files`.
    fn http_limits(&self, files: FileLimit) -> Result<HttpLimits, ConfigError> {
        let pool = self.database.db_max_connections;
        let mut limits = self
            .lifetime
            .apply(&HttpLimits {
                max_concurrent_exports: admission::export_limit(
                    self.exports.max_concurrent_exports,
                    pool,
                )
                .map_err(ConfigError::Admission)?,
                max_exports_per_peer: self.exports.max_exports_per_peer,
                max_concurrent_requests: self.max_concurrent_requests,
                max_listeners: self.max_listeners,
                request_timeout: self.request_timeout(),
                max_connections_per_peer: self.max_connections_per_peer,
                max_connections_per_network: self.max_connections_per_network,
                direct_connection_reserve: self.direct_connection_reserve,
                ..DEFAULT
            })
            .map_err(ConfigError::GraceWithoutRate)?;
        limits.max_connections = connection_cap(self.max_connections, &limits, pool, files)
            .map_err(ConfigError::Connections)?;
        Ok(limits)
    }

    fn request_timeout(&self) -> Duration {
        millis_or(self.request_timeout_ms, DEFAULT.request_timeout)
    }
}

mod admission;
#[cfg(test)]
mod admission_flags;
mod error;
mod exports;
pub(super) mod identity;
#[cfg(test)]
mod memory_flags;
mod retention;
#[cfg(test)]
mod tests;
