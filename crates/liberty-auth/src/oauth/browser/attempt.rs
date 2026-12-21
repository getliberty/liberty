//! Start a browser-bound authorization attempt and retain its private proof.

use std::time::Instant;

use liberty_core::ProjectId;
use oauth2::{CsrfToken, PkceCodeChallenge, PkceCodeVerifier, Scope, url::Url};

use super::{OidcError, OidcProvider};
use crate::{
    LoginRedirect,
    secret::{Secret, SecretDigest},
};

pub(super) struct Attempt {
    pub(super) binding: SecretDigest,
    pub(super) nonce: Secret,
    pub(super) verifier: PkceCodeVerifier,
    pub(super) project: ProjectId,
    pub(super) redirect: LoginRedirect,
}

/// A browser redirect and its separate host-only cookie value.
pub struct OidcStart {
    location: Url,
    tag: String,
    binding: Secret,
}
impl OidcStart {
    /// Provider URL for the private redirect response.
    pub fn location(&self) -> &str {
        self.location.as_str()
    }
    /// Non-secret suffix for this attempt's browser cookie.
    pub fn binding_tag(&self) -> &str {
        &self.tag
    }

    /// Sent only in a secure, HTTP-only, host-only browser cookie.
    pub fn binding(&self) -> &str {
        self.binding.expose()
    }
}

impl OidcProvider {
    /// Start one Studio login; unavailable while too many are pending. The
    /// caller must enforce the project origin allowlist.
    pub fn start(
        &self,
        project: ProjectId,
        redirect: LoginRedirect,
        now: Instant,
    ) -> Result<OidcStart, OidcError> {
        if !matches!(redirect, LoginRedirect::Fragment { .. }) {
            return Err(OidcError::Denied);
        }
        let binding = Secret::generate();
        let nonce = Secret::generate();
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let nonce_param = nonce.expose().to_owned();
        let attempt = Attempt {
            binding: binding.digest(),
            nonce,
            verifier,
            project,
            redirect,
        };
        let state = self
            .attempts
            .issue_if_room(attempt, now)?
            .ok_or(OidcError::Unavailable)?;
        let (location, _state) = self
            .client
            .authorize_url(|| CsrfToken::new(state.as_str().into()))
            .add_scope(Scope::new("openid".into()))
            .add_extra_param("nonce", nonce_param)
            .set_pkce_challenge(challenge)
            .url();
        Ok(OidcStart {
            location,
            binding,
            tag: crate::oidc_attempt_tag(state.as_str()),
        })
    }
}
