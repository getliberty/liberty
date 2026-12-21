//! The `cargo xtask dev` command: checks, preparation, then the session.

use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::process::Stdio;

use anyhow::{Context as _, bail};
use camino::Utf8Path;

use super::certificate::{self, DevCertificate, TRUST_HINT};
use super::children::{self, Child};
use super::{database, studio};
use crate::devenv::secrets::{self, DevPassword};
use crate::devenv::{DevEnv, STUDIO_PORT_ENV};
use crate::process::{self, interrupt_scope, listening};
use crate::{setup, workspace};

/// Arguments of `cargo xtask dev`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// Production speed: an optimised server (`cargo build --release`) and a
    /// built, minified Studio (`sanity build`, `sanity preview`).
    #[arg(long)]
    release: bool,
    /// Start from a fresh dev database: drop it (closing its connections),
    /// then create, migrate and seed it again. Only the dev database of
    /// `deploy/dev/devenv.toml` is touched.
    #[arg(long)]
    fresh: bool,
    #[command(flatten)]
    target: Target,
}

#[derive(Debug, clap::Args)]
#[group(multiple = false)]
struct Target {
    /// Start a temporary Console with sample posts and authors, without Studio.
    #[arg(long, conflicts_with = "fresh")]
    demo: bool,
    /// Run the admin Console against an isolated, temporary test database instead of Studio.
    #[arg(long, conflicts_with = "fresh")]
    console: bool,
}

/// How `cargo xtask dev` builds the server and serves the Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// A debug `liberty` and `sanity dev` (fast rebuilds, slow pages).
    Dev,
    /// A release `liberty` and a production Studio build: what a
    /// deployment feels like.
    Release,
}

/// What `cargo xtask dev` does with an existing dev database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DevDatabase {
    /// Keep it: migrate, and seed only a missing dataset.
    Keep,
    /// Drop it and start from the seed data.
    Fresh,
}

pub fn run(
    Args {
        release,
        fresh,
        target,
    }: Args,
) -> anyhow::Result<()> {
    let mode = if release { Mode::Release } else { Mode::Dev };
    let database = if fresh {
        DevDatabase::Fresh
    } else {
        DevDatabase::Keep
    };
    let root = workspace::root()?;
    let env = DevEnv::load()?;
    let runtime = tokio::runtime::Runtime::new().context("starting the Tokio runtime")?;
    if target.console || target.demo {
        return runtime.block_on(super::console::run(&root, &env, mode, target.demo));
    }
    runtime.block_on(refuse_taken_ports(&env))?;
    setup::services_up(&root)?;
    setup::report_postgres_config(&root)?;
    let password = secrets::load()?;
    let target = workspace::metadata(&root)?.target_directory;
    let certificate = certificate::issue(&target, &env)?;
    let liberty = database::build(&root, &target, mode)?;
    database::prepare(&root, &env, &password, &liberty, database)?;
    // One login secret per run: the server requires it, the Studio sends it.
    let secret = login_secret(&liberty)?;
    let studio_dir = studio::generate(&root, &target, &env, &secret)?;
    let studio = studio::command(&studio_dir, &env, mode)?;
    let server = Server {
        liberty: &liberty,
        certificate: &certificate,
        secret: &secret,
    };
    runtime.block_on(session(&env, &password, server, studio))
}

/// A fresh dev login secret from `liberty dev-login-secret`: the server's
/// own generator (`LoginSecret::generate`), so there is one implementation
/// and xtask needs no edge to `liberty-auth`.
pub(super) fn login_secret(liberty: &Utf8Path) -> anyhow::Result<String> {
    let secret = process::output(process::tool(liberty).arg("dev-login-secret"))?
        .trim()
        .to_owned();
    if secret.is_empty() {
        bail!("{liberty} dev-login-secret printed nothing");
    }
    Ok(secret)
}

/// The loopback addresses of `port`.
fn loopback(port: u16) -> Vec<SocketAddr> {
    [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ]
    .into_iter()
    .map(|ip| SocketAddr::new(ip, port))
    .collect()
}

/// Fails when something already listens on the server or Studio port,
/// naming how to move the Studio; the other process is left alone.
async fn refuse_taken_ports(env: &DevEnv) -> anyhow::Result<()> {
    for addr in loopback(env.studio.port) {
        if listening(addr).await {
            bail!(
                "the Studio port {} is taken ({addr}). Leave that process alone and pick \
                 another port: {STUDIO_PORT_ENV}=<port> cargo xtask dev",
                env.studio.port
            );
        }
    }
    for addr in loopback(env.server.port) {
        if listening(addr).await {
            bail!(
                "the server port {} is taken ({addr}): stop that server (find it with \
                 `lsof -nP -iTCP:{} -sTCP:LISTEN`) or change [server] port in \
                 deploy/dev/devenv.toml",
                env.server.port,
                env.server.port
            );
        }
    }
    Ok(())
}

/// The `liberty serve` of a session: the binary, its TLS certificate and
/// this run's dev login secret.
struct Server<'a> {
    liberty: &'a Utf8Path,
    certificate: &'a DevCertificate,
    secret: &'a str,
}

/// Runs the server and the Studio until Ctrl-C or until one exits.
async fn session(
    env: &DevEnv,
    password: &DevPassword,
    Server {
        liberty,
        certificate,
        secret,
    }: Server<'_>,
    studio: studio::Studio,
) -> anyhow::Result<()> {
    let (_scope, mut interrupt) = interrupt_scope()?;
    let api = env.liberty_url()?;
    let mut server = process::child(liberty);
    server
        .arg("serve")
        .envs(env.dev_server_env(password))
        .envs(certificate.server_env())
        // In the environment, not argv (`ps` shows argv).
        .env("LIBERTY_DEV_LOGIN_SECRET", secret)
        .env("RUST_LOG", "info")
        .stdin(Stdio::null());
    let api_child = Child::spawn("liberty serve", vec![env.listen()], server)?;
    let frontend = || Child::spawn(studio.name, loopback(env.studio.port), studio.command);
    let outcome = children::pair(api_child, frontend, &mut interrupt, || {
        writeln!(
            std::io::stdout().lock(),
            "\nLiberty dev is running.\n  Studio: {}\n  API: {} (TLS, HTTP/2)\n  \
             Log in with \"Liberty dev login\".\n  \
             Ctrl-C stops the server and the Studio.\n  \
             {TRUST_HINT}\n",
            env.studio_origin(),
            api.as_str().trim_end_matches('/')
        )
        .context("writing to stdout")
    })
    .await;
    crate::cleanup::finish(outcome, report_refused(&studio.refused_log), "cleanup")
}

/// Names any Sanity host the Studio's Node side tried to reach (the DNS
/// shim refused it); an unreadable log is an error.
fn report_refused(log: &Utf8Path) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(log).with_context(|| format!("reading {log}"))?;
    let hosts: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if !hosts.is_empty() {
        writeln!(
            std::io::stderr().lock(),
            "note: the dev Studio tried to reach (refused): {}",
            hosts.join(", ")
        )
        .context("writing to stderr")?;
    }
    Ok(())
}
