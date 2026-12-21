//! Configuration, redacted credential carrier, run report, and safe error
//! categories for the live continuous shadow mirror daemon.

use std::fmt;
use std::time::Duration;

use liberty_assets::{AssetError, BackendKind, BlobError, CatalogError, MirrorBlobError};
use liberty_core::{DatasetName, Limits};
use liberty_store::{MirrorStatus, StoreError};
use zeroize::Zeroizing;

/// Environment variable carrying the optional bearer token for the source API.
pub(crate) const SOURCE_TOKEN_ENV: &str = "LIBERTY_MIRROR_SOURCE_TOKEN";

/// Default Content Lake API version pinned for mirror requests.
pub(crate) const DEFAULT_API_VERSION: &str = "v2025-02-19";

/// Redacted, zeroized bearer token for authenticating against `--source-url`.
#[derive(Clone)]
pub(crate) struct SourceToken(Zeroizing<String>);

impl SourceToken {
    pub(crate) fn new(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(Self(Zeroizing::new(trimmed.to_owned())))
        }
    }

    pub(crate) fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for SourceToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// Whether the mirror runs indefinitely or exits cleanly once idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MirrorRunMode {
    /// Stay connected indefinitely with exponential backoff auto-reconnect.
    Continuous,
    /// Sync baseline / catch up until the stream stays idle for `idle_drain`, then pause.
    Once { idle_drain: Duration },
}

/// Whether mirrored asset documents trigger verified binary downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssetSyncMode {
    /// Download from allowed origins, verify SHA-1/size, and store in `BlobStore`.
    VerifyAndStore,
    /// Sync documents only (`--skip-assets`).
    Skip,
}

/// Configuration for one live mirror run (indefinite continuous or `--once`).
#[derive(Debug, Clone)]
pub(crate) struct MirrorConfig {
    pub(crate) source_url: String,
    pub(crate) source_cdn_url: Option<String>,
    pub(crate) source_dataset: DatasetName,
    pub(crate) api_version: String,
    pub(crate) token: Option<SourceToken>,
    pub(crate) allow_loopback: bool,
    pub(crate) rebaseline: bool,
    pub(crate) asset_sync: AssetSyncMode,
    pub(crate) run_mode: MirrorRunMode,
    pub(crate) limits: Box<Limits>,
    pub(crate) connect_timeout: Duration,
    pub(crate) idle_timeout: Duration,
}

impl MirrorConfig {
    pub(crate) const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
    pub(crate) const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
    pub(crate) const DEFAULT_ONCE_IDLE_DRAIN: Duration = Duration::from_millis(500);
}

/// Summary returned when `run_mirror` exits cleanly (`--once` or graceful shutdown).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MirrorRunReport {
    pub(crate) state: MirrorStatus,
    pub(crate) documents_synced: i64,
    pub(crate) transactions_synced: i64,
    pub(crate) assets_synced: i64,
    pub(crate) last_transaction_id: Option<String>,
}

