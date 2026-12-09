//! `OpenID Connect` code flow. Human review required for issuer, audience and nonce binding.
//! Accept a single audience. Ignore profile and email claims entirely.

use std::collections::HashMap;

use jsonwebtoken::get_current_timestamp;
use liberty_store::ExternalIdentity;
use serde::Deserialize;
use subtle::ConstantTimeEq as _;

use super::lifetime::Window;
use super::{KeySetError, fields::optional, keys, signed};

/// Identity verification failed. Provider data never enters the error chain.
#[derive(Debug, thiserror::Error)]
#[error("invalid identity token")]
pub struct InvalidIdToken;

// Collapse signature and subject failures at the sign-in boundary.
impl From<super::TokenDenied> for InvalidIdToken {
    fn from(_: super::TokenDenied) -> Self {
        Self
    }
}

impl From<liberty_store::IdentityError> for InvalidIdToken {
    fn from(_: liberty_store::IdentityError) -> Self {
        Self
    }
}

/// A verified sign-in identity. This proof carries no local grants or provider tokens.
pub struct VerifiedIdentity(ExternalIdentity);

impl VerifiedIdentity {
    /// Resolve the exact link against the local identity store.
    pub fn identity(&self) -> &ExternalIdentity {
        &self.0
    }
}

/// The trusted issuer and OAuth client of one browser sign-in provider.
pub struct IdTokenVerifier {
    issuer: String,
    client: String,
    keys: HashMap<String, keys::Key>,
}

#[derive(Deserialize)]
struct Identity {
    // Require scalar strings even when the underlying JWT library permits arrays.
    iss: String,
    aud: String,
    sub: String,
    #[serde(default, deserialize_with = "optional")]
    azp: Option<String>,
    nonce: String,
    iat: u64,
    exp: u64,
    #[serde(default)]
    nbf: u64,
}

impl IdTokenVerifier {
    /// Compile one operator-selected key set before serving requests.
    pub fn new(issuer: String, client: String, jwks: &[u8]) -> Result<Self, KeySetError> {
        ExternalIdentity::validate_issuer(&issuer)?;
        if client.is_empty() || client.trim() != client {
            return Err(KeySetError::Policy);
        }
        let keys = keys::load(jwks, &issuer, &client)?;
        Ok(Self {
            issuer,
            client,
            keys,
        })
    }

    /// Check the provider's code-exchange ID token against the nonce of
    /// the consumed browser attempt. One signature check, linear in token length.
    /// The caller still has to resolve the link and check local permissions.
    pub fn verify(
        &self,
        token: &str,
        expected_nonce: &str,
    ) -> Result<VerifiedIdentity, InvalidIdToken> {
        let claims: Identity = signed::decode(signed::Profile::Identity, token, &self.keys)?;
        self.verify_claims(&claims, expected_nonce, get_current_timestamp())
    }

    /// Enforce the single-client browser profile after signature verification.
    /// The JWT decoder also supports profiles with multiple audiences.
    fn verify_claims(
        &self,
        claims: &Identity,
        expected_nonce: &str,
        now: u64,
    ) -> Result<VerifiedIdentity, InvalidIdToken> {
        let window = Window {
            issued_at: claims.iat,
            not_before: claims.nbf,
            expires: claims.exp,
        };
        if claims.iss != self.issuer
            || claims.aud != self.client
            || claims
                .azp
                .as_ref()
                .is_some_and(|party| *party != self.client)
            || !window.admits(now)
            || expected_nonce.is_empty()
            || !bool::from(claims.nonce.as_bytes().ct_eq(expected_nonce.as_bytes()))
        {
            return Err(InvalidIdToken);
        }
        Ok(VerifiedIdentity(ExternalIdentity::new(
            &self.issuer,
            &claims.sub,
        )?))
    }
}

#[cfg(test)]
mod tests {
    use super::{IdTokenVerifier, Identity};
    use crate::oauth::lifetime::CLOCK_SKEW_SECONDS;

    #[test]
    fn each_identity_constraint_is_independent_and_expiry_is_exclusive() {
        let verifier = IdTokenVerifier {
            issuer: "https://issuer.example".into(),
            client: "studio".into(),
            keys: std::collections::HashMap::new(),
        };
        let claims = || Identity {
            iss: verifier.issuer.clone(),
            aud: verifier.client.clone(),
            azp: Some(verifier.client.clone()),
            nonce: "attempt".into(),
            sub: "member".into(),
            iat: 100,
            exp: 101,
            nbf: 0,
        };
        assert!(verifier.verify_claims(&claims(), "attempt", 100).is_ok());
        assert!(verifier.verify_claims(&claims(), "attempt", 101).is_err());
        let early = 100 - CLOCK_SKEW_SECONDS - 1;
        assert!(verifier.verify_claims(&claims(), "attempt", early).is_err());
        for invalid in [
            Identity {
                iss: "https://another.example".into(),
                ..claims()
            },
            Identity {
                aud: "another".into(),
                ..claims()
            },
        ] {
            assert!(verifier.verify_claims(&invalid, "attempt", 100).is_err());
        }
    }
}
