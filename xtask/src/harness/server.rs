//! A Liberty server in process: the real router and store over a run
//! database (`database.rs`) on this checkout's test Postgres (`testdb`),
//! with the projects and datasets the run needs, either a dev token or
//! a persisted user session as the only credential, and the production
//! limits. The state comes from `AppState::builder` (its cross-field rules
//! included), with uploads and the asset CDN over an in-memory blob store,
//! and is served by `liberty_api::serve`, so a run gets the production
//! connection loop. What differs per stage is its [`ServerSpec`].
//!
//! Not `liberty-testkit`: that harness panics on failure by design (it
//! serves tests), and its limits are the test ones; a ladder stage must
//! report errors and judge the product's defaults.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context as _;
use camino::Utf8Path;
use liberty_api::telemetry::Telemetry;
use liberty_api::{AppState, CorsPolicy, HostConfig, PasswordLogin};
use liberty_assets::{BlobConfig, PublicCdnUrl};
use liberty_auth::{Authenticator, User};
use liberty_core::{DatabaseLimits, DatasetName, Limits, ProjectId};
use liberty_otel::W3cPropagation;
use liberty_store::{DatabaseUrl, Store, StoreConfig, StoreOptions};
use liberty_wire::hosts::LOCAL_API_SUFFIX;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::database::{Database, DatabaseChoice};
use super::seed::seed;
use super::trace::{self, Capture};
use crate::devenv::Identity;

/// The user the client suites' dev token proves: an administrator, as a
/// Studio developer is.
const HARNESS_USER: &str = "liberty-client-suite";

/// The projects of a run and, per project, its datasets.
pub(crate) type Catalog = BTreeMap<ProjectId, BTreeSet<DatasetName>>;

/// What a stage's server serves.
pub(crate) struct ServerSpec<'a> {
    /// Transport used by the local API listener.
    pub(crate) transport: liberty_api::Transport,
    /// The API host suffixes (`HostConfig`).
    pub(crate) suffixes: &'a [&'a str],
    /// Created at start with the run's credentials and dataset visibility.
    pub(crate) catalog: &'a Catalog,
    pub(crate) acl: liberty_core::AclMode,
    /// Feature flags enabled on every seeded project (`GET /features`).
    pub(crate) features: &'a [&'a str],
    /// An NDJSON file of documents imported into every dataset of
    /// `catalog` at start, if any.
    pub(crate) documents: Option<&'a Utf8Path>,
    /// How to authenticate this run's user.
    pub(crate) authentication: super::Authentication<'a>,
    /// Whom the credential proves.
    pub(crate) user: User,
    /// Which browser origins may call (security: human review).
    pub(crate) cors: CorsPolicy,
    pub(crate) database: DatabaseChoice,
}

impl<'a> ServerSpec<'a> {
    /// The server of the client suites (`client-unit`, `client-integration`,
    /// `cli-smoke`): plain HTTP, public datasets, a scratch database and the
    /// [`harness_user`], with no feature flags, documents or browser origins.
    pub(crate) fn client(
        suffixes: &'a [&'a str],
        catalog: &'a Catalog,
        authentication: super::Authentication<'a>,
    ) -> Self {
        Self {
            transport: liberty_api::Transport::Plain,
            suffixes,
            catalog,
            acl: liberty_core::AclMode::Public,
            features: &[],
            documents: None,
            authentication,
            user: harness_user(),
            cors: CorsPolicy::default(),
            database: DatabaseChoice::Scratch,
        }
    }
}

/// The user of the client suites ([`HARNESS_USER`]).
fn harness_user() -> User {
    User::dev(
        HARNESS_USER,
        HARNESS_USER,
        format!("{HARNESS_USER}@liberty.test"),
        liberty_api::DEV_PROVIDER,
    )
}

/// The user of the dev identity of `deploy/dev/devenv.toml`.
pub(crate) fn identity_user(identity: &Identity) -> User {
    User::dev(
        identity.user_id.as_str(),
        identity.user_name.as_str(),
        identity.user_email.as_str(),
        liberty_api::DEV_PROVIDER,
    )
}

/// The dev identity's project with its one dataset.
pub(crate) fn identity_catalog(identity: &Identity) -> anyhow::Result<Catalog> {
    let project: ProjectId = identity
        .project
        .parse()
        .with_context(|| format!("the dev project id `{}`", identity.project))?;
    let dataset: DatasetName = identity
        .dataset
        .parse()
        .with_context(|| format!("the dev dataset `{}`", identity.dataset))?;
    Ok(Catalog::from([(project, BTreeSet::from([dataset]))]))
}

/// A running server; [`Self::stop`] shuts it down and finishes its
/// database (drops a scratch one).
pub(crate) struct Server {
    pub(crate) addr: SocketAddr,
    pub(crate) scheme: hyper::http::uri::Scheme,
    /// The credential for client requests.
    pub(crate) token: String,
    /// The server's spans of the requests sent with a `Capture::begin`
    /// traceparent.
    pub(crate) capture: &'static Capture,
    shutdown: Arc<Notify>,
    serving: JoinHandle<std::io::Result<()>>,
    database: Database,
}

