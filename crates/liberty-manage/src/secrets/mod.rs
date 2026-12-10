//! Secrets at rest: envelope encryption of the secrets Liberty must read
//! back (webhook signing secrets, custom webhook header values).
//!
//! - `sealed`: [`Sealed<T>`], its versioned byte format (the `bytea`
//!   column), [`Plaintext`] (the sealable types) and [`Rewrap`].
//! - `aad`: [`Aad`], the row a ciphertext belongs to, and what each layer
//!   authenticates.
//! - `envelope`: seal, open and rewrap: one fresh AES-256-GCM data key per
//!   seal, wrapped by a key-encryption key.
//! - `key`: the [`KeyProvider`] port (wrap and unwrap a [`DataKey`]).
//! - `key_file`: [`LocalKeyFile`], the adapter over a file of
//!   key-encryption keys; `trust`: which secret files it trusts
//!   ([`open_trusted`], [`Untrusted`]; the server's Sanity CLI token file
//!   too). A KMS adapter
//!   (AWS KMS, Vault Transit) is the port's planned second implementation.
//! - `error`: [`SealError`], [`KeyError`], [`KeyFileProblem`].
//!
//! Decision `2026-12-04-secrets-envelope` holds the format, the nonce
//! argument and the choice of `aes-gcm`. **Security (human review).**

mod aad;
mod envelope;
mod error;
mod key;
mod key_file;
mod sealed;
mod trust;

pub use aad::Aad;
pub use error::{KeyError, KeyFileProblem, SealError};
pub use key::{DataKey, KeyProvider};
pub use key_file::LocalKeyFile;
pub(crate) use sealed::private::{Bytes as PlaintextBytes, opened_text};
pub use sealed::{Plaintext, Rewrap, Sealed};
pub use trust::{Untrusted, open_trusted};
