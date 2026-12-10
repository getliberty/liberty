//! The key-encryption port: a [`KeyProvider`] wraps and unwraps the data key
//! of one sealed secret and never hands out a key-encryption key (KEK).
//!
//! Wrap and unwrap, not "get the KEK", so that a KMS adapter fits: AWS KMS
//! and Vault Transit never export their keys. Prior art: the AWS Encryption
//! SDK keyring (`OnEncrypt`/`OnDecrypt`, spec `framework/keyring-interface.md`)
//! and age's `Recipient::wrap_file_key`/`Identity::unwrap_stanza`
//! (str4d/rage, `age/src/lib.rs`). The port is open to other crates
//! ([`DataKey::from_secret`], [`DataKey::expose_secret`]) so that a KMS
//! adapter can live in its own crate, with its network client, instead of
//! in this one.

use liberty_core::KeyId;
use rand::TryRng as _;
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::error::SealError;

/// AES-256 key length in bytes: data keys and key-encryption keys.
pub(crate) const KEY_LEN: usize = 32;

/// One secret's data key: 256 random bits, used for exactly one
/// encryption. Wiped on drop; no `Debug`, `Clone` or serde.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct DataKey([u8; KEY_LEN]);

impl DataKey {
    /// A fresh key from the operating system's generator (one `getrandom`
    /// call; no user-space state that a `fork` could duplicate).
    pub(crate) fn generate() -> Result<Self, SealError> {
        let mut key = Self([0; KEY_LEN]);
        rand::rngs::SysRng
            .try_fill_bytes(&mut key.0)
            .map_err(SealError::Randomness)?;
        Ok(key)
    }

    /// A data key a [`KeyProvider`] unwrapped.
    pub fn from_secret(bytes: &[u8; KEY_LEN]) -> Self {
        Self(*bytes)
    }

    /// The key's bytes, for a [`KeyProvider`] to wrap. Never log them.
    pub fn expose_secret(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

/// Where key-encryption keys live: [`LocalKeyFile`](super::LocalKeyFile)
/// now, a KMS adapter later (plan `2026-12-04-mgmt-plane`, "Secrets at
/// rest"; the one trait here with a single implementation, because the plan
/// names the second).
pub trait KeyProvider: Send + Sync {
    /// The key that [`wrap`](Self::wrap) uses.
    fn primary(&self) -> &KeyId;

    /// Whether [`unwrap`](Self::unwrap) can use the key `key_id` (a
    /// rotation refuses to leave a registered key this provider lacks).
    fn holds(&self, key_id: &KeyId) -> bool;

    /// Wraps `key` under [`primary`](Self::primary), authenticating `aad`.
    /// The bytes are the provider's own format.
    fn wrap(&self, key: &DataKey, aad: &[u8]) -> Result<Vec<u8>, SealError>;

    /// Unwraps `wrapped` with the key `key_id`. A wrapped key that fails
    /// authentication (altered, or under another `aad`) is
    /// [`SealError::Tampered`].
    fn unwrap(&self, key_id: &KeyId, wrapped: &[u8], aad: &[u8]) -> Result<DataKey, SealError>;
}
