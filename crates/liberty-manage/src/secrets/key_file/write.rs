//! Writing a key file (`liberty key init`, `liberty key rotate`): a
//! fresh 256-bit key from the operating system's generator, written so that
//! no reader ever sees a partial file and no other user ever can read it.
//!
//! - **Create** opens the path with `O_CREAT | O_EXCL` and mode 0600, so an
//!   existing file (or a planted symlink) is never overwritten.
//! - **Append** reads and checks the current file first (the same trust
//!   rules and parser as [`LocalKeyFile::open`]), writes the old lines and
//!   the new key to a sibling temporary file (exclusive, mode 0600), syncs
//!   it, renames it over the original and syncs the directory: the file
//!   holds either every old key, or every old key and the new one (the
//!   pattern of `rename(2)`-based atomic replacement, as in Git's lock
//!   files). The whole read-modify-rename holds an exclusive lock
//!   (`File::lock`, `flock(2)`) on the sibling `<name>.lock`, so two
//!   rotations at once run one after the other and neither loses the
//!   other's key. The lock file stays: removing it would let a waiting
//!   rotation lock a name a third one creates again. The operating system
//!   releases the lock of a process that dies.
//!
//! Key bytes live only in zeroized buffers and in the file. Human review:
//! secrets.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use liberty_core::KeyId;
use rand::TryRng as _;
use zeroize::Zeroizing;

use super::{LocalKeyFile, read_trusted};
use crate::secrets::error::{KeyError, SealError};
use crate::secrets::key::KEY_LEN;

/// The first line of a key file this crate writes.
const HEADER: &[u8] = b"# Liberty key-encryption keys: `<key id> <base64 key>`, the last is \
primary. Keep this file private and backed up; never commit it.\n";

impl LocalKeyFile {
    /// Creates a key file at `path` with one fresh key, refusing an
    /// existing path ([`KeyError::Exists`]); the keys, and the new key's id.
    pub fn create(path: &Path) -> Result<(Self, KeyId), SealError> {
        let (id, line) = fresh_line()?;
        let mut text = Zeroizing::new(Vec::with_capacity(HEADER.len() + line.len()));
        text.extend_from_slice(HEADER);
        text.extend_from_slice(&line);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode_0600()
            .open(path)
            .map_err(|source| match source.kind() {
                std::io::ErrorKind::AlreadyExists => KeyError::Exists {
                    path: path.to_owned(),
                },
                _ => unwritable(path, source),
            })?;
        write_synced(file, path, &text)?;
        sync_parent(path)?;
        Ok((Self::open(path)?, id))
    }

    /// Appends a fresh key to the key file at `path`, which becomes its
    /// primary; the keys, and the new key's id.
    pub fn append_key(path: &Path) -> Result<(Self, KeyId), SealError> {
        let _locked = lock(path)?;
        let current = read_trusted(path)?;
        // Refuse to rewrite a file that does not parse: its keys would be
        // copied as they are.
        Self::parse(path, &current)?;
        let (id, line) = fresh_line()?;
        let mut text = Zeroizing::new(Vec::with_capacity(current.len() + 1 + line.len()));
        text.extend_from_slice(&current);
        if text.last().is_some_and(|&byte| byte != b'\n') {
            text.push(b'\n');
        }
        text.extend_from_slice(&line);
        let staged = staged_path(path)?;
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode_0600()
            .open(&staged)
            .map_err(|source| unwritable(&staged, source))?;
        let replaced = write_synced(file, &staged, &text).and_then(|()| {
            std::fs::rename(&staged, path).map_err(|source| unwritable(path, source))
        });
        if let Err(error) = replaced {
            // The original is untouched; the staged copy holds keys, so it goes.
            return Err(match std::fs::remove_file(&staged) {
                Ok(()) => error,
                Err(source) => unwritable(&staged, source),
            }
            .into());
        }
        sync_parent(path)?;
        let keys = Self::parse(path, &text)?;
        Ok((keys, id))
    }
}

/// A fresh key's id and its key file line.
fn fresh_line() -> Result<(KeyId, Zeroizing<Vec<u8>>), SealError> {
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    let mut suffix = [0u8; 8];
    for buffer in [&mut key[..], &mut suffix[..]] {
        rand::rngs::SysRng
            .try_fill_bytes(buffer)
            .map_err(SealError::Randomness)?;
    }
    let id = format!("k{}", URL_SAFE_NO_PAD.encode(suffix))
        .parse::<KeyId>()
        .map_err(SealError::InvalidKeyId)?;
    // Sized up front: base64 of 32 bytes is 44 characters, so the string
    // never reallocates and leaves no copy of the key behind.
    let mut encoded = Zeroizing::new(String::with_capacity(44));
    STANDARD.encode_string(*key, &mut encoded);
    let mut line = Zeroizing::new(Vec::with_capacity(id.as_str().len() + 2 + encoded.len()));
    line.extend_from_slice(id.as_str().as_bytes());
    line.push(b' ');
    line.extend_from_slice(encoded.as_bytes());
    line.push(b'\n');
    Ok((id, line))
}

/// A sibling of `path` to stage its replacement in.
fn staged_path(path: &Path) -> Result<PathBuf, SealError> {
    let mut suffix = [0u8; 8];
    rand::rngs::SysRng
        .try_fill_bytes(&mut suffix)
        .map_err(SealError::Randomness)?;
    Ok(sibling(
        path,
        &format!(".{}.tmp", URL_SAFE_NO_PAD.encode(suffix)),
    )?)
}

/// `path`'s file name with `suffix`, in its directory.
fn sibling(path: &Path, suffix: &str) -> Result<PathBuf, KeyError> {
    let mut name = path
        .file_name()
        .ok_or_else(|| KeyError::NotAFile {
            path: path.to_owned(),
        })?
        .to_owned();
    name.push(suffix);
    Ok(path.with_file_name(name))
}

/// Waits for, then holds, the exclusive lock of `path`'s rotations (the
/// sibling `<name>.lock`, created empty and private when missing) until
/// the returned file is dropped.
fn lock(path: &Path) -> Result<File, KeyError> {
    let lock = sibling(path, ".lock")?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode_0600()
        .open(&lock)
        .map_err(|source| unwritable(&lock, source))?;
    file.lock().map_err(|source| unwritable(&lock, source))?;
    Ok(file)
}

/// Writes `text` to `file` and syncs it to disk.
fn write_synced(mut file: File, path: &Path, text: &[u8]) -> Result<(), KeyError> {
    file.write_all(text)
        .and_then(|()| file.sync_all())
        .map_err(|source| unwritable(path, source))
}

/// Syncs the directory of `path`, so a create or rename survives a crash.
fn sync_parent(path: &Path) -> Result<(), KeyError> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|source| unwritable(parent, source))
}

fn unwritable(path: &Path, source: std::io::Error) -> KeyError {
    KeyError::Unwritable {
        path: path.to_owned(),
        source,
    }
}

/// Mode 0600 for a file this module creates.
trait Private {
    fn mode_0600(&mut self) -> &mut Self;
}

impl Private for OpenOptions {
    #[cfg(unix)]
    fn mode_0600(&mut self) -> &mut Self {
        use std::os::unix::fs::OpenOptionsExt as _;
        self.mode(0o600)
    }

    // Without Unix modes the file could not be trusted when read either
    // (`trust::open_trusted`), so the open that follows fails typed.
    #[cfg(not(unix))]
    fn mode_0600(&mut self) -> &mut Self {
        self
    }
}
