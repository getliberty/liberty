//! [`BlobError`]: blob store failures, with "not found" typed and the
//! backend's own error kept behind a typed kind (the adapter's error type
//! never reaches callers); [`BlobConfigError`]: why a blob store URL was
//! refused.

use std::error::Error;

use super::BlobKey;

/// Why a blob store operation failed.
#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    /// No object under this key.
    #[error("no blob under {0:?}")]
    NotFound(BlobKey),
    /// The backend failed; `kind` says how, `source` keeps the cause.
    #[error("blob store failed ({kind:?})")]
    Backend {
        /// What kind of failure, for the caller's decision (retry, 503, 500).
        kind: BackendKind,
        /// The adapter's own error, for logs and `source()` chains.
        #[source]
        source: Box<dyn Error + Send + Sync>,
    },
    /// The body being stored failed to arrive (the client went away, the
    /// connection broke); nothing was stored.
    #[error("the body being stored failed")]
    Body(#[source] std::io::Error),
    /// The body being stored passed its cap of `limit` bytes; nothing was
    /// stored.
    #[error("the body being stored is larger than {limit} bytes")]
    TooLarge {
        /// The cap it passed, in bytes.
        limit: u64,
    },
    /// The body read from the store passed its cap of `limit` bytes.
    #[error("the blob body exceeds its read limit of {limit} bytes")]
    ReadTooLarge {
        /// The cap it passed, in bytes.
        limit: u64,
    },
}

/// The kind of a backend failure, as far as a caller needs to act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// The store could not be reached or timed out: worth a retry.
    Unavailable,
    /// The store refused the credentials or the operation.
    Denied,
    /// The store is misconfigured (bucket missing, bad URL).
    Misconfigured,
    /// Anything else the adapter could not classify.
    Other,
}

/// Why `BlobConfig::from_url`, `S3Credentials::from_env` or
/// `BlobConfig::connect` refused the blob store configuration
/// (`LIBERTY_BLOB_URL`, `LIBERTY_S3_*`). Messages name the field, option
/// or variable, never a credential's value.
#[derive(Debug, thiserror::Error)]
pub enum BlobConfigError {
    /// Not a URL (the blob store URL, or the URL value of `field`).
    #[error("{field} does not parse as a URL")]
    Url {
        /// `LIBERTY_BLOB_URL`, or the option holding a URL.
        field: &'static str,
        /// The parser's error.
        #[source]
        source: url::ParseError,
    },
    /// A scheme other than `s3`, `file` and `memory`.
    #[error("blob store URL scheme `{0}` is not one of s3://, file:///, memory://")]
    UnsupportedScheme(String),
    /// `s3://` without a bucket name.
    #[error("blob store URL s3:// names no bucket (s3://<bucket>?endpoint=…)")]
    S3BucketMissing,
    /// `s3://bucket/<path>`: keys always start at the bucket's root.
    #[error("blob store URL s3://<bucket> takes no path after the bucket")]
    S3PathNotSupported,
    /// `file://` with a host, or a path that is no absolute local path.
    #[error("blob store URL file:// needs an absolute local directory (file:///var/lib/liberty)")]
    FilePathInvalid,
    /// `memory://` with a host or path.
    #[error("blob store URL memory:// takes no host or path")]
    MemoryTakesNoPath,
    /// A query option this scheme does not take: `file://` and `memory://`
    /// take none, `s3://` the documented list.
    #[error("blob store URL option `{option}` is not supported for {scheme}://")]
    UnknownOption {
        /// The option as written.
        option: String,
        /// The URL's scheme.
        scheme: &'static str,
    },
    /// The same query option twice.
    #[error("blob store URL option `{0}` is given twice")]
    DuplicateOption(String),
    /// A boolean option that is neither `true` nor `false`.
    #[error("blob store URL option `{0}` takes `true` or `false`")]
    NotABoolean(String),
    /// A credential as a query option (URLs end up in logs).
    #[error(
        "blob store URL option `{0}` is a credential; set LIBERTY_S3_ACCESS_KEY and LIBERTY_S3_SECRET_KEY instead"
    )]
    CredentialInUrl(String),
    /// `user:password@` in a URL (URLs end up in logs).
    #[error("{field} holds user info (`user:password@`); credentials come from LIBERTY_S3_* only")]
    UserinfoInUrl {
        /// `LIBERTY_BLOB_URL`, `endpoint` or `proxy_url`.
        field: &'static str,
    },
    /// Plain HTTP outside the direct loopback exception.
    #[error("{field} requires HTTPS. Only direct loopback IPs support allow_http=true")]
    HttpNotAllowed {
        /// `endpoint`.
        field: &'static str,
    },
    /// A URL option with a scheme it cannot take (`proxy_url` is `http://`,
    /// `endpoint` is `http://` or `https://`).
    #[error("{field} must be a {expected} URL")]
    WrongScheme {
        /// The option.
        field: &'static str,
        /// What it takes.
        expected: &'static str,
    },
    /// A required credential variable is missing or not UTF-8.
    #[error(
        "{variable} is not set (S3 credentials come from LIBERTY_S3_ACCESS_KEY and LIBERTY_S3_SECRET_KEY)"
    )]
    CredentialsMissing {
        /// The variable.
        variable: &'static str,
        /// Why it could not be read.
        #[source]
        source: std::env::VarError,
    },
    /// The `ca_bundle` file cannot be read or holds no PEM certificate.
    #[error("ca_bundle {path}: no usable PEM certificate")]
    CaBundle {
        /// The file.
        path: std::path::PathBuf,
        /// The reader's or the TLS library's error.
        #[source]
        source: Box<dyn Error + Send + Sync>,
    },
    /// The bucket (or directory) does not exist.
    #[error("blob store bucket `{0}` does not exist")]
    BucketMissing(String),
    /// The store refused the credentials or the listing.
    #[error("blob store bucket `{bucket}` refused access")]
    AccessDenied {
        /// The bucket.
        bucket: String,
        /// The store's answer.
        #[source]
        source: Box<dyn Error + Send + Sync>,
    },
    /// The store could not be reached, or failed, while checking the bucket.
    #[error("blob store bucket `{bucket}` could not be checked")]
    Unreachable {
        /// The bucket.
        bucket: String,
        /// The cause.
        #[source]
        source: Box<dyn Error + Send + Sync>,
    },
    /// The backend refused its configuration (missing directory, an option
    /// value it cannot parse).
    #[error("the blob store backend refused its configuration")]
    Backend(#[source] Box<dyn Error + Send + Sync>),
}
