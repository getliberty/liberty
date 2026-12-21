//! `liberty serve`: checks the flags, refuses a database whose schema is
//! not this binary's, upserts the dev project, prints the dev login URL
//! (with its secret) to the terminal, then serves until SIGINT or SIGTERM
//! (their handlers installed before anything else, so a signal during
//! startup stops it cleanly too).
//! Telemetry export starts first and is shut down last, explicitly.
//! - `auth`: authentication and session cache wiring.
//! - `resources`: the limits, memory budgets and threads for this host, and
//!   the asset storage connected within them.
//! - `workers`: the audit prune worker's wiring.
//! - `webhooks`: the webhook workers' wiring, refused while the stored
//!   network allowlist holds a catch-all.

use std::sync::Arc;

use anyhow::Context as _;
use liberty_api::telemetry::Telemetry;
use liberty_api::{AppState, PasswordLogin, Transport, serve};
use liberty_auth::Authenticator;
use liberty_manage::Service;
use liberty_store::{Store, SystemClock};
use tokio::net::TcpListener;

use crate::background::{BackgroundConfig, BackgroundWorkers, WorkerMetrics};
use crate::config::{Budgets, ConnectedAssets, DevSetup, ServeConfig};
use crate::metrics_reader::SystemMetricsReader;
use crate::runtime::Threads;
use crate::shutdown::{self, ShutdownSignals};
use crate::telemetry;
use crate::telemetry::{Logging, Pipeline};

mod auth;
mod listen;
mod resources;
mod webhooks;
mod workers;

use self::auth::build_auth;
use self::listen::bind_listener;
use self::resources::{connect_assets, host_budgets};
use self::webhooks::webhook_wiring;
use self::workers::audit_prune;

/// Runs the server described by `config`, logging through `logging` and
/// its export layers, then shuts its telemetry down (whether serving
/// succeeded or failed) and reports how that went.
pub(crate) async fn run(
    config: ServeConfig,
    logging: Logging,
    threads: Threads,
) -> anyhow::Result<()> {
    let export = config
        .telemetry
        .configured()
        .context("invalid telemetry configuration")?;
    telemetry::serve(export, logging, async |telemetry, pipeline| {
        serve_until_signal(&config, threads, telemetry, pipeline).await
    })
    .await
}

/// Builds the API state with `telemetry` and serves until SIGINT or
/// SIGTERM. The signal handlers are installed first: a signal during
/// startup ends it cleanly (nothing is serving yet), one after it drains
/// the server and its workers.
async fn serve_until_signal(
    config: &ServeConfig,
    threads: Threads,
    telemetry: Telemetry,
    pipeline: &mut Pipeline,
) -> anyhow::Result<()> {
    let mut signals = shutdown::install()?;
    let serving = tokio::select! {
        biased;
        () = signals.received() => {
            tracing::info!("stopped before serving");
            return Ok(());
        }
        serving = start_serving(config, threads, telemetry, pipeline) => serving?,
    };
    serving.run(signals).await
}

/// A started server: listening, its background workers running.
struct Serving {
    listener: TcpListener,
    transport: Transport,
    state: AppState,
    workers: BackgroundWorkers,
}

impl Serving {
    /// Serves until `signals` fires, then drains the workers within the
    /// shutdown grace.
    async fn run(self, mut signals: ShutdownSignals) -> anyhow::Result<()> {
        let Self {
            listener,
            transport,
            state,
            workers,
        } = self;
        let shutdown_grace = state.limits().shutdown_grace;
        let served = serve(listener, transport, state, signals.received())
            .await
            .context("server failed");
        workers.shutdown(shutdown_grace).await;
        served
    }
}

