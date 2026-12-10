//! The signature `@sanity/webhook` verifies (MGMT-R §5.1, its 4.0.4
//! `encodeSignatureHeader`): header `sanity-webhook-signature:
//! t=<unix ms>,v1=<sig>`, where `<sig>` is base64url without padding of
//! HMAC-SHA256 keyed with the secret's UTF-8 bytes over
//! `"<unix ms>.<raw body>"` (Stripe's scheme, which Sanity's docs cite).

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http::header::InvalidHeaderValue;
use http::{HeaderName, HeaderValue};
use liberty_groq::DateTime;
use ring::hmac;

use super::super::secret::WebhookSecret;

/// The header that carries the signature.
pub const SIGNATURE_HEADER: HeaderName = HeaderName::from_static("sanity-webhook-signature");

/// Signs one hook's deliveries. The HMAC key is prepared once per hook and
/// reused for every delivery and retry; `Debug` shows only the algorithm.
/// Not `Clone`: its key pads are key-equivalent (see `secret`).
#[derive(Debug)]
pub struct Signer {
    key: hmac::Key,
}

impl Signer {
    /// A signer keyed with `secret`.
    pub fn new(secret: &WebhookSecret) -> Self {
        Self {
            key: hmac::Key::new(hmac::HMAC_SHA256, secret.expose()),
        }
    }

    /// The [`SIGNATURE_HEADER`] value of `body` sent at `timestamp`,
    /// marked sensitive. `O(body)`; the body is not copied.
    ///
    /// # Errors
    /// None in practice: the value is ASCII by construction; `http` checks
    /// it anyway.
    pub fn sign(
        &self,
        timestamp: DateTime,
        body: &[u8],
    ) -> Result<HeaderValue, InvalidHeaderValue> {
        let millis = timestamp.millis().to_string();
        let mut context = hmac::Context::with_key(&self.key);
        context.update(millis.as_bytes());
        context.update(b".");
        context.update(body);
        let signature = URL_SAFE_NO_PAD.encode(context.sign());
        let mut value = HeaderValue::try_from(format!("t={millis},v1={signature}"))?;
        value.set_sensitive(true);
        Ok(value)
    }
}
