//! Read-only MCP discovery. The scope limits exposure. The token's
//! current principal and memberships authorize every call. Human review: auth.
//! - `http`: isolated streamable HTTP behind a TLS reverse proxy.
//! - `oauth`: public resource metadata and pinned verification policy.
//! - `content`: selected-project dataset read adapter.
//! - `reload`: SIGHUP replaces the OAuth issuer's key set in place.

mod content;
mod http;
mod oauth;
mod reload;

pub(crate) use content::Reader as ContentReader;

use std::sync::Arc;

use clap::{ArgGroup, Args};
use liberty_auth::AccessTokenVerifier;
use liberty_core::{Limits, ProjectId};
use liberty_manage::content::Selection;
use liberty_manage::{Credentials, PrincipalResolver, ResolveError, ResolvedCaller, Service};
use liberty_mcp::{
    AuthFailure, Authenticator, BearerToken, DiscoveryScope, Error, ManageGateway, McpConfig,
    RequestStateKey, TOKEN_ENV, serve_stdio,
};
use liberty_store::Store;
use zeroize::Zeroize as _;

use super::listener::Listener;
use crate::config::KeyFlags;
use crate::database::DatabaseConfig;

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("transport").args(["stdio", "http"]).required(true)))]
#[command(group(ArgGroup::new("scope").args(["admin", "project", "projects", "content_project", "content_client"]).required(true)))]
pub(crate) struct Config {
    #[arg(long, help = format!(
        "Use stdin/stdout locally. Set {TOKEN_ENV} to a management robot or session token"
    ))]
    stdio: bool,
    #[command(flatten)]
    listener: http::Options,
    #[command(flatten)]
    oauth: oauth::OAuthOptions,
    /// Discover projects visible through the caller's memberships.
    #[arg(long)]
    projects: bool,
    /// Discover projects as an instance administrator.
    #[arg(long)]
    admin: bool,
    /// Restrict discovery to this project and its datasets.
    #[arg(long, value_name = "ID")]
    project: Option<ProjectId>,
    /// Enable Content MCP tools (reads and policy-governed writes) for this local project.
    #[arg(long, value_name = "ID", conflicts_with = "http", requires = "stdio")]
    content_project: Option<ProjectId>,
    #[command(flatten)]
    database: DatabaseConfig,
    /// The key file that seals webhook secrets and headers.
    #[command(flatten)]
    keys: KeyFlags,
}

/// Read outside clap so no flag, usage error or debug dump contains a token.
fn token() -> anyhow::Result<BearerToken> {
    match std::env::var(TOKEN_ENV) {
        Ok(value) => BearerToken::new(value).ok_or_else(|| Error::MissingToken.into()),
        Err(std::env::VarError::NotPresent) => Err(Error::MissingToken.into()),
        Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("{TOKEN_ENV} must be UTF-8"),
    }
}

enum Transport {
    Stdio(BearerToken),
    Http(Box<Listener>),
}