/// Connects, builds the API state, binds and starts the background
/// workers (last: nothing fallible may follow them before
/// [`Serving::run`] drains them).
async fn start_serving(
    config: &ServeConfig,
    threads: Threads,
    telemetry: Telemetry,
    pipeline: &mut Pipeline,
) -> anyhow::Result<Serving> {
    let dev = config.dev_setup().context("invalid dev configuration")?;
    let transport = transport(config)?;
    let storage = config.assets.storage()?;
    let login_secret = dev.login_secret.clone();
    let budgets = host_budgets(config, storage.is_some(), &threads)?;
    let store = telemetry::attach_pool_observer(pipeline, config.database.connect().await?);
    let auth_wiring = build_auth(config, &dev, &store)?;
    let (assets, blob_gc) = connect_assets(storage, &budgets.limits, threads.plan.cpus).await?;
    let keyed = config.keys.service(&store, budgets.limits.get()).await?;
    let (service, metrics) = build_management_service(&store, keyed.service);
    let state = start(
        config,
        store.clone(),
        &budgets,
        (dev, auth_wiring.auth, Some(auth_wiring.password_login)),
        telemetry,
        Arc::clone(&service),
        assets,
    )
    .await?;
    metrics.attach_live(&state, budgets.limits.get().query_cache.bytes);
    let webhooks = webhook_wiring(&store, keyed.keys, &state).await?;
    let gc_telemetry =
        telemetry::register_observables(pipeline, &state, &store, metrics, blob_gc.is_some());
    let listener = bind_listener(config, &transport, login_secret.as_ref()).await?;
    // No fallible `?` path may exist between starting background workers and
    // `Serving::run`, which drains them.
    let workers = BackgroundWorkers::start(BackgroundConfig {
        store,
        limits: *budgets.limits.get(),
        tokens: Some(auth_wiring.tokens),
        access: Some(auth_wiring.access),
        cors: Some(state.cors_revalidation()),
        blob_gc,
        gc_telemetry,
        metrics: pipeline.counts().map(WorkerMetrics::new),
        clock: Arc::new(SystemClock),
        audit_prune: audit_prune(config, &service),
        key_rewrap: webhooks.keys.is_some().then_some(service),
        webhooks: Some(webhooks),
    });
    log_listening(config, &transport, &state, &workers);
    Ok(Serving {
        listener,
        transport,
        state,
        workers,
    })
}

fn build_management_service(
    store: &Store,
    service: Service,
) -> (Arc<Service>, Arc<SystemMetricsReader>) {
    let metrics = Arc::new(SystemMetricsReader::new(store.clone()));
    let wired = service.with_metrics(Arc::clone(&metrics) as _);
    (Arc::new(wired), metrics)
}

/// The one start-up line: where the server listens and what it serves.
fn log_listening(
    config: &ServeConfig,
    transport: &Transport,
    state: &AppState,
    workers: &BackgroundWorkers,
) {
    tracing::info!(
        listen = %config.listen,
        scheme = %transport.scheme(),
        api_suffixes = ?state.hosts().suffixes(),
        cdn_hosts = ?state.hosts().cdn_hosts(),
        cors_dev_permissive = config.cors.cors_dev_permissive,
        dev_login = state.dev_login().is_some(),
        background_workers = workers.worker_count(),
        "liberty listening"
    );
}

/// The transport `config` sets, its certificate and key read now. Plain
/// HTTP is logged once at info, pointing to what Studio needs instead
/// (HTTP/2, which browsers speak only over TLS).
fn transport(config: &ServeConfig) -> anyhow::Result<Transport> {
    let transport = config
        .tls
        .transport()
        .and_then(|transport| transport.load())
        .context("invalid TLS configuration")?;
    if matches!(transport, Transport::Plain) {
        tracing::info!(
            "serving plain HTTP: browsers then use HTTP/1.1, on which Studio stalls; give \
             the server LIBERTY_TLS_CERT and LIBERTY_TLS_KEY, or put an HTTP/2 reverse proxy \
             in front (deploy/README.md, \"HTTP/2 for Studio\")"
        );
    }
    Ok(transport)
}

