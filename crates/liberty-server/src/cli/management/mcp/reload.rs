//! SIGHUP re-reads the issuer's public JWKS file and swaps the verifier's
//! key set in place. Human review required: key rotation and revocation.
//!
//! The operator publishes the next key next to the current one, sends
//! SIGHUP, lets the issuer switch, then removes the old key and sends SIGHUP
//! again. Removing a compromised key takes effect at once. Requests never
//! fetch keys: the file is read only on the signal, off the request path.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;
use liberty_auth::AccessTokenVerifier;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::JoinHandle;

/// Install the handler now, before the listener reports readiness, so a
/// SIGHUP never meets the default action (terminate).
pub(super) fn on_hangup(
    path: PathBuf,
    verifier: Arc<AccessTokenVerifier>,
) -> anyhow::Result<JoinHandle<()>> {
    let mut hangup = signal(SignalKind::hangup())
        .context("install the SIGHUP handler that reloads the OAuth JWKS")?;
    Ok(tokio::spawn(async move {
        while hangup.recv().await.is_some() {
            reload(&path, &verifier);
        }
    }))
}

fn reload(path: &Path, verifier: &AccessTokenVerifier) {
    let loaded = crate::config::public_keys(path)
        .and_then(|bytes| verifier.reload(&bytes).map_err(anyhow::Error::from));
    match loaded {
        Ok(keys) => tracing::info!(keys, path = %path.display(), "OAuth JWKS reloaded"),
        // A broken file must not lock every caller out, so the last good set
        // stays in force, including a key the edit meant to remove. The
        // operator sees why at error level and must fix the file and resend.
        Err(error) => tracing::error!(
            error = format!("{error:#}"),
            path = %path.display(),
            "OAuth JWKS reload failed; still verifying with the previous keys. \
             Fix the file and send SIGHUP again"
        ),
    }
}
