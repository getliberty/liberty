//! [`LocalKeyFile`]: key-encryption keys (KEKs) from a file on the server
//! host (`LIBERTY_KEY_FILE`, written by `liberty key init`).
//!
//! File format, one key per line; blank lines and `#` comments are skipped:
//!
//! ```text
//! <key id> <standard base64 of 32 random bytes>
//! ```
//!
//! The last key is the primary: it wraps every new data key, and
//! `liberty key rotate` appends one (`write`). The others still unwrap.
//! Which files are trusted: `trust`.
//!
//! A wrapped data key is `nonce (12) ‖ AES-256-GCM(KEK, data key) ‖ tag
//! (16)`, 60 bytes (the AWS Encryption SDK's raw AES keyring, spec
//! `framework/raw-aes-keyring.md`: AES-GCM, random IV, the context as AAD).
//!
//! **Key memory.** The file is read into one pre-sized, zeroized buffer and
//! each key is decoded into a zeroized stack buffer. Each KEK is expanded
//! once into an `Aes256Gcm` (which wipes its key schedule on drop), stored
//! in one boxed slice sized before the first key is parsed: no vector
//! growth or removal ever leaves a copy in freed memory. Stack temporaries
//! of the compiler's moves are wiped on a best-effort basis only (as in
//! every Rust zeroize user).

use std::fmt;
use std::io::Read as _;
use std::path::Path;

use aes_gcm::{Aes256Gcm, KeyInit as _};
use base64::DecodeSliceError;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use liberty_core::KeyId;
use zeroize::{ZeroizeOnDrop, Zeroizing};

use super::envelope::{decrypt, encrypt};
use super::error::{KeyError, KeyFileProblem, SealError};
use super::key::{DataKey, KEY_LEN, KeyProvider};
use super::sealed::NONCE_LEN;
use super::trust::open_key_file;

mod write;

/// The longest key file read: about 700 keys.
const MAX_LEN: usize = 64 * 1024;

/// The KEKs of a key file. `Debug` shows key ids only.
#[derive(ZeroizeOnDrop)]
pub struct LocalKeyFile {
    /// The last key of the file.
    #[zeroize(skip)]
    primary: KeyId,
    /// Every key id, in file order; `ciphers[i]` is the key of `ids[i]`.
    /// Lookup is a linear scan: a key file holds a handful of keys.
    #[zeroize(skip)]
    ids: Vec<KeyId>,
    ciphers: Box<[Aes256Gcm]>,
}

impl LocalKeyFile {
    /// Reads and checks the key file at `path`.
    pub fn open(path: &Path) -> Result<Self, KeyError> {
        Self::parse(path, &read_trusted(path)?)
    }

    pub(super) fn parse(path: &Path, text: &[u8]) -> Result<Self, KeyError> {
        let key_lines = || {
            text.split(|&b| b == b'\n')
                .map(<[u8]>::trim_ascii)
                .enumerate()
                .filter(|(_, line)| !line.is_empty() && !line.starts_with(b"#"))
        };
        let count = key_lines().count();
        let mut ids: Vec<KeyId> = Vec::with_capacity(count);
        let mut ciphers = Vec::with_capacity(count);
        for (index, line) in key_lines() {
            let malformed = |problem| KeyError::Malformed {
                path: path.to_owned(),
                line: index + 1,
                problem,
            };
            let id = parse_line(line, &mut ciphers).map_err(malformed)?;
            if ids.contains(&id) {
                return Err(malformed(KeyFileProblem::DuplicateId(id)));
            }
            ids.push(id);
        }
        let primary = ids.last().cloned().ok_or_else(|| KeyError::Empty {
            path: path.to_owned(),
        })?;
        Ok(Self {
            primary,
            ids,
            // `ciphers` is full to its capacity: no reallocation.
            ciphers: ciphers.into_boxed_slice(),
        })
    }

