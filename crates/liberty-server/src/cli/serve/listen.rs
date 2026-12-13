//! Binding `serve`'s listener, and the dev login URL it prints once bound.

use std::io::Write as _;
use std::net::SocketAddr;

use anyhow::Context as _;
use http::uri::Scheme;
use liberty_api::{Transport, dev_login_path};
use liberty_auth::LoginSecret;
use liberty_core::ProjectId;
use liberty_wire::hosts::LOCAL_API_SUFFIX;
use tokio::net::TcpListener;

use crate::config::ServeConfig;

/// Binds `config.listen` and prints the dev login URL when configured.
pub(super) async fn bind_listener(
    config: &ServeConfig,
    transport: &Transport,
    login_secret: Option<&LoginSecret>,
) -> anyhow::Result<TcpListener> {
    let listener = TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("cannot bind {}", config.listen))?;
    if let Some(secret) = login_secret {
        print_login_url(&listener, transport, config, secret)?;
    }
    Ok(listener)
}

/// Prints the dev login URL of the server bound to `listener` to the
/// terminal ([`login_url`]).
fn print_login_url(
    listener: &TcpListener,
    transport: &Transport,
    config: &ServeConfig,
    secret: &LoginSecret,
) -> anyhow::Result<()> {
    let addr = listener.local_addr().context("reading the bound address")?;
    let url = login_url(
        &transport.scheme(),
        addr,
        config.dev.project.as_ref(),
        secret,
    );
    writeln!(
        std::io::stdout().lock(),
        "dev login (a Studio's login provider URL; keep it private): {url}"
    )
    .context("printing the dev login URL")
}

/// The URL that starts a dev login on the server bound to `addr`: on the
/// dev project's host when there is one (the login needs a project).
/// Printed to stdout only, never through `tracing`; the request log records
/// route templates, not paths (`liberty-api` `middleware/trace.rs`), so a
/// login with it does not log it either.
fn login_url(
    scheme: &Scheme,
    addr: SocketAddr,
    project: Option<&ProjectId>,
    secret: &LoginSecret,
) -> String {
    let host = project.map_or_else(
        || LOCAL_API_SUFFIX.to_owned(),
        |project| format!("{project}.{LOCAL_API_SUFFIX}"),
    );
    format!(
        "{scheme}://{host}:{}{}",
        addr.port(),
        dev_login_path(secret)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_url_names_the_dev_project_host_and_the_secret() {
        let secret = LoginSecret::generate();
        let addr: SocketAddr = "127.0.0.1:4321".parse().unwrap();
        let project: ProjectId = "proj1".parse().unwrap();
        let url = login_url(&Scheme::HTTP, addr, Some(&project), &secret);
        assert_eq!(
            url,
            format!("http://proj1.localhost:4321{}", dev_login_path(&secret))
        );
        assert!(url.ends_with(secret.expose()), "{url}");
        let global = login_url(&Scheme::HTTP, addr, None, &secret);
        assert!(global.starts_with("http://localhost:4321/"), "{global}");
        // Over TLS the URL is https (the server terminates TLS itself).
        let tls = login_url(&Scheme::HTTPS, addr, None, &secret);
        assert!(tls.starts_with("https://localhost:4321/"), "{tls}");
    }
}