/// The API state over `store`, reading the document indexes that exist:
/// fails unless the schema is current, and
/// upserts the dev project (idempotent) when one is configured.
async fn start(
    config: &ServeConfig,
    store: Store,
    budgets: &Budgets,
    (dev, auth, password_login): (DevSetup, Arc<dyn Authenticator>, Option<PasswordLogin>),
    telemetry: Telemetry,
    service: Arc<Service>,
    assets: Option<ConnectedAssets>,
) -> anyhow::Result<AppState> {
    store
        .ensure_migrated()
        .await
        .context("the database schema is not current; run `liberty migrate`")?;
    let store = store
        .with_existing_indexes()
        .await
        .context("cannot read which document indexes exist")?;
    if let Some(project) = &dev.project {
        store
            .catalog()
            .upsert_project(project)
            .await
            .with_context(|| format!("cannot create the dev project {}", project.id))?;
    }
    let state = config
        .app_state(
            store,
            budgets,
            dev,
            auth,
            password_login,
            telemetry,
            assets,
            service,
        )
        .context("invalid configuration")?;
    tracing::info!(
        query_slots = state.query_slots(),
        per_evaluation = ?state.query_limits().memory,
        "query memory split over the query slots"
    );
    Ok(state)
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use http::uri::Scheme;
    use liberty_core::{Limits, ProjectId};
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    use super::*;
    use crate::config::FileLimit;
    use crate::host_memory::HostMemory;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        config: ServeConfig,
    }

    fn config(args: &[&str]) -> ServeConfig {
        let base = [
            "liberty",
            "--database-url",
            "postgres://unused@127.0.0.1:1/x",
        ];
        Cli::try_parse_from(base.iter().chain(args)).unwrap().config
    }

    /// The budgets of `config`, on a host of unknown memory.
    fn budgets(config: &ServeConfig) -> Budgets {
        config
            .budgets(FileLimit::new(1 << 20), HostMemory::Unknown, false)
            .unwrap()
    }

    /// The dev setup of `config` and the authenticator over `store`.
    fn setup(
        config: &ServeConfig,
        store: &Store,
    ) -> (DevSetup, Arc<dyn Authenticator>, Option<PasswordLogin>) {
        let dev = config.dev_setup().unwrap();
        let auth = dev.authenticator(store.catalog().clone(), &Limits::DEFAULT.auth, None);
        (dev, auth, None)
    }

    fn store(pool: PgPoolOptions, connect: &PgConnectOptions) -> Store {
        let options = config(&[]).database.store_config().options;
        Store::from_pool(pool.connect_lazy_with(connect.clone()), options).unwrap()
    }

    /// The flags reach the served transport: none is plain HTTP, a
    /// certificate and key are TLS, and a bad pair stops the server with
    /// the TLS context and the variable named.
    #[test]
    fn the_tls_flags_choose_the_transport() {
        assert!(matches!(transport(&config(&[])).unwrap(), Transport::Plain));
        let dir = tempfile::tempdir().unwrap();
        let tls = liberty_testkit::TestTls::new(&["localhost"]);
        let (cert, key) = (dir.path().join("cert.pem"), dir.path().join("key.pem"));
        std::fs::write(&cert, &tls.cert_pem).unwrap();
        std::fs::write(&key, &tls.key_pem).unwrap();
        let (cert, key) = (cert.to_str().unwrap(), key.to_str().unwrap());
        let served = transport(&config(&["--tls-cert", cert, "--tls-key", key])).unwrap();
        assert_eq!(served.scheme(), Scheme::HTTPS);
        let error = transport(&config(&["--tls-cert", cert])).unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.starts_with("invalid TLS configuration: LIBERTY_TLS_CERT is set"),
            "{message}"
        );
    }

    /// `store`'s management service without keys.
    fn unkeyed(store: &Store) -> Arc<Service> {
        Arc::new(crate::database::management_service(store, &Limits::DEFAULT, None).unwrap())
    }

    #[sqlx::test(migrations = false)]
    async fn serve_refuses_unmigrated_database(pool: PgPoolOptions, connect: PgConnectOptions) {
        let config = config(&[]);
        let store = store(pool, &connect);
        let error = start(
            &config,
            store.clone(),
            &budgets(&config),
            setup(&config, &store),
            Telemetry::disabled(),
            unkeyed(&store),
            None,
        )
        .await
        .err()
        .unwrap();
        assert!(
            format!("{error:#}").contains("run `liberty migrate`"),
            "{error:#}"
        );
    }

    #[sqlx::test(migrations = false)]
    async fn serve_upserts_the_dev_project(pool: PgPoolOptions, connect: PgConnectOptions) {
        let first = store(pool.clone(), &connect);
        first.migrate().await.unwrap();
        // A restart reconnects to the same database with a fresh store.
        // Clones share a single management scope issuer.
        let restarted = store(pool, &connect);
        let config = config(&["--dev-project", "proj1", "--dev-project-features", "f1"]);
        for store in [&first, &restarted] {
            start(
                &config,
                store.clone(),
                &budgets(&config),
                setup(&config, store),
                Telemetry::disabled(),
                unkeyed(store),
                None,
            )
            .await
            .unwrap();
        }
        let project = restarted
            .catalog()
            .project(&"proj1".parse().unwrap())
            .await
            .unwrap();
        assert_eq!(project.features, ["f1"]);
    }

    #[sqlx::test(migrations = false)]
    async fn build_auth_composes_sessions_tokens_and_anonymous_short_circuit(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        use liberty_auth::{Credentials, Identity};

        let store = store(pool, &connect);
        store.migrate().await.unwrap();
        let cfg = config(&["--dev-project", "proj1"]);
        let dev = cfg.dev_setup().unwrap();
        let wiring = build_auth(&cfg, &dev, &store).unwrap();
        let project: ProjectId = "proj1".parse().unwrap();
        let anon = wiring
            .auth
            .authenticate(Some(&project), &Credentials::Anonymous)
            .await
            .unwrap();
        assert_eq!(anon, Identity::anonymous());
        let refused = wiring
            .auth
            .authenticate(
                Some(&project),
                &Credentials::Bearer("unknown-bearer-token".to_owned()),
            )
            .await;
        assert!(matches!(
            refused,
            Err(liberty_auth::AuthError::SessionNotFound)
        ));
    }
}
