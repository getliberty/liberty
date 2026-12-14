//! Pin one resource to its public HTTPS origin and one authorization server.
//! Human review required for issuer, audience and scope binding.

use std::{path::PathBuf, sync::Arc};

use anyhow::Context as _;
use axum::{Router, routing::get};
use clap::Args;
use http::{header::CONTENT_TYPE, uri::Authority};
use liberty_auth::AccessTokenVerifier;
use liberty_mcp::{DiscoveryScope, Gateway, McpHttpService};
use serde_json::json;
use url::Url;

pub(super) const PATH: &str = "/mcp";

#[derive(Debug, Args)]
pub(super) struct OAuthOptions {
    /// Enable Content MCP tools (reads and policy-governed writes) for this
    /// registered OAuth client. The issuer must sign `liberty_project_id`
    /// (and `liberty_content_policy` for write consent) into every token.
    #[arg(long = "oauth-content-client", value_name="ID", requires_all = ["http", "oauth_issuer", "oauth_jwks"])]
    pub(super) content_client: Option<String>,
    /// HTTPS authorization server. Enable OAuth in place of local bearer tokens.
    #[arg(long, env = "LIBERTY_MCP_OAUTH_ISSUER", requires_all = ["http", "oauth_jwks"])]
    oauth_issuer: Option<String>,
    /// File containing this issuer's public JSON Web Key Set.
    #[arg(long, env = "LIBERTY_MCP_OAUTH_JWKS", requires_all = ["http", "oauth_issuer"])]
    oauth_jwks: Option<PathBuf>,
}

pub(super) struct Resource {
    pub(super) verifier: Arc<AccessTokenVerifier>,
    /// The JWKS file, read again on SIGHUP (`reload`).
    pub(super) jwks: PathBuf,
    audience: Url,
    scope: &'static str,
}

impl OAuthOptions {
    pub(super) fn resource(
        self,
        host: &Authority,
        mode: &DiscoveryScope,
    ) -> anyhow::Result<Option<Resource>> {
        let (issuer, path) = match (self.oauth_issuer, self.oauth_jwks) {
            (None, None) if !matches!(mode, DiscoveryScope::GrantedProject) => return Ok(None),
            (Some(issuer), Some(path)) => (issuer, path),
            _ => anyhow::bail!("set both --oauth-issuer and --oauth-jwks"),
        };
        let audience =
            Url::parse(&format!("https://{host}{PATH}")).context("invalid public MCP URL")?;
        let scope = match mode {
            DiscoveryScope::ProjectContent(_) => {
                return Err(liberty_mcp::Error::LocalContentOnly.into());
            }
            DiscoveryScope::GrantedProject => "liberty.content.read",
            DiscoveryScope::Admin => "liberty.admin.read",
            DiscoveryScope::Projects
            | DiscoveryScope::LinkedProjects
            | DiscoveryScope::Project(_) => "liberty.project.read",
        };
        let keys = crate::config::public_keys(&path)?;
        let verifier = AccessTokenVerifier::new(issuer, audience.as_str(), scope, &keys)?;
        let verifier = match (mode, self.content_client) {
            (DiscoveryScope::GrantedProject, Some(client)) => {
                verifier.for_project_client(client)?
            }
            (DiscoveryScope::GrantedProject, None) | (_, Some(_)) => {
                return Err(liberty_mcp::Error::IssuerRequired.into());
            }
            (_, None) => verifier,
        };
        Ok(Some(Resource {
            verifier: Arc::new(verifier),
            jwks: path,
            audience,
            scope,
        }))
    }
}

impl Resource {
    pub(super) fn mount<G: Gateway>(&self, service: McpHttpService<G>) -> anyhow::Result<Router> {
        let path = format!("/.well-known/oauth-protected-resource{PATH}");
        let url = self.audience.join(&path)?;
        let metadata = axum::body::Bytes::from(serde_json::to_vec(&json!({
            "resource": self.audience.as_str(),
            "authorization_servers": [self.verifier.issuer()],
            "scopes_supported": [self.scope],
            "bearer_methods_supported": ["header"],
        }))?);
        let challenge = format!(
            r#"Bearer resource_metadata="{url}", scope="{}""#,
            self.scope
        );
        let service = service.with_oauth_challenges(&challenge)?;
        Ok(Router::new().route_service(PATH, service).route(
            &path,
            get(move || async move { ([(CONTENT_TYPE, "application/json")], metadata) }),
        ))
    }
}