/// Safe, redacted mirror failure categories. Never carry bearer tokens or raw
/// document bodies into error text or `public.mirror_state.last_error`.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MirrorError {
    #[error("invalid source URL: {0}")]
    InvalidUrl(&'static str),
    #[error("source URL refused by network policy: {0}")]
    NetworkRefused(&'static str),
    #[error("HTTP redirect refused (redirects are disabled for mirror requests)")]
    RedirectRefused,
    #[error("source returned unexpected HTTP status {0}")]
    HttpStatus(u16),
    #[error("source request timed out")]
    Timeout,
    #[error("source transport error: {0}")]
    Transport(String),
    #[error("source stream protocol error: {0}")]
    Protocol(&'static str),
    #[error("stream resume refused by source ({0}); rebaseline required")]
    ResumeRefused(&'static str),
    #[error("mirror cannot start in current state: {0}")]
    StateRefused(&'static str),
    #[error("mirror revision gap detected; rebaseline required")]
    RevisionGap,
    #[error("asset URL origin is not allowed (SSRF protection)")]
    AssetOriginRefused,
    #[error("asset verification failed: {0}")]
    AssetVerification(&'static str),
    #[error("asset storage error: {0}")]
    AssetStorage(String),
    #[error("asset storage is unavailable: {0}")]
    AssetStorageUnavailable(String),
    #[error(
        "the mirror kept failing for a reason that may pass and is paused; `liberty shadow status` \
         shows the last error, and the next run continues where this one stopped"
    )]
    GaveUp,
    #[error("mirror store error: {0}")]
    Store(#[from] StoreError),
}

impl MirrorError {
    /// Short, redacted category persisted in `public.mirror_state.last_error`.
    pub(crate) fn safe_category(&self) -> &'static str {
        match self {
            Self::InvalidUrl(_) => "invalid_url",
            Self::NetworkRefused(_) => "network_refused",
            Self::RedirectRefused => "redirect_refused",
            Self::HttpStatus(_) => "source_http_error",
            Self::Timeout => "source_timeout",
            Self::Transport(_) => "source_transport_error",
            Self::Protocol(_) => "stream_protocol_error",
            Self::ResumeRefused(_) => "resume_refused_rebaseline_required",
            Self::StateRefused(_) => "invalid_mirror_state",
            Self::RevisionGap => "revision_gap_rebaseline_required",
            Self::AssetOriginRefused => "asset_origin_refused",
            Self::AssetVerification(_) => "asset_verification_failed",
            Self::AssetStorage(_) | Self::AssetStorageUnavailable(_) => "asset_storage_error",
            Self::GaveUp => "source_unavailable",
            Self::Store(_) => "store_error",
        }
    }

    /// Whether a failure is transient (eligible for exponential backoff reconnect)
    /// rather than a hard protocol/security/continuity refusal.
    pub(crate) fn is_transient(&self) -> bool {
        match self {
            Self::Timeout
            | Self::Transport(_)
            | Self::HttpStatus(408 | 429 | 500..=599)
            | Self::AssetStorageUnavailable(_) => true,
            Self::Store(error) => store_may_recover(error),
            _ => false,
        }
    }

    /// The source took the connection and closed it without a first event
    /// (it is restarting): nothing was said about the cursor.
    pub(crate) fn closed_before_handshake() -> Self {
        Self::Transport("the stream closed before its handshake".to_owned())
    }
}

/// Whether the same transaction may succeed later: the database is away or
/// full, or it ended this one for another's sake (a serialization failure
/// or deadlock, class 40, or a lock not available).
fn store_may_recover(error: &StoreError) -> bool {
    match error {
        StoreError::Overloaded(_) | StoreError::TimedOut(_) | StoreError::Unavailable(_) => true,
        StoreError::Database(_) => {
            let code = error.error_type().to_string();
            code.starts_with("40") || code == "55P03"
        }
        _ => false,
    }
}

impl From<AssetError> for MirrorError {
    fn from(error: AssetError) -> Self {
        let unavailable = match &error {
            AssetError::Busy
            | AssetError::Blob(BlobError::Backend {
                kind: BackendKind::Unavailable,
                ..
            }) => true,
            AssetError::Catalog(CatalogError::Store(error)) => store_may_recover(error),
            _ => false,
        };
        if unavailable {
            Self::AssetStorageUnavailable(error.to_string())
        } else {
            Self::AssetStorage(error.to_string())
        }
    }
}

/// Logs a low-level parse/protocol error at debug level and returns a safe,
/// redacted [`MirrorError`] that never leaks document contents or tokens.
pub(crate) fn redact<E: fmt::Display>(err: E, outcome: MirrorError) -> MirrorError {
    tracing::debug!(%err, category = outcome.safe_category(), "redacted mirror error");
    outcome
}

impl From<MirrorBlobError> for MirrorError {
    fn from(error: MirrorBlobError) -> Self {
        match error {
            MirrorBlobError::Sha1Mismatch => Self::AssetVerification("sha1_mismatch"),
            MirrorBlobError::SizeMismatch => Self::AssetVerification("size_mismatch"),
            MirrorBlobError::Asset(AssetError::HashCollision) => {
                Self::AssetVerification("hash_collision")
            }
            MirrorBlobError::Asset(AssetError::TooLarge { .. }) => {
                Self::AssetVerification("asset_too_large")
            }
            MirrorBlobError::Asset(AssetError::InvalidImage(_) | AssetError::Unsupported(_)) => {
                Self::AssetVerification("invalid_asset_body")
            }
            MirrorBlobError::Asset(other) => other.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_assets::{AssetError, MirrorBlobError};
    use liberty_store::StoreError;

    use super::MirrorError;

    fn stored(error: sqlx::Error) -> MirrorError {
        StoreError::from(error).into()
    }

    /// Only what may pass on its own is tried again; what the source or the
    /// stored state got wrong stops the mirror.
    #[test]
    fn outages_are_transient_and_continuity_failures_are_not() {
        for passing in [
            MirrorError::Timeout,
            MirrorError::HttpStatus(503),
            MirrorError::closed_before_handshake(),
            stored(sqlx::Error::PoolTimedOut),
            stored(sqlx::Error::PoolClosed),
            MirrorBlobError::Asset(AssetError::Busy).into(),
        ] {
            assert!(passing.is_transient(), "{passing}");
        }
        for lasting in [
            MirrorError::HttpStatus(404),
            MirrorError::RevisionGap,
            MirrorError::Protocol("p"),
            MirrorError::ResumeRefused("r"),
            stored(sqlx::Error::RowNotFound),
            MirrorBlobError::Sha1Mismatch.into(),
            MirrorBlobError::Asset(AssetError::HashCollision).into(),
            MirrorError::AssetStorage("not configured".to_owned()),
        ] {
            assert!(!lasting.is_transient(), "{lasting}");
        }
    }
}