/// Starts a server for `spec` on a free loopback port, over a database of
/// the test Postgres of the checkout at `root`.
pub(crate) async fn start(root: &Utf8Path, spec: ServerSpec<'_>) -> anyhow::Result<Server> {
    let capture = trace::install()?;
    let database = Database::create(root, spec.database).await?;
    let scheme = spec.transport.scheme();
    let started = serve(&database, spec).await;
    match started {
        Ok((listening, token)) => Ok(Server {
            addr: listening.addr,
            scheme,
            token,
            capture,
            shutdown: listening.shutdown,
            serving: listening.serving,
            database,
        }),
        Err(error) => crate::cleanup::finish(
            Err(error),
            database.finish().await,
            "finishing its database",
        ),
    }
}

/// A server serving, and how to stop it.
struct Listening {
    addr: SocketAddr,
    shutdown: Arc<Notify>,
    serving: JoinHandle<std::io::Result<()>>,
}

/// The server and its credential.
type Started = (Listening, String);

async fn serve(database: &Database, spec: ServerSpec<'_>) -> anyhow::Result<Started> {
    let store = Store::connect(store_config(DatabaseUrl::new(database.url.clone())))
        .await
        .with_context(|| format!("connecting to {}", database.name))?;
    store
        .migrate()
        .await
        .context("migrating the run's database")?;
    let user = seed(&store, &spec).await?;
    let super::authentication::Credentials { auth, login, token } =
        super::authentication::configure(&store, &spec, &user).await?;
    let hosts = HostConfig::new(spec.suffixes).context("the run's API host suffixes")?;
    let state = app_state(store, auth, login, hosts, spec.cors).await?;
    Ok((listen(state, spec.transport).await?, token))
}

/// The run's store over `database_url`: the test bounds
/// (`DatabaseLimits::TEST`, whose idle-in-transaction timeout exceeds the
/// production request timeout, the builder's rule).
fn store_config(database_url: DatabaseUrl) -> StoreConfig {
    StoreConfig::new(database_url, &DatabaseLimits::TEST, StoreOptions::TEST)
}

/// The API state of a run: the production limits, checked by the builder's
/// cross-field rules as the server's are, and blob storage in memory (a
/// run's uploads end with it).
async fn app_state(
    store: Store,
    auth: Arc<dyn Authenticator>,
    login: Option<PasswordLogin>,
    hosts: HostConfig,
    cors: CorsPolicy,
) -> anyhow::Result<AppState> {
    let blobs = BlobConfig::from_url("memory://")
        .context("the run's blob store URL")?
        .connect(Limits::DEFAULT.assets.blob)
        .await
        .context("the run's in-memory blob store")?;
    let cdn = public_cdn_url(&hosts)?;
    let cores = std::thread::available_parallelism()
        .context("the number of available cores (the asset compute pool's size)")?;
    AppState::builder(store, auth)
        .management(&Limits::DEFAULT)
        .context("the run's management service")?
        .password_login(login)
        // Request spans continue the traceparent a stage sends (`trace`).
        .telemetry(Telemetry::disabled().with_traces(Arc::new(W3cPropagation::default())))
        .hosts(hosts)
        .cors(cors)
        .blob_storage(blobs, cdn, cores, &Limits::DEFAULT)
        .context("the run's asset services")?
        .build()
        .context("the run's API state")
}

/// Where a run's asset documents say their bytes are: the first CDN host
/// the run answers for (an intercepted Sanity suffix brings one), else the
/// local API host; the CDN paths are served on every API host too.
fn public_cdn_url(hosts: &HostConfig) -> anyhow::Result<PublicCdnUrl> {
    let url = match hosts.cdn_hosts().first() {
        Some(cdn) => format!("https://{cdn}"),
        None => format!("http://{LOCAL_API_SUFFIX}"),
    };
    PublicCdnUrl::new(&url).with_context(|| format!("the run's public CDN URL {url}"))
}

/// Serves `state` on a free loopback port through `liberty_api::serve`,
/// the production connection loop and its limits.
async fn listen(state: AppState, transport: liberty_api::Transport) -> anyhow::Result<Listening> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("binding a local port for Liberty")?;
    let addr = listener.local_addr().context("reading the bound address")?;
    let shutdown = Arc::new(Notify::new());
    let stopped = Arc::clone(&shutdown);
    let serving = tokio::spawn(async move {
        liberty_api::serve(listener, transport, state, async move {
            stopped.notified().await;
        })
        .await
    });
    Ok(Listening {
        addr,
        shutdown,
        serving,
    })
}

impl Server {
    pub(crate) fn origin(&self) -> String {
        format!("{}://{}", self.scheme, self.addr)
    }

    /// Stops serving and finishes the database.
    pub(crate) async fn stop(self) -> anyhow::Result<()> {
        // Stores a permit when the server is not waiting yet.
        self.shutdown.notify_one();
        let served = self.serving.await.context("joining the Liberty task");
        let finished = self.database.finish().await;
        served?.context("Liberty stopped with an error")?;
        finished
    }

    /// Stops the server after `ran`, the outcome of a run that used it,
    /// whatever that was: the run's error first, with a failed stop as its
    /// context; a failed stop alone is the error.
    pub(crate) async fn stop_after<T>(self, ran: anyhow::Result<T>) -> anyhow::Result<T> {
        crate::cleanup::finish(ran, self.stop().await, "stopping the server")
    }
}

#[cfg(test)]
mod tests;
