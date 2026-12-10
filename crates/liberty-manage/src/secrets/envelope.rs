//! Seal, open and rewrap: envelope encryption with AES-256-GCM.
//!
//! **Nonces.** Every seal draws a fresh random 256-bit data key and uses it
//! for exactly one encryption, so a (key, nonce) pair can never repeat under
//! a data key, whatever the nonce. The 96-bit nonce is still random, never
//! fixed, so the format stays safe if a key were ever reused by mistake. A
//! key-encryption key (KEK) wraps many data keys, each under its own random
//! 96-bit nonce: NIST SP 800-38D §8.3 bounds random-nonce use to 2^32
//! encryptions per key (collision probability below 2^-32). A KEK wraps one
//! data key per stored secret and per re-wrap, orders of magnitude fewer;
//! a rewrap of a secret already under the primary does nothing; and
//! `liberty key rotate` starts a new KEK. Keys and nonces come from the
//! operating system's generator on every call, so a forked process cannot
//! repeat them (a user-space generator would be copied by `fork`).
//!
//! Re-wrapping decrypts only the data key and wraps it under the primary
//! KEK; the data ciphertext and its nonce stay as they are.

use aes_gcm::aead::{Aead as _, Payload};
use aes_gcm::{Aes256Gcm, KeyInit as _, Nonce};
use rand::TryRng as _;
use zeroize::Zeroizing;

use super::aad::Aad;
use super::error::SealError;
use super::key::{DataKey, KeyProvider};
use super::sealed::{NONCE_LEN, Plaintext, Rewrap, Sealed};

impl<T: Plaintext> Sealed<T> {
    /// Seals `value` for the row `aad` under a fresh data key wrapped by
    /// `keys`' primary KEK.
    pub fn seal(keys: &dyn KeyProvider, value: &T, aad: &Aad) -> Result<Self, SealError> {
        let data_key = DataKey::generate()?;
        let cipher = Aes256Gcm::new(data_key.expose_secret().into());
        let (nonce, ciphertext) = encrypt(&cipher, &aad.for_data(), value.expose())?;
        let key_id = keys.primary().clone();
        let wrapped = keys.wrap(&data_key, &aad.for_key(&key_id))?;
        Self::new(key_id, wrapped, nonce, ciphertext)
    }

    /// Opens the secret of the row `aad`.
    pub fn open(&self, keys: &dyn KeyProvider, aad: &Aad) -> Result<T, SealError> {
        let data_key = keys.unwrap(&self.key_id, &self.wrapped, &aad.for_key(&self.key_id))?;
        let cipher = Aes256Gcm::new(data_key.expose_secret().into());
        let plaintext = decrypt(&cipher, &self.nonce, &aad.for_data(), &self.ciphertext)?;
        T::from_opened(plaintext).ok_or(SealError::InvalidPlaintext {
            type_name: std::any::type_name::<T>(),
        })
    }

    /// The secret with its data key wrapped by `keys`' primary KEK, or
    /// [`Rewrap::AlreadyPrimary`] when it already is.
    pub fn rewrap(&self, keys: &dyn KeyProvider, aad: &Aad) -> Result<Rewrap<T>, SealError> {
        let primary = keys.primary();
        if self.key_id == *primary {
            return Ok(Rewrap::AlreadyPrimary);
        }
        let data_key = keys.unwrap(&self.key_id, &self.wrapped, &aad.for_key(&self.key_id))?;
        let wrapped = keys.wrap(&data_key, &aad.for_key(primary))?;
        let sealed = Self::new(
            primary.clone(),
            wrapped,
            self.nonce,
            self.ciphertext.clone(),
        )?;
        Ok(Rewrap::Rewrapped(sealed))
    }
}

/// Encrypts `plaintext` under a fresh random nonce: the nonce, then the
/// ciphertext with its tag.
pub(crate) fn encrypt(
    cipher: &Aes256Gcm,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<([u8; NONCE_LEN], Vec<u8>), SealError> {
    let mut nonce = [0; NONCE_LEN];
    rand::rngs::SysRng
        .try_fill_bytes(&mut nonce)
        .map_err(SealError::Randomness)?;
    let payload = Payload {
        msg: plaintext,
        aad,
    };
    let ciphertext = cipher
        .encrypt(&Nonce::from(nonce), payload)
        .map_err(|aes_gcm::Error| SealError::TooLong)?;
    Ok((nonce, ciphertext))
}

/// Decrypts and authenticates; the plaintext is wiped when dropped.
pub(crate) fn decrypt(
    cipher: &Aes256Gcm,
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, SealError> {
    let payload = Payload {
        msg: ciphertext,
        aad,
    };
    cipher
        .decrypt(&Nonce::from(*nonce), payload)
        .map(Zeroizing::new)
        .map_err(|aes_gcm::Error| SealError::Tampered)
}
