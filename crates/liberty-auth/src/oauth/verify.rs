//! Verify access tokens without accepting ID tokens or opaque local credentials.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use jsonwebtoken::get_current_timestamp;
use liberty_core::{ContentMcpPolicy, ProjectId};
use liberty_store::ExternalIdentity;
use serde::Deserialize;

use super::fields::{optional, unsupported};
use super::lifetime::Window;
use super::{KeySetError, keys, signed};
use crate::sync::lock;

type Keys = Arc<HashMap<String, keys::Key>>;

/// Bearer refusal categories (RFC 6750). No submitted data is exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenDenied {
    /// The issuer, key, signature, token profile or claims failed verification.
    #[error("invalid access token")]
    InvalidToken,
    /// An otherwise valid access token lacks the required scope.
    #[error("insufficient access token scope")]
    InsufficientScope,
}

/// Verification policy for one issuer, audience and required case-sensitive scope.
/// One indexed key lookup, one signature check and linear work in the token length.
/// Tokens and their claims are never cached or logged. The key set can be
/// replaced whole ([`Self::reload`]); a verification uses one set throughout.
pub struct AccessTokenVerifier {
    issuer: String,
    audience: String,
    scope: &'static str,
    // Held only to clone or swap the Arc, never across a signature check.
    keys: Mutex<Keys>,
    project_client: Option<String>,
}

/// A checked issuer identity and its inseparable project restriction, if any.
/// The identity provider owns client registration and interactive consent.
pub struct VerifiedAccess {
    identity: ExternalIdentity,
    project: Option<ProjectId>,
    content_policy: Option<ContentMcpPolicy>,
}

impl VerifiedAccess {
    /// The Content MCP ceiling consented by the user for this project grant,
    /// or `None` when this verifier is not bound to a project client.
    pub const fn content_policy(&self) -> Option<ContentMcpPolicy> {
        self.content_policy
    }

    /// Resolve the linked account while retaining the signed project restriction.
    pub fn into_parts(self) -> (ExternalIdentity, Option<ProjectId>) {
        (self.identity, self.project)
    }
}

#[derive(Deserialize)]
struct Claims {
    // jsonwebtoken checks the issuer but accepts arrays for iss. Enforce
    // the JSON types; `lifetime` checks the dates with bounded skew.
    #[serde(rename = "iss")]
    _issuer: String,
    #[serde(default)]
    nbf: u64,
    sub: String,
    client_id: String,
    #[serde(default, deserialize_with = "optional")]
    liberty_project_id: Option<ProjectId>,
    #[serde(default, deserialize_with = "optional")]
    liberty_content_policy: Option<ContentMcpPolicy>,
    jti: String,
    iat: u64,
    exp: u64,
    #[serde(default, deserialize_with = "optional")]
    scope: Option<String>,
    #[serde(default, rename = "cnf", deserialize_with = "unsupported")]
    _binding: (),
}

/// One RFC 6749 §3.3 scope-token.
fn scope_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| matches!(b, 0x21 | 0x23..=0x5b | 0x5d..=0x7e))
}

impl AccessTokenVerifier {
    /// Compile a trusted local JWKS. No keys are learned from incoming tokens.
    pub fn new(
        issuer: String,
        audience: &str,
        scope: &'static str,
        jwks: &[u8],
    ) -> Result<Self, KeySetError> {
        ExternalIdentity::validate_issuer(&issuer)?;
        if audience.is_empty() || audience.trim() != audience || !scope_token(scope) {
            return Err(KeySetError::Policy);
        }
        let keys = keys::load(jwks, &issuer, audience)?;
        Ok(Self {
            issuer,
            audience: audience.to_owned(),
            scope,
            keys: Mutex::new(Arc::new(keys)),
            project_client: None,
        })
    }

    /// Require one project selected by the issuer for this exact OAuth client.
    /// Tokens for other clients or missing a project never establish a caller.
    pub fn for_project_client(mut self, client: String) -> Result<Self, KeySetError> {
        if client.is_empty() || client.trim() != client || client.chars().any(char::is_control) {
            return Err(KeySetError::Policy);
        }
        self.project_client = Some(client);
        Ok(self)
    }

    /// The configured issuer, for resource metadata.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// Replace the trusted key set with `jwks`, checked exactly as at
    /// construction, and return how many keys it holds. Verifications that
    /// already started finish with the set they began with. On error the
    /// previous set stays in force. O(k) in the number of keys.
    ///
    /// # Errors
    /// The [`KeySetError`] that [`Self::new`] would return for `jwks`.
    pub fn reload(&self, jwks: &[u8]) -> Result<usize, KeySetError> {
        let keys = keys::load(jwks, &self.issuer, &self.audience)?;
        let count = keys.len();
        *lock(&self.keys) = Arc::new(keys);
        Ok(count)
    }

    /// Return the verified identity and optional project selection.
    /// Only disclose a missing scope after all other verification succeeds.
    pub fn verify(&self, token: &str) -> Result<VerifiedAccess, TokenDenied> {
        let keys = Arc::clone(&lock(&self.keys));
        let claims: Claims = signed::decode(signed::Profile::Access, token, &keys)?;
        let window = Window {
            issued_at: claims.iat,
            not_before: claims.nbf,
            expires: claims.exp,
        };
        if !window.admits(get_current_timestamp())
            || claims.client_id.trim().is_empty()
            || claims.jti.trim().is_empty()
        {
            return Err(TokenDenied::InvalidToken);
        }
        let (project, content_policy) = match (
            &self.project_client,
            claims.liberty_project_id,
            claims.liberty_content_policy,
        ) {
            (None, None, None) => (None, None),
            (Some(client), Some(project), policy) if client == &claims.client_id => {
                // Fail-closed: a project grant without an explicit consented
                // policy claim is capped at `read`.
                (
                    Some(project),
                    Some(policy.unwrap_or(ContentMcpPolicy::Read)),
                )
            }
            _ => return Err(TokenDenied::InvalidToken),
        };
        let identity = ExternalIdentity::new(&self.issuer, &claims.sub)?;
        let scope = claims.scope.ok_or(TokenDenied::InsufficientScope)?;
        let mut granted = false;
        for value in scope.split(' ') {
            if !scope_token(value) {
                return Err(TokenDenied::InvalidToken);
            }
            granted |= value == self.scope;
        }
        if !granted {
            return Err(TokenDenied::InsufficientScope);
        }
        Ok(VerifiedAccess {
            identity,
            project,
            content_policy,
        })
    }
}
