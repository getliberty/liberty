//! Who a tool call runs as. stdio serves one token for the whole
//! connection; streamable HTTP authenticates every request in its layer
//! (`transport/http.rs`), which leaves the caller in the request's
//! extensions. Either way the caller is authenticated for each request,
//! and again after a person confirms, so a token revoked meanwhile stops.

use http::request::Parts;
use liberty_manage::ClientKey;
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer};

use crate::auth::{AuthFailure, BearerToken};
use crate::gateway::Gateway;

/// Where a connection's caller comes from.
#[derive(Debug, Clone)]
pub(crate) enum Principal {
    /// One token for the connection (stdio), from `client`.
    Connection {
        token: BearerToken,
        client: ClientKey,
    },
    /// Each HTTP request's own token, authenticated by the HTTP layer.
    PerRequest,
}

/// What the HTTP layer leaves in a request's extensions once its token is
/// authenticated.
#[derive(Debug, Clone)]
pub(crate) struct HttpCaller<C> {
    pub(crate) token: BearerToken,
    pub(crate) caller: C,
    pub(crate) client: ClientKey,
}

/// The authenticated caller of one call.
pub(crate) struct Calling<C> {
    pub(crate) caller: C,
    pub(crate) client: ClientKey,
    /// The token it presented: what a confirmation is bound to and what is
    /// authenticated again after a person answers.
    pub(crate) token: BearerToken,
}

impl Principal {
    /// The caller of the call `context` carries.
    pub(crate) async fn caller<G: Gateway>(
        &self,
        gateway: &G,
        context: &RequestContext<RoleServer>,
    ) -> Result<Calling<G::Caller>, ErrorData> {
        match self {
            Self::Connection { token, client } => Ok(Calling {
                caller: authenticate(gateway, token).await?,
                client: *client,
                token: token.clone(),
            }),
            Self::PerRequest => {
                let http = context
                    .extensions
                    .get::<Parts>()
                    .and_then(|parts| parts.extensions.get::<HttpCaller<G::Caller>>())
                    .ok_or_else(|| {
                        ErrorData::internal_error(
                            "the HTTP request reached the MCP server without passing its authentication layer; serve it through `streamable_http`",
                            None,
                        )
                    })?;
                Ok(Calling {
                    caller: http.caller.clone(),
                    client: http.client,
                    token: http.token.clone(),
                })
            }
        }
    }
}

impl<C> Calling<C> {
    /// The same caller, authenticated again (after a person answered).
    pub(crate) async fn again<G: Gateway<Caller = C>>(
        &self,
        gateway: &G,
    ) -> Result<Calling<C>, ErrorData> {
        Ok(Calling {
            caller: authenticate(gateway, &self.token).await?,
            client: self.client,
            token: self.token.clone(),
        })
    }
}

async fn authenticate<G: Gateway>(
    gateway: &G,
    token: &BearerToken,
) -> Result<G::Caller, ErrorData> {
    gateway
        .authenticate(token)
        .await
        .map_err(|failure| match failure {
            AuthFailure::Refused | AuthFailure::InsufficientScope => {
                ErrorData::invalid_request(crate::Error::TokenRefused.to_string(), None)
            }
            AuthFailure::Busy => ErrorData::internal_error(failure.to_string(), None),
            AuthFailure::Unavailable(_) => {
                tracing::error!(error = %failure, "MCP could not check a token");
                ErrorData::internal_error(
                    "the credential store could not be read; retry shortly",
                    None,
                )
            }
        })
}
