//! Single-provider authorization code exchange. Human review required for
//! endpoint selection, the one-use browser binding and secret handling.
//! - `attempt`: browser redirect and pending proof.

use std::{fmt, pin::Pin, time::Instant};

use liberty_core::{AuthLimits, ProjectId};
use oauth2::{
    AuthUrl, AuthorizationCode, Client, ClientId, ClientSecret, EndpointNotSet, EndpointSet,
    ExtraTokenFields, HttpRequest, HttpResponse, RedirectUrl, RequestTokenError,
    StandardRevocableToken, StandardTokenResponse, TokenUrl,
    basic::{
        BasicErrorResponse, BasicRevocationErrorResponse, BasicTokenIntrospectionResponse,
        BasicTokenType,
    },
    url::Url,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use super::{IdTokenVerifier, InvalidIdToken, KeySetError, VerifiedIdentity};
use crate::{
    LoginRedirect, SidExchange, SidExchangeError,
    secret::{Secret, SecretDigest},
};

/// Sign-ins that may be at the provider at once, per server. Starting one
/// needs no credential, so a full table refuses new ones and never ends one
/// in progress; sized so that filling it takes 50 starts a second for the
/// whole attempt lifetime, at about 1 KiB each.
const MAX_PENDING_ATTEMPTS: usize = 16_384;

/// Startup-only provider settings. All endpoints are operator supplied.
pub struct OidcConfig<'a> {
    /// Canonical issuer for identity links.
    pub issuer: &'a str,
    /// Confidential OAuth client registered with the provider.
    pub client_id: &'a str,
    /// Read from the operator's secret store.
    pub client_secret: &'a str,
    /// Front-channel destination.
    pub authorization_url: &'a str,
    /// Back-channel destination.
    pub token_url: &'a str,
    /// Registered HTTPS redirect URI, independent of request headers.
    pub callback_url: &'a str,
    /// Pinned verification keys.
    pub jwks: &'a [u8],
}

/// Redacted outcomes. Never forward provider response text or tokens.
#[derive(Debug, Clone, Copy, thiserror::Error, PartialEq, Eq)]
pub enum OidcError {
    /// Rejected, cancelled, expired or unknown login.
    #[error("sign-in failed")]
    Denied,
    /// Token service or local exchange unavailable.
    #[error("sign-in unavailable")]
    Unavailable,
}

impl From<SidExchangeError> for OidcError {
    fn from(error: SidExchangeError) -> Self {
        match error {
            SidExchangeError::SessionNotFound => Self::Denied,
            SidExchangeError::Poisoned => Self::Unavailable,
        }
    }
}
impl From<InvalidIdToken> for OidcError {
    fn from(_: InvalidIdToken) -> Self {
        Self::Denied
    }
}
impl From<RequestTokenError<Self, BasicErrorResponse>> for OidcError {
    fn from(error: RequestTokenError<Self, BasicErrorResponse>) -> Self {
        match error {
            RequestTokenError::ServerResponse(_) => Self::Denied,
            RequestTokenError::Request(reason) => reason,
            RequestTokenError::Parse(..) | RequestTokenError::Other(_) => Self::Unavailable,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Claims {
    id_token: String,
}
impl fmt::Debug for Claims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Secret::fmt_redacted("Claims", f)
    }
}
impl ExtraTokenFields for Claims {}

type CodeClient = Client<
    BasicErrorResponse,
    StandardTokenResponse<Claims, BasicTokenType>,
    BasicTokenIntrospectionResponse,
    StandardRevocableToken,
    BasicRevocationErrorResponse,
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointSet,
>;
type Reply = Pin<Box<dyn Future<Output = Result<HttpResponse, OidcError>> + Send>>;

struct Transport(Box<dyn Fn(HttpRequest) -> Reply + Send + Sync>);

impl oauth2::AsyncHttpClient<'_> for Transport {
    type Error = OidcError;
    type Future = Reply;

    fn call(&self, request: HttpRequest) -> Self::Future {
        (self.0)(request)
    }
}

