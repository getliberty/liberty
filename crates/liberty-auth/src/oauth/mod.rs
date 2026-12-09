//! RFC 9068 access tokens and separate `OpenID Connect` identity tokens. Human review required for issuer, audience and scope validation.
//! - `keys`: validate and compile an operator-supplied key set once at startup.
//! - `tests`: signed local tokens, key rotation and claim boundaries.
//! - `verify`: verify a JWT access token against the configured resource.
//! - `fields`: strict JSON member decoding shared across keys and tokens.
//! - `lifetime`: validity window with bounded issuer clock skew.
//! - `signed`: strict JOSE header, key selection and signature verification.
//! - `issuer`: ephemeral issuer for offline tests only.
//! - `identity`: single-audience browser identity verification.
//! - `browser`: browser exchange and callback binding.

mod browser;
mod fields;
mod identity;
#[cfg(feature = "testing")]
mod issuer;
#[cfg(feature = "testing")]
pub use issuer::TestIssuer;
mod keys;
mod lifetime;
mod signed;
#[cfg(test)]
mod tests;
mod verify;

pub use browser::{OidcConfig, OidcError, OidcLogin, OidcProvider, OidcStart};
pub use identity::{IdTokenVerifier, InvalidIdToken, VerifiedIdentity};
pub use keys::KeySetError;
pub use verify::{AccessTokenVerifier, TokenDenied, VerifiedAccess};
