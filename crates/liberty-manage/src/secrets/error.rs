//! The errors of sealing and of key-encryption keys. None carries key
//! material or plaintext.

use std::path::PathBuf;

use liberty_core::{KeyId, SegmentIdError};

use super::sealed::VERSION;

/// Why a secret cannot be sealed, read, opened or rewrapped.
#[derive(Debug, thiserror::Error)]
pub enum SealError {
    /// The key-encryption key is unavailable.
    #[error(transparent)]
    Key(#[from] KeyError),
    /// Authentication failed: the bytes were altered, or they belong to
    /// another row or key id.
    #[error("sealed secret failed authentication: altered, or read for another row")]
    Tampered,
    /// The bytes end before the format does.
    #[error("sealed secret is truncated")]
    Truncated,
    /// A format version this build does not read.
    #[error("sealed secret has format version {0}; this build reads version {VERSION}")]
    UnsupportedVersion(u8),
    /// The key id field is not a key id.
    #[error("sealed secret has an invalid key id: {0}")]
    InvalidKeyId(SegmentIdError),
    /// The key id is longer than the format's 1-byte length (a `KeyId` is
    /// at most 64 bytes, so this needs a change to the id grammar).
    #[error("key id is longer than a sealed secret holds")]
    KeyIdTooLong,
    /// A provider's wrapped key is longer than the format's 2-byte length.
    #[error("wrapped data key of {len} bytes is longer than a sealed secret holds")]
    WrappedKeyTooLong {
        /// Its length.
        len: usize,
    },
    /// The secret is longer than AES-GCM encrypts (2^36 bytes).
    #[error("secret is too long to seal")]
    TooLong,
    /// The operating system's random number generator failed.
    #[error("the system random number generator failed: {0}")]
    Randomness(rand::rngs::SysError),
    /// The opened bytes are not a valid value of the sealed type.
    #[error("opened secret is not a valid {type_name}")]
    InvalidPlaintext {
        /// The sealed type.
        type_name: &'static str,
    },
}

/// Why a key-encryption key is unavailable.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    /// The key file does not exist.
    #[error(
        "no key file at {path}: run `liberty key init` on the server host",
        path = path.display()
    )]
    Missing {
        /// The configured path.
        path: PathBuf,
    },
    /// The key file cannot be read.
    #[error("cannot read key file {path}: {source}", path = path.display())]
    Unreadable {
        /// The configured path.
        path: PathBuf,
        /// The I/O failure.
        source: std::io::Error,
    },
    /// The path is not a regular file (a directory, FIFO, socket or device).
    #[error("key file {path} is not a regular file", path = path.display())]
    NotAFile {
        /// The configured path.
        path: PathBuf,
    },
    /// The file is longer than any key file.
    #[error("key file {path} is over 64 KiB; it is not a key file", path = path.display())]
    TooLarge {
        /// The configured path.
        path: PathBuf,
    },
    /// Someone other than the server's user or root owns the key file.
    #[error(
        "key file {path} is owned by uid {owner}; it must be owned by the server's user \
         (uid {expected}) or root: run `chown {expected} {path}`",
        path = path.display()
    )]
    WrongOwner {
        /// The configured path.
        path: PathBuf,
        /// The file's owner.
        owner: u32,
        /// The server's effective uid.
        expected: u32,
    },
    /// Group or others may access the key file.
    #[error(
        "key file {path} has mode {mode:04o}; only its owner may access it: run \
         `chmod 600 {path}` (a mounted secret: set its mode to 0400)",
        path = path.display()
    )]
    Exposed {
        /// The configured path.
        path: PathBuf,
        /// Its permission bits.
        mode: u32,
    },
    /// The platform has no Unix owner and permission bits to check.
    #[error(
        "key file {path}: its owner and permissions cannot be checked on this platform",
        path = path.display()
    )]
    Uncheckable {
        /// The configured path.
        path: PathBuf,
    },
    /// A line of the key file is not `<key id> <base64 of 32 bytes>`.
    #[error("key file {path}, line {line}: {problem}", path = path.display())]
    Malformed {
        /// The configured path.
        path: PathBuf,
        /// The 1-based line number.
        line: usize,
        /// What is wrong with it.
        problem: KeyFileProblem,
    },
    /// `liberty key init` found a file at the path: it never overwrites
    /// one.
    #[error(
        "key file {path} exists already and was left unchanged: add a key with `liberty key rotate`",
        path = path.display()
    )]
    Exists {
        /// The configured path.
        path: PathBuf,
    },
    /// Writing the key file (or its staged copy, or syncing its directory)
    /// failed; the original file is unchanged.
    #[error(
        "cannot write key file {path}: {source} (a read-only mount: write the key file on a writable host and mount the result)",
        path = path.display()
    )]
    Unwritable {
        /// The path written.
        path: PathBuf,
        /// The I/O failure.
        source: std::io::Error,
    },
    /// The key file has no key line.
    #[error("key file {path} holds no key: run `liberty key init`", path = path.display())]
    Empty {
        /// The configured path.
        path: PathBuf,
    },
    /// No key-encryption key has this id: it was retired, or the key file
    /// is not the one the secret was sealed with.
    #[error("key {0} is not in the key file; restore it from backup or set the secret again")]
    UnknownKey(KeyId),
}

/// What is wrong with one key file line. Never quotes the line: a key
/// written where the id belongs would otherwise be echoed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyFileProblem {
    /// The line is not UTF-8 text.
    #[error("not UTF-8 text after byte {at}")]
    NotText {
        /// The length of the line's valid prefix.
        at: usize,
    },
    /// The first field is not a key id.
    #[error("the key id must be 1 to 64 letters, digits, `_` or `-`, followed by the key")]
    BadKeyId,
    /// A key id without a key.
    #[error("no key after the key id")]
    NoKey,
    /// More than a key id and a key.
    #[error("text after the key")]
    TrailingText,
    /// The key is not standard base64.
    #[error("the key is not base64")]
    NotBase64,
    /// The key decodes to more than 48 bytes.
    #[error("the key is longer than 32 bytes")]
    KeyTooLong,
    /// The key does not decode to 32 bytes.
    #[error("the key is {0} bytes; a key-encryption key is 32 bytes")]
    WrongLength(usize),
    /// An earlier line has the same key id.
    #[error("key id {0} appears twice")]
    DuplicateId(KeyId),
}
