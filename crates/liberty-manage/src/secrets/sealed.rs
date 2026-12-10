//! [`Sealed<T>`]: a secret encrypted for one row, and its byte format.
//!
//! Format version 1, the bytes of a `*_sealed bytea` column (lengths
//! big-endian; the shape of the AWS Encryption SDK's message header, spec
//! `data-format/message-header.md`: version, then the encrypted data key
//! with its provider's key id, then IV and ciphertext):
//!
//! | bytes | field |
//! |---|---|
//! | 1 | version (`1`) |
//! | 1 | key id length `n` (1..=64) |
//! | `n` | key id (ASCII) |
//! | 2 | wrapped data key length `m` |
//! | `m` | wrapped data key (the provider's format) |
//! | 12 | nonce |
//! | rest (≥ 16) | AES-256-GCM ciphertext and tag |
//!
//! What each layer authenticates: `aad`.

use std::fmt;
use std::marker::PhantomData;

use liberty_core::KeyId;

use super::error::SealError;

/// The format version this crate writes and reads.
pub(crate) const VERSION: u8 = 1;
/// AES-GCM nonce length.
pub(crate) const NONCE_LEN: usize = 12;
/// AES-GCM tag length.
pub(crate) const TAG_LEN: usize = 16;

/// A value that can be sealed. Implemented in this crate only (for
/// `webhook::WebhookSecret`), so that no other crate reads a secret's bytes
/// through it.
pub trait Plaintext: private::Bytes {}

pub(crate) mod private {
    use zeroize::Zeroizing;

    /// The bytes of a [`Plaintext`](super::Plaintext), out and back.
    pub trait Bytes: Sized {
        /// The bytes to encrypt.
        fn expose(&self) -> &[u8];

        /// The value from opened bytes; `None` when they are not a valid
        /// `Self`.
        fn from_opened(bytes: Zeroizing<Vec<u8>>) -> Option<Self>;
    }

    /// Opened bytes as UTF-8 text; `None` when they are not UTF-8.
    /// `String::from_utf8` takes the vector without copying and hands it
    /// back on error, where it is wiped with `bytes`.
    pub(crate) fn opened_text(bytes: &mut Zeroizing<Vec<u8>>) -> Option<Zeroizing<String>> {
        match String::from_utf8(std::mem::take(&mut **bytes)) {
            Ok(text) => Some(Zeroizing::new(text)),
            Err(not_utf8) => {
                **bytes = not_utf8.into_bytes();
                None
            }
        }
    }
}

/// A `T` encrypted under a fresh data key, the data key wrapped by a
/// key-encryption key. Holds no secret; still, `Debug` shows only the key
/// id and serde writes `"[redacted]"` (audit rows, logs, tool results).
pub struct Sealed<T> {
    pub(crate) key_id: KeyId,
    pub(crate) wrapped: Vec<u8>,
    /// The key id's length, checked to fit the format when built.
    id_len: u8,
    /// The wrapped key's length, checked to fit the format when built.
    wrapped_len: u16,
    pub(crate) nonce: [u8; NONCE_LEN],
    pub(crate) ciphertext: Vec<u8>,
    plaintext: PhantomData<fn() -> T>,
}

/// What [`Sealed::rewrap`] did.
#[derive(Debug)]
pub enum Rewrap<T> {
    /// The secret is already under the primary key; nothing to store.
    AlreadyPrimary,
    /// The secret with its data key wrapped under the primary key: store it.
    Rewrapped(Sealed<T>),
}

impl<T> Sealed<T> {
    pub(crate) fn new(
        key_id: KeyId,
        wrapped: Vec<u8>,
        nonce: [u8; NONCE_LEN],
        ciphertext: Vec<u8>,
    ) -> Result<Self, SealError> {
        let id_len = u8::try_from(key_id.as_str().len())
            .ok()
            .ok_or(SealError::KeyIdTooLong)?;
        let wrapped_len = u16::try_from(wrapped.len())
            .ok()
            .ok_or(SealError::WrappedKeyTooLong { len: wrapped.len() })?;
        Ok(Self {
            key_id,
            wrapped,
            id_len,
            wrapped_len,
            nonce,
            ciphertext,
            plaintext: PhantomData,
        })
    }

    /// The key-encryption key that wraps this secret's data key (key
    /// retirement and the re-wrap job read it).
    pub fn key_id(&self) -> &KeyId {
        &self.key_id
    }

    /// The format-version-1 bytes (table above).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            4 + usize::from(self.id_len)
                + usize::from(self.wrapped_len)
                + NONCE_LEN
                + self.ciphertext.len(),
        );
        out.push(VERSION);
        out.push(self.id_len);
        out.extend_from_slice(self.key_id.as_str().as_bytes());
        out.extend_from_slice(&self.wrapped_len.to_be_bytes());
        out.extend_from_slice(&self.wrapped);
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.ciphertext);
        out
    }

    /// Reads format-version-1 bytes. O(n); copies the ciphertext once.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SealError> {
        let mut rest = bytes;
        let [version] = *take::<1>(&mut rest)?;
        if version != VERSION {
            return Err(SealError::UnsupportedVersion(version));
        }
        let [id_len] = *take::<1>(&mut rest)?;
        let id = take_slice(&mut rest, usize::from(id_len))?;
        // Key ids are ASCII; a non-ASCII byte becomes a character the id
        // grammar refuses.
        let key_id = id
            .iter()
            .map(|&b| char::from(b))
            .collect::<String>()
            .parse::<KeyId>()
            .map_err(SealError::InvalidKeyId)?;
        let wrapped_len = u16::from_be_bytes(*take::<2>(&mut rest)?);
        let wrapped = take_slice(&mut rest, usize::from(wrapped_len))?.to_vec();
        let nonce = *take::<NONCE_LEN>(&mut rest)?;
        if rest.len() < TAG_LEN {
            return Err(SealError::Truncated);
        }
        Self::new(key_id, wrapped, nonce, rest.to_vec())
    }
}

/// The next `N` bytes of `rest`, advancing it.
fn take<'a, const N: usize>(rest: &mut &'a [u8]) -> Result<&'a [u8; N], SealError> {
    let (head, tail) = rest.split_first_chunk::<N>().ok_or(SealError::Truncated)?;
    *rest = tail;
    Ok(head)
}

/// The next `len` bytes of `rest`, advancing it.
fn take_slice<'a>(rest: &mut &'a [u8], len: usize) -> Result<&'a [u8], SealError> {
    let (head, tail) = rest.split_at_checked(len).ok_or(SealError::Truncated)?;
    *rest = tail;
    Ok(head)
}

impl<T> fmt::Debug for Sealed<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sealed")
            .field("key_id", &self.key_id.as_str())
            .finish_non_exhaustive()
    }
}

impl<T> serde::Serialize for Sealed<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("[redacted]")
    }
}
