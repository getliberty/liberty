//! Isolated operator console, app and API, for a same-origin HTTPS reverse proxy.

mod app;
mod mail;
mod template;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context as _;
use clap::Args;
use http::uri::Authority;
use liberty_api::telemetry::Telemetry;
use liberty_api::{ProjectReads, console_router};
use liberty_auth::PasswordAuthenticator;
use liberty_core::Limits;
use liberty_manage::ConsoleAuth;

use super::listener::Listener;
use super::mcp::ContentReader;
use crate::config::{HistoryFlags, KeyFlags, ProxyConfig, TelemetryFlags};
use crate::database::DatabaseConfig;
use crate::metrics_reader::{HistoryReader, SystemMetricsReader};
use crate::telemetry::{self, Logging, Pipeline};

#[derive(Debug, Args)]
pub(crate) struct Config {
    /// Socket behind a TLS reverse proxy: loopback, or any address with
    /// `--trusted-proxies` naming that proxy.
    #[arg(long, env = "LIBERTY_CONSOLE_HTTP")]
    http: SocketAddr,
    /// Exact public HTTPS authority, including any nonstandard port.
    #[arg(long, env = "LIBERTY_CONSOLE_HOST")]
    host: Authority,
    #[command(flatten)]
    app: app::AppFlags,
    #[command(flatten)]
    proxies: ProxyConfig,
    #[command(flatten)]
    database: DatabaseConfig,
    /// The key file `serve` seals webhook secrets and headers with: the
    /// console creates and edits webhooks through the same commands.
    #[command(flatten)]
    keys: KeyFlags,
    #[command(flatten)]
    history: HistoryFlags,
    #[command(flatten)]
    telemetry: TelemetryFlags,
    #[command(flatten)]
    mail: mail::MailFlags,
    /// Read a local, atomically replaced status file from the backup job.
    #[arg(long, env = "LIBERTY_BACKUP_STATUS_FILE")]
    backup_status_file: Option<std::path::PathBuf>,
}

pub(crate) async fn run(config: Config, logging: Logging) -> anyhow::Result<()> {
    let export = config
        .telemetry
        .configured()
        .context("invalid telemetry configuration")?;
    telemetry::serve(export, logging, async move |telemetry, pipeline| {
        serve(config, telemetry, pipeline).await
    })
    .await
}

async fn serve(
    config: Config,
    telemetry: Telemetry,
    pipeline: &mut Pipeline,
) -> anyhow::Result<()> {
    let history = config
        .history
        .configured(config.telemetry)?
        .map(HistoryReader::new)
        .transpose()?
        .map(Arc::new);
    let app = config.app.router()?;
    let listener = Listener::new(
        config.http,
        config.host,
        &config.proxies,
        config.database.db_max_connections,
    )?;
    let limits = Limits::DEFAULT;
    let store = telemetry::attach_pool_observer(pipeline, config.database.connect().await?);
    let metrics = Arc::new(SystemMetricsReader::new(store.clone()));
    telemetry::register_process(pipeline, &telemetry, &store, metrics.clone());
    let explainer = Arc::new(ContentReader::new(ProjectReads::new(
        store.clone(),
        &limits,
    )?));
    let service = config
        .keys
        .service(&store, &limits)
        .await?
        .service
        .with_metrics(metrics.clone())
        .with_groq_explainer(store.clone(), explainer);
    let service = match &history {
        Some(reader) => service.with_metrics_history(reader.clone()),
        None => service,
    };
    let mailer = config.mail.configured(
        &listener.host,
        history.is_some() || config.backup_status_file.is_some(),
    )?;
    let service = match &mailer {
        Some(smtp) => service.with_invitation_mailer(smtp.clone()),
        None => service,
    };
    let auth = ConsoleAuth::new(store, Arc::new(PasswordAuthenticator::new(limits.auth)?));
    let api = console_router(listener.host.clone(), auth, service, &limits, &telemetry);
    let serving = listener.serve("console", app.merge(api));
    tokio::select! {
        result = serving => result,
        never = metrics.monitor_backups(config.backup_status_file.as_deref()) => never,
        never = mail::monitor(mailer.as_deref(), &metrics, history.as_deref()) => never,
    }
}
