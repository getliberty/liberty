//! A hook's signing secret.
//!
//! **Sealing (human review):** the store keeps the secret sealed
//! (`secret_sealed`, a [`Sealed<WebhookSecret>`](crate::secrets::Sealed)),
//! which reads it through the crate-only
//! [`Plaintext`](crate::secrets::Plaintext) bytes. The clear text is wiped
//! on drop. A [`Signer`](super::Signer)'s `ring::hmac::Key` holds the HMAC
//! inner and outer pads, which are key-equivalent, and `ring` does not
//! zeroize them: a signer lives as long as its hook's delivery state and no
//! longer.

use std::fmt;

use zeroize::Zeroizing;

use crate::secrets::{Plaintext, PlaintextBytes, opened_text};

/// A hook's signing secret: not empty. `Debug` hides it, it does not
/// serialize, it is not `Clone` and it is wiped on drop; only
/// [`Signer`](super::Signer) and sealing read it.
pub struct WebhookSecret(Zeroizing<String>);

/// Why a secret is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    /// The empty string (unverified: settle with fixture
    /// `mgmt-hook-empty-secret`).
    #[error("webhook secret must not be empty; send null for an unsigned hook")]
    Empty,
}

impl WebhookSecret {
    /// The secret, refused when empty.
    pub fn new(secret: String) -> Result<Self, SecretError> {
        if secret.is_empty() {
            Err(SecretError::Empty)
        } else {
            Ok(Self(Zeroizing::new(secret)))
        }
    }

    /// The secret's bytes: the HMAC key `@sanity/webhook` uses (UTF-8).
    pub(crate) fn expose(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl Plaintext for WebhookSecret {}

impl PlaintextBytes for WebhookSecret {
    fn expose(&self) -> &[u8] {
        WebhookSecret::expose(self)
    }

    /// The opened bytes as UTF-8 text ([`opened_text`]), not empty.
    fn from_opened(mut bytes: Zeroizing<Vec<u8>>) -> Option<Self> {
        let text = opened_text(&mut bytes)?;
        (!text.is_empty()).then(|| Self(text))
    }
}

impl fmt::Debug for WebhookSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        liberty_core::fmt_redacted("WebhookSecret", f)
    }
}
