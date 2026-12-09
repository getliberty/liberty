//! Operator-provisioned issuer verification keys. Never follow URLs supplied by a token.

use std::collections::HashMap;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::jwk::{EllipticCurve, KeyOperations, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;

use super::fields::optional;

/// Invalid local OAuth configuration. Underlying parse errors can contain
/// arbitrary key material, so expose only the failure category.
#[derive(Debug, thiserror::Error)]
pub enum KeySetError {
    /// Issuer, audience or scope cannot identify this resource.
    #[error("invalid OAuth issuer, audience or scope")]
    Policy,
    /// Key set cannot be decoded.
    #[error("invalid OAuth public JWKS document")]
    Malformed,
    /// A configured key is incompatible with the resource's verification policy.
    #[error(
        "expected an RS256 or ES256 public verification key with a nonempty kid and explicit alg"
    )]
    Unsupported,
    /// Ambiguous key choice.
    #[error("duplicate OAuth signing key ID")]
    Duplicate,
    /// No keys to verify against.
    #[error("OAuth JWKS contains no signing keys")]
    Empty,
    /// Key material could not be decoded.
    #[error("invalid OAuth verification key")]
    Invalid,
}

pub(super) struct Key {
    pub(super) decoding: DecodingKey,
    pub(super) validation: Validation,
}

#[derive(Deserialize)]
struct Set {
    keys: Vec<PublicKey>,
}

#[derive(Deserialize)]
struct PublicKey {
    kid: String,
    alg: Algorithm,
    #[serde(default, rename = "use", deserialize_with = "optional")]
    usage: Option<PublicKeyUse>,
    #[serde(default, deserialize_with = "optional")]
    key_ops: Option<Vec<KeyOperations>>,
    // Standard certificate metadata conveys no trust here.
    #[serde(default, rename = "x5t")]
    _thumbprint: serde::de::IgnoredAny,
    #[serde(default, rename = "x5t#S256")]
    _thumbprint_sha256: serde::de::IgnoredAny,
    #[serde(default, rename = "x5c")]
    _chain: serde::de::IgnoredAny,
    #[serde(default, rename = "x5u")]
    _certificate_url: serde::de::IgnoredAny,
    #[serde(flatten)]
    material: Material,
}

// An explicit public-only field set rejects private components, which
// jsonwebtoken's generic Jwk decoder silently discards.
#[derive(Deserialize)]
#[serde(tag = "kty", deny_unknown_fields)]
enum Material {
    #[serde(rename = "RSA")]
    Rsa { n: String, e: String },
    #[serde(rename = "EC")]
    Ec {
        crv: EllipticCurve,
        x: String,
        y: String,
    },
}

fn component(value: &str) -> Result<Vec<u8>, KeySetError> {
    URL_SAFE_NO_PAD.decode(value).map_err(KeySetError::from)
}

fn rsa(n: &str, e: &str) -> Result<DecodingKey, KeySetError> {
    let n = component(n)?;
    let e = component(e)?;
    // Minimal unsigned encodings, RFC 7518 minimum modulus and ring's
    // verification limits (8192-bit modulus and 33-bit public exponent).
    if !(256..=1024).contains(&n.len())
        || n[0] == 0
        || (n.len() == 256 && n[0] < 128)
        || n.last().is_none_or(|b| b & 1 == 0)
        || !(1..=5).contains(&e.len())
        || e[0] == 0
        || (e.len() == 5 && e[0] > 1)
        || e == [1]
        || e.last().is_none_or(|b| b & 1 == 0)
    {
        return Err(KeySetError::Invalid);
    }
    Ok(DecodingKey::from_rsa_raw_components(&n, &e))
}

impl PublicKey {
    fn decoding(&self) -> Result<DecodingKey, KeySetError> {
        if self.kid.trim().is_empty()
            || self
                .usage
                .as_ref()
                .is_some_and(|usage| *usage != PublicKeyUse::Signature)
            || self
                .key_ops
                .as_ref()
                .is_some_and(|ops| ops.as_slice() != [KeyOperations::Verify])
        {
            return Err(KeySetError::Unsupported);
        }
        match (&self.material, self.alg) {
            (Material::Rsa { n, e }, Algorithm::RS256) => rsa(n, e),
            (
                Material::Ec {
                    crv: EllipticCurve::P256,
                    x,
                    y,
                },
                Algorithm::ES256,
            ) => {
                // Check each coordinate before the library concatenates them.
                let x_bytes = component(x)?;
                let y_bytes = component(y)?;
                if x_bytes.len() != 32
                    || y_bytes.len() != 32
                    || x_bytes.iter().chain(&y_bytes).all(|b| *b == 0)
                {
                    return Err(KeySetError::Invalid);
                }
                DecodingKey::from_ec_components(x, y).map_err(KeySetError::from)
            }
            _ => Err(KeySetError::Unsupported),
        }
    }
}

pub(super) fn load(
    bytes: &[u8],
    issuer: &str,
    audience: &str,
) -> Result<HashMap<String, Key>, KeySetError> {
    let set: Set = serde_json::from_slice(bytes)?;
    if set.keys.is_empty() {
        return Err(KeySetError::Empty);
    }
    let mut keys = HashMap::with_capacity(set.keys.len());
    for jwk in set.keys {
        let decoding = jwk.decoding()?;
        let mut validation = Validation::new(jwk.alg);
        validation.set_issuer(&[issuer]);
        validation.set_audience(&[audience]);
        validation.set_required_spec_claims(&["iss", "aud", "exp", "sub"]);
        // Exact expiry here; `lifetime` checks nbf and iat with bounded skew.
        validation.leeway = 0;
        validation.validate_nbf = false;
        if keys
            .insert(
                jwk.kid,
                Key {
                    decoding,
                    validation,
                },
            )
            .is_some()
        {
            return Err(KeySetError::Duplicate);
        }
    }
    Ok(keys)
}