/// A completed exchange, still subject to local sign-in authorization.
pub struct OidcLogin {
    /// Proof for local account lookup.
    pub identity: VerifiedIdentity,
    /// Project selected before leaving Studio.
    pub project: ProjectId,
    /// Previously validated return destination.
    pub redirect: LoginRedirect,
}

/// One compiled provider per server, with bounded in-memory attempts.
pub struct OidcProvider {
    client: CodeClient,
    verifier: IdTokenVerifier,
    attempts: SidExchange<Attempt>,
    send: Transport,
    slots: Semaphore,
    timeout: std::time::Duration,
    callback: Url,
}

fn endpoint(raw: &str) -> Result<Url, KeySetError> {
    let Ok(url) = Url::parse(raw) else {
        return Err(KeySetError::Policy);
    };
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str() != raw
    {
        return Err(KeySetError::Policy);
    }
    Ok(url)
}

impl OidcProvider {
    /// Compile configuration. The transport must enforce TLS, bound response
    /// size, and never follow redirects, retry or log request or response data.
    pub fn new<F>(
        config: &OidcConfig<'_>,
        limits: &AuthLimits,
        send: impl Fn(HttpRequest) -> F + Send + Sync + 'static,
    ) -> Result<Self, KeySetError>
    where
        F: Future<Output = Result<HttpResponse, OidcError>> + Send + 'static,
    {
        if config.client_secret.trim().is_empty() {
            return Err(KeySetError::Policy);
        }
        let callback = endpoint(config.callback_url)?;
        let client = Client::new(ClientId::new(config.client_id.into()))
            .set_client_secret(ClientSecret::new(config.client_secret.into()))
            .set_auth_uri(AuthUrl::from_url(endpoint(config.authorization_url)?))
            .set_token_uri(TokenUrl::from_url(endpoint(config.token_url)?))
            .set_redirect_uri(RedirectUrl::from_url(callback.clone()));
        Ok(Self {
            client,
            callback,
            verifier: IdTokenVerifier::new(
                config.issuer.into(),
                config.client_id.into(),
                config.jwks,
            )?,
            attempts: SidExchange::new(limits.oidc_attempt_ttl, MAX_PENDING_ATTEMPTS),
            slots: Semaphore::new(limits.oidc_exchanges),
            timeout: limits.oidc_timeout,
            send: Transport(Box::new(move |request| Box::pin(send(request)))),
        })
    }

    /// Registered redirect URI for the HTTP adapter.
    pub fn callback(&self) -> &Url {
        &self.callback
    }

    /// Browser cookie lifetime equals the pending attempt lifetime.
    pub fn ttl(&self) -> std::time::Duration {
        self.attempts.ttl()
    }

    /// Consume state even on cancellation. Verify the browser before sending
    /// the one-use code. No provider access or refresh token leaves this call.
    pub async fn complete(
        &self,
        state: &str,
        binding: &str,
        code: Option<String>,
        now: Instant,
    ) -> Result<OidcLogin, OidcError> {
        let attempt = self.attempts.redeem(state, now)?;
        if attempt.binding != SecretDigest::of(binding) {
            return Err(OidcError::Denied);
        }
        let code = code
            .filter(|value| !value.is_empty())
            .ok_or(OidcError::Denied)?;
        let Ok(_slot) = self.slots.try_acquire() else {
            return Err(OidcError::Unavailable);
        };
        let request = self
            .client
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(attempt.verifier);
        let Ok(reply) = tokio::time::timeout(self.timeout, request.request_async(&self.send)).await
        else {
            return Err(OidcError::Unavailable);
        };
        let identity = self
            .verifier
            .verify(&reply?.extra_fields().id_token, attempt.nonce.expose())?;
        Ok(OidcLogin {
            identity,
            project: attempt.project,
            redirect: attempt.redirect,
        })
    }
}
mod attempt;
use attempt::Attempt;
pub use attempt::OidcStart;

#[cfg(test)]
mod tests {
    #[test]
    fn token_reply_debug_identifies_claims_without_exposing_provider_data() {
        let claims = super::Claims {
            id_token: "private-token".into(),
        };
        assert_eq!(format!("{claims:?}"), "Claims(<redacted>)");
    }
}
