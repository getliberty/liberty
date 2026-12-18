//! `cargo xtask intercept`: runs the interception harness.

use std::{io::Write as _, net::SocketAddr, sync::PoisonError};

use anyhow::Context as _;

use super::{
    generate::{node_options, write_dns_shim},
    layout::intercept_dir,
    proxy::{ProxyConfig, start_proxy},
    refusals::Refusals,
    test_ca::{CA_CERT_FILE, load_or_create_ca},
};
use crate::devenv::DevEnv;

/// Arguments of `cargo xtask intercept`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Start the intercept proxy in the foreground, until Ctrl-C.
    Run(RunArgs),
}

#[derive(Debug, clap::Args)]
struct RunArgs {
    /// Address the TLS-terminating proxy listens on.
    #[arg(long, default_value = "127.0.0.1:443")]
    listen: SocketAddr,
    /// Liberty origin the proxy forwards to (default: the dev server of
    /// `deploy/dev/devenv.toml`).
    #[arg(long)]
    upstream: Option<String>,
}

pub fn run(args: Args) -> anyhow::Result<()> {
    match args.command {
        Command::Run(run_args) => tokio::runtime::Runtime::new()
            .context("starting the Tokio runtime")?
            .block_on(run_proxy(run_args)),
    }
}

async fn run_proxy(args: RunArgs) -> anyhow::Result<()> {
    let dir = intercept_dir()?;
    let ca = load_or_create_ca(&dir)?;
    let dns_shim = write_dns_shim(&dir)?;
    let log_path = dir.join("access.log");
    let upstream = match args.upstream {
        Some(upstream) => upstream,
        None => DevEnv::load()?.proxy_upstream(),
    };
    let proxy = start_proxy(
        &ca,
        ProxyConfig {
            listen: args.listen,
            upstream: upstream.clone(),
            log_path: log_path.clone(),
            preview_dir: None,
        },
    )
    .await?;

    let ca_path = dir.join(CA_CERT_FILE);
    let mut out = std::io::stdout().lock();
    writeln!(
        out,
        "intercept proxy on https://{} -> {}",
        proxy.addr, upstream
    )?;
    writeln!(out, "CA certificate: {ca_path}")?;
    writeln!(out, "CA SPKI (sha256, base64): {}", ca.spki_sha256_b64)?;
    writeln!(out, "log: {log_path}")?;
    writeln!(out, "for Node clients:")?;
    writeln!(out, "  export NODE_EXTRA_CA_CERTS='{ca_path}'")?;
    writeln!(out, "  export NODE_OPTIONS='{}'", node_options(&dns_shim)?)?;
    writeln!(out, "press Ctrl-C to stop")?;
    drop(out);

    tokio::signal::ctrl_c()
        .await
        .context("waiting for Ctrl-C")?;
    proxy.check_log()?;
    let refused: Vec<String> = Refusals::classify(
        proxy
            .refused_hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned(),
    )
    .lines()
    .collect();
    if !refused.is_empty() {
        writeln!(std::io::stdout(), "refused hosts: {}", refused.join(", "))?;
    }
    Ok(())
}
