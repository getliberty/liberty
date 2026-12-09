//! Ephemeral ES256 issuer for verifier tests and confined local workflows.
//! No product login code calls this adapter.

use super::{KeySetError, OidcConfig, OidcError, OidcProvider};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode, get_current_timestamp};
use oauth2::url::form_urlencoded;
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _},
};
use serde_json::{Value, json};

/// Fresh test-only signing key. Only the public key set crosses the process boundary.
pub struct TestIssuer {
    pub(super) key: EncodingKey,
    pub(super) jwk: Value,
}

impl TestIssuer {
    /// Generate a new test signer with the specified key ID.
    pub fn new(kid: &str) -> Result<Self, KeySetError> {
        let random = SystemRandom::new();
        let alg = &ECDSA_P256_SHA256_FIXED_SIGNING;
        let Ok(der) = EcdsaKeyPair::generate_pkcs8(alg, &random) else {
            return Err(KeySetError::Invalid);
        };
        let Ok(pair) = EcdsaKeyPair::from_pkcs8(alg, der.as_ref(), &random) else {
            return Err(KeySetError::Invalid);
        };
        let (x, y) = pair.public_key().as_ref()[1..].split_at(32);
        let jwk = json!({"alg":Algorithm::ES256,"kid":kid,"kty":"EC","crv":"P-256",
            "use":"sig","x":URL_SAFE_NO_PAD.encode(x),"y":URL_SAFE_NO_PAD.encode(y)});
        Ok(Self {
            key: EncodingKey::from_ec_der(der.as_ref()),
            jwk,
        })
    }

    /// The public key set for the verifier.
    pub fn jwks(&self) -> Vec<u8> {
        json!({"keys":[self.jwk]}).to_string().into_bytes()
    }

    /// Sign a specific profile and caller-supplied claims.
    pub fn sign(&self, typ: &str, claims: &Value) -> Result<String, KeySetError> {
        let mut header = Header::new(Algorithm::ES256);
        header.typ = Some(typ.to_owned());
        header.kid = Some(
            self.jwk["kid"]
                .as_str()
                .ok_or(KeySetError::Invalid)?
                .to_owned(),
        );
        Ok(encode(&header, claims, &self.key)?)
    }

    /// Use the loopback authorization page's nonce as its opaque code.
    /// The token response is signed locally and makes no network requests.
    pub fn studio(
        issuer: &str,
        callback: &str,
        subject: &str,
    ) -> Result<OidcProvider, KeySetError> {
        const CLIENT: &str = "local-studio";
        let signer = Self::new("studio")?;
        let config = OidcConfig {
            issuer,
            client_id: CLIENT,
            client_secret: "client-secret",
            authorization_url: &format!("{issuer}/authorize"),
            token_url: &format!("{issuer}/token"),
            callback_url: callback,
            jwks: &signer.jwks(),
        };
        let (issuer, callback, subject) =
            (issuer.to_owned(), callback.to_owned(), subject.to_owned());
        OidcProvider::new(
            &config,
            &liberty_core::AuthLimits::DEFAULT,
            move |request| {
                let response = authorization_code(request.body(), &callback).and_then(|code| {
                    let now = get_current_timestamp();
                    let claims = json!({
                        "iss": issuer, "aud": CLIENT, "sub": subject,
                        "nonce": code, "iat": now, "exp": now + 300
                    });
                    signer.token_response(&claims)
                });
                std::future::ready(response)
            },
        )
    }

    fn token_response(&self, claims: &Value) -> Result<http::Response<Vec<u8>>, OidcError> {
        let Ok(token) = self.sign("JWT", claims) else {
            return Err(OidcError::Unavailable);
        };
        let body = json!({"access_token":"unused","token_type":"Bearer","id_token":token});
        Ok(http::Response::new(body.to_string().into_bytes()))
    }
}

fn authorization_code(body: &[u8], callback: &str) -> Result<String, OidcError> {
    let mut code = None;
    let mut redirect = None;
    for (field, value) in form_urlencoded::parse(body) {
        let slot = match field.as_ref() {
            "redirect_uri" => &mut redirect,
            "code" => &mut code,
            _ => continue,
        };
        if slot.replace(value).is_some() {
            return Err(OidcError::Denied);
        }
    }
    match (redirect, code) {
        (Some(uri), Some(value)) if uri == callback => Ok(value.into_owned()),
        _ => Err(OidcError::Denied),
    }
}

#[cfg(test)]
mod tests {
    use super::authorization_code;

    #[test]
    fn local_issuer_requires_one_code_and_one_matching_callback() {
        let read = |form: &str| authorization_code(form.as_bytes(), "https://local.example/");
        let good = "redirect_uri=https%3A%2F%2Flocal.example%2F&code=opaque";
        assert_eq!(read(good).unwrap(), "opaque");
        for bad in [
            "code=opaque",
            "redirect_uri=https://elsewhere/&code=opaque",
            "redirect_uri=https://local.example/",
            &format!("{good}&code=second"),
            &format!("{good}&redirect_uri=https://local.example/"),
        ] {
            assert!(read(bad).is_err());
        }
    }
}