pub(crate) async fn run(config: Config) -> anyhow::Result<()> {
    let scope = match (
        config.admin,
        config.projects,
        config.project,
        config.content_project,
        config.oauth.content_client.is_some(),
    ) {
        (true, false, None, None, false) => DiscoveryScope::Admin,
        (false, true, None, None, false) => DiscoveryScope::Projects,
        (false, false, Some(id), None, false) => DiscoveryScope::Project(id),
        (false, false, None, Some(id), false) => DiscoveryScope::ProjectContent(id),
        (false, false, None, None, true) => DiscoveryScope::GrantedProject,
        _ => anyhow::bail!("choose exactly one MCP scope (see mcp --help)"),
    };
    let (transport, resource) = match (config.stdio, config.listener.http, config.listener.host) {
        (true, None, None) => (Transport::Stdio(token()?), None),
        (false, Some(address), Some(host)) => {
            let resource = config.oauth.resource(&host, &scope)?;
            let listener = Listener::new(
                address,
                host,
                &config.listener.proxies,
                config.database.db_max_connections,
            )?;
            (Transport::Http(Box::new(listener)), resource)
        }
        _ => anyhow::bail!("choose --stdio or --http ADDR --host HOST"),
    };
    let limits = Limits::DEFAULT;
    let scope = match scope {
        DiscoveryScope::Projects if resource.is_some() => DiscoveryScope::LinkedProjects,
        other => other,
    };
    let mcp = McpConfig::discovery(&limits, scope.clone())?;
    let mcp = match scope {
        DiscoveryScope::ProjectContent(_) | DiscoveryScope::GrantedProject => {
            let key = RequestStateKey::new(liberty_auth::SessionToken::generate().sha256());
            mcp.with_confirmations(key)
        }
        _ => mcp,
    };
    let store = config.database.connect().await?;
    let service = config.keys.service(&store, &limits).await?.service;
    let verifier = resource.as_ref().map(|r| Arc::clone(&r.verifier));
    let gateway = Arc::new(gateway((store, service), scope, &limits, verifier)?);
    let token = match transport {
        Transport::Http(listener) => {
            return http::serve(*listener, gateway, &mcp, resource.as_ref()).await;
        }
        Transport::Stdio(token) => token,
    };
    match serve_stdio(gateway, Some(token), &mcp).await {
        // Protocol errors may contain client-supplied text, including secrets.
        Err(Error::Transport(_)) => anyhow::bail!(
            "MCP stdio session failed. Check the client handshake and JSON-RPC framing"
        ),
        result => result.map_err(Into::into),
    }
}

fn gateway(
    (store, service): (Store, Service),
    scope: DiscoveryScope,
    limits: &Limits,
    verifier: Option<Arc<AccessTokenVerifier>>,
) -> anyhow::Result<ManageGateway<Auth>> {
    let selection = match &scope {
        DiscoveryScope::ProjectContent(project) => Some(Selection::Local(project.clone())),
        DiscoveryScope::GrantedProject => {
            anyhow::ensure!(verifier.is_some(), Error::IssuerRequired);
            Some(Selection::Issuer)
        }
        _ => None,
    };
    let service = match selection {
        Some(binding) => {
            let reads = liberty_api::ProjectReads::new(store.clone(), limits)?;
            service.with_project_reads(binding, store.clone(), content::Reader::new(reads))
        }
        None => service,
    };
    let resolver = PrincipalResolver::for_store(store.clone(), &limits.auth);
    Ok(ManageGateway::new(
        Arc::new(service),
        Auth {
            resolver,
            scope,
            oauth: verifier.map(|v| (store, v)),
        },
    ))
}

struct Auth {
    oauth: Option<(Store, Arc<AccessTokenVerifier>)>,
    resolver: PrincipalResolver,
    scope: DiscoveryScope,
}

/// Wipe the resolver's temporary owned copy even on cancellation.
struct Presented(Credentials);

impl Drop for Presented {
    fn drop(&mut self) {
        if let Credentials::Bearer(text) = &mut self.0 {
            text.zeroize();
        }
    }
}

impl Authenticator for Auth {
    async fn authenticate(&self, token: &BearerToken) -> Result<ResolvedCaller, AuthFailure> {
        let caller = if let Some((store, verifier)) = &self.oauth {
            self.resolver
                .resolve_oauth(store, verifier, token.expose())
                .await
        } else {
            let presented = Presented(Credentials::Bearer(token.expose().to_owned()));
            self.resolver.resolve(&presented.0).await
        }
        .map_err(|error| match error {
            ResolveError::InsufficientScope => AuthFailure::InsufficientScope,
            ResolveError::Unauthenticated => AuthFailure::Refused,
            ResolveError::Busy => AuthFailure::Busy,
            ResolveError::Store(_) | ResolveError::Clock(_) | ResolveError::Memberships(_) => {
                AuthFailure::Unavailable(Box::new(error))
            }
        })?;
        if matches!(self.scope, DiscoveryScope::Admin) && !caller.is_instance_admin() {
            return Err(AuthFailure::Refused);
        }
        Ok(caller)
    }
}