    fn cipher(&self, id: &KeyId) -> Result<&Aes256Gcm, KeyError> {
        self.ids
            .iter()
            .position(|known| known == id)
            .and_then(|at| self.ciphers.get(at))
            .ok_or_else(|| KeyError::UnknownKey(id.clone()))
    }
}

/// The text of the trusted key file at `path`, in a zeroized buffer.
pub(super) fn read_trusted(path: &Path) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    let file = open_key_file(path)?;
    let mut text = Zeroizing::new(Vec::with_capacity(MAX_LEN + 1));
    file.take(MAX_LEN as u64 + 1)
        .read_to_end(&mut text)
        .map_err(|source| KeyError::Unreadable {
            path: path.to_owned(),
            source,
        })?;
    if text.len() > MAX_LEN {
        return Err(KeyError::TooLarge {
            path: path.to_owned(),
        });
    }
    Ok(text)
}

/// One `<key id> <base64 key>` line: pushes its key's cipher and returns its
/// id. Errors never quote the line.
fn parse_line(line: &[u8], ciphers: &mut Vec<Aes256Gcm>) -> Result<KeyId, KeyFileProblem> {
    let line = std::str::from_utf8(line).map_err(|error| KeyFileProblem::NotText {
        at: error.valid_up_to(),
    })?;
    let mut fields = line.split_ascii_whitespace();
    let id = fields.next().ok_or(KeyFileProblem::NoKey)?;
    // The id's own error would quote the character it refuses, which is a
    // key character when the key was written first.
    let id = id.parse::<KeyId>().ok().ok_or(KeyFileProblem::BadKeyId)?;
    let encoded = fields.next().ok_or(KeyFileProblem::NoKey)?;
    if fields.next().is_some() {
        return Err(KeyFileProblem::TrailingText);
    }
    let mut decoded = Zeroizing::new([0u8; KEY_LEN + 16]);
    let written = match STANDARD.decode_slice(encoded, &mut *decoded) {
        Ok(written) => written,
        Err(DecodeSliceError::OutputSliceTooSmall) => return Err(KeyFileProblem::KeyTooLong),
        // Dropped on purpose: it quotes the offending byte of the key.
        Err(DecodeSliceError::DecodeError(_quotes_the_key)) => {
            return Err(KeyFileProblem::NotBase64);
        }
    };
    let key = decoded
        .first_chunk::<KEY_LEN>()
        .filter(|_| written == KEY_LEN)
        .ok_or(KeyFileProblem::WrongLength(written))?;
    ciphers.push(Aes256Gcm::new(key.into()));
    Ok(id)
}

impl KeyProvider for LocalKeyFile {
    fn primary(&self) -> &KeyId {
        &self.primary
    }

    fn holds(&self, key_id: &KeyId) -> bool {
        self.ids.contains(key_id)
    }

    fn wrap(&self, key: &DataKey, aad: &[u8]) -> Result<Vec<u8>, SealError> {
        let cipher = self.cipher(&self.primary)?;
        let (nonce, ciphertext) = encrypt(cipher, aad, key.expose_secret())?;
        let mut bytes = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        bytes.extend_from_slice(&nonce);
        bytes.extend_from_slice(&ciphertext);
        Ok(bytes)
    }

    fn unwrap(&self, key_id: &KeyId, wrapped: &[u8], aad: &[u8]) -> Result<DataKey, SealError> {
        let cipher = self.cipher(key_id)?;
        let (nonce, ciphertext) = wrapped
            .split_first_chunk::<NONCE_LEN>()
            .ok_or(SealError::Tampered)?;
        let opened = decrypt(cipher, nonce, aad, ciphertext)?;
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        if opened.len() != KEY_LEN {
            return Err(SealError::Tampered);
        }
        key.copy_from_slice(&opened);
        Ok(DataKey::from_secret(&key))
    }
}

impl fmt::Debug for LocalKeyFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ids: Vec<&str> = self.ids.iter().map(KeyId::as_str).collect();
        f.debug_struct("LocalKeyFile")
            .field("key_ids", &ids)
            .finish_non_exhaustive()
    }
}
