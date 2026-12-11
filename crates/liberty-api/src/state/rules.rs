//! The rules between fields of an [`AppState`] that no single value can
//! break, checked by [`AppStateBuilder::build`](super::AppStateBuilder::build)
//! for every caller (server, testkit, xtask harness). Rules between limit
//! fields alone have their one home in `liberty_core::Limits::check`,
//! which `liberty serve` runs once on the limits it builds; these are
//! the rules that need a fact of the state itself (the connected store,
//! the sign-in provider).

use std::time::Duration;

use liberty_assets::DecodeMemoryBelowOneDecode;
use liberty_core::UploadMemoryBelowImageCap;
use liberty_store::Store;

use super::AppState;

/// Why a built [`AppState`] would misbehave. Each message names the fields
/// to change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppStateError {
    /// A management service already owns this store's sole scope issuer.
    ManagementAlreadyBound,
    /// The registered sign-in redirect does not resolve to this API.
    OidcCallback,
    /// The store's `idle_in_transaction_timeout` is not longer than
    /// `request_timeout`: PostgreSQL could end a query's snapshot while the
    /// request still runs.
    IdleInTransactionWithinRequest {
        /// `StoreOptions::idle_in_transaction_timeout`.
        idle_in_transaction: Duration,
        /// `HttpLimits::request_timeout`.
        request: Duration,
    },
    /// The asset limits cannot hold one image decode
    /// ([`AppStateBuilder::blob_storage`](super::AppStateBuilder::blob_storage)).
    DecodeMemory(DecodeMemoryBelowOneDecode),
    /// The asset limits cannot hold one image upload
    /// ([`AppStateBuilder::blob_storage`](super::AppStateBuilder::blob_storage)).
    UploadMemory(UploadMemoryBelowImageCap),
}

impl std::fmt::Display for AppStateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IdleInTransactionWithinRequest {
                idle_in_transaction,
                request,
            } => write!(
                f,
                "the store's idle_in_transaction_timeout ({idle_in_transaction:?}) must be \
                 longer than request_timeout ({request:?}), or PostgreSQL may end a query's \
                 snapshot while it still runs"
            ),
            Self::OidcCallback => write!(
                f,
                "the OpenID Connect callback must use a global API host and path {}",
                crate::oidc_callback_path()
            ),
            Self::ManagementAlreadyBound => f.write_str(
                "management scope issuer already taken; bind one management service per store",
            ),
            Self::DecodeMemory(error) => error.fmt(f),
            Self::UploadMemory(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for AppStateError {}

/// Checks every rule on `state`.
pub(super) fn check(state: &AppState) -> Result<(), AppStateError> {
    if let Some(provider) = state
        .password_login
        .as_ref()
        .and_then(|login| login.oidc.as_ref())
    {
        let callback = provider.callback();
        if callback.path() != crate::oidc_callback_path()
            || !matches!(
                crate::parse_host(callback.authority(), &state.hosts),
                Ok(crate::HostTarget::Global)
            )
        {
            return Err(AppStateError::OidcCallback);
        }
    }
    check_request_timeout(&state.store, state.limits.request_timeout)
}

/// The database must keep a query snapshot alive through the request deadline.
pub(crate) fn check_request_timeout(store: &Store, request: Duration) -> Result<(), AppStateError> {
    let idle_in_transaction = store.options().idle_in_transaction_timeout;
    if idle_in_transaction <= request {
        return Err(AppStateError::IdleInTransactionWithinRequest {
            idle_in_transaction,
            request,
        });
    }
    Ok(())
}
