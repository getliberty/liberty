//! The stdio transport: one local agent, one token's principal.

use std::sync::Arc;

use liberty_manage::ClientKey;
use rmcp::ServiceExt;

use crate::auth::BearerToken;
use crate::error::{Error, Result};
use crate::gateway::Gateway;
use crate::server::{McpConfig, McpServer};

/// Serves MCP on stdin/stdout until the client closes, as the principal of
/// `token` (the server binary reads it from [`crate::TOKEN_ENV`]; `None` when it
/// is unset or empty). stdio never runs as the local operator.
///
/// # Errors
/// [`Error::MissingToken`], [`Error::TokenRefused`] or
/// [`Error::TokenUnchecked`] before anything is
/// served; [`Error::Transport`] when the session fails.
pub async fn serve_stdio<G: Gateway>(
    gateway: Arc<G>,
    token: Option<BearerToken>,
    config: &McpConfig,
) -> Result<()> {
    let token = token.ok_or(Error::MissingToken)?;
    let server = McpServer::new(gateway, token, ClientKey::LOCAL, config).await?;
    let (input, output) = rmcp::transport::stdio();
    let transport = rmcp::transport::async_rw::AsyncRwTransport::new(input, output)
        .with_max_line_length(config.limits.max_request_bytes);
    let running = server
        .serve(transport)
        .await
        .map_err(|failure| Error::Transport(Box::new(failure)))?;
    running
        .waiting()
        .await
        .map_err(|failure| Error::Transport(Box::new(failure)))?;
    Ok(())
}
