//! `object_store::Error` → [`BlobError`]: "not found" typed, everything else
//! behind a [`BackendKind`], so the adapter's error type never reaches a
//! caller (only its `source()` chain does, for logs).

use std::error::Error as StdError;

use ::object_store::Error;
use ::object_store::client::{HttpError, HttpErrorKind};

use crate::blob::{BackendKind, BlobConfigError, BlobError, BlobKey};

/// The error of an operation on `key`: a missing object is
/// [`BlobError::NotFound`].
pub(super) fn at(key: &BlobKey, error: Error) -> BlobError {
    match error {
        Error::NotFound { .. } => BlobError::NotFound(key.clone()),
        other => backend(other),
    }
}

/// The error of a write or of an operation on no single key (listing,
/// bulk delete): "not found" there means the bucket is gone.
pub(super) fn backend(error: Error) -> BlobError {
    let kind = kind(&error);
    BlobError::Backend {
        kind,
        source: Box::new(error),
    }
}

fn kind(error: &Error) -> BackendKind {
    match error {
        Error::PermissionDenied { .. } | Error::Unauthenticated { .. } => BackendKind::Denied,
        Error::NotSupported { .. }
        | Error::NotImplemented { .. }
        | Error::UnknownConfigurationKey { .. }
        | Error::InvalidPath { .. }
        | Error::NotFound { .. } => BackendKind::Misconfigured,
        other if transport_failed(other) => BackendKind::Unavailable,
        _ => BackendKind::Other,
    }
}

/// Whether the cause is a connection that failed, timed out or broke (our
/// connector classifies them as [`HttpError`] kinds): worth a retry.
fn transport_failed(error: &Error) -> bool {
    let mut cause: Option<&(dyn StdError + 'static)> = error.source();
    while let Some(current) = cause {
        if let Some(http) = current.downcast_ref::<HttpError>() {
            return matches!(
                http.kind(),
                HttpErrorKind::Connect
                    | HttpErrorKind::Request
                    | HttpErrorKind::Timeout
                    | HttpErrorKind::Interrupted
            );
        }
        cause = current.source();
    }
    false
}

/// Why the startup check of `bucket` failed.
pub(super) fn probe_failed(bucket: &str, error: Error) -> BlobConfigError {
    let bucket = bucket.to_owned();
    match error {
        Error::NotFound { .. } => BlobConfigError::BucketMissing(bucket),
        denied @ (Error::PermissionDenied { .. } | Error::Unauthenticated { .. }) => {
            BlobConfigError::AccessDenied {
                bucket,
                source: Box::new(denied),
            }
        }
        // The filesystem's refusal arrives as an I/O error inside `Generic`.
        refused if io_permission_denied(&refused) => BlobConfigError::AccessDenied {
            bucket,
            source: Box::new(refused),
        },
        other => BlobConfigError::Unreachable {
            bucket,
            source: Box::new(other),
        },
    }
}

/// Whether an I/O "permission denied" is in `error`'s source chain.
fn io_permission_denied(error: &Error) -> bool {
    let mut cause: Option<&(dyn StdError + 'static)> = error.source();
    while let Some(current) = cause {
        if current
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
        {
            return true;
        }
        cause = current.source();
    }
    false
}
