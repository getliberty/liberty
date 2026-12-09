//! [`SessionSource`]: the port [`SessionAuthenticator`](super::SessionAuthenticator)
//! reads active sessions through, and its adapter over [`Store`].
//! Human review: auth.

use std::future::Future;

use liberty_core::{ProjectId, Timestamp};
use liberty_store::{ActiveSession, Store, StoreError};

/// Where active sessions are stored, looked up by the SHA-256 digest of their
/// raw 256-bit Bearer token. Implemented by [`Store`] (single-query join over
/// `public.sessions`, `public.users` and `public.memberships`); tests use an
/// in-memory table.
pub trait SessionSource: Send + Sync + std::fmt::Debug + 'static {
    /// Returns the active (unrevoked, unexpired, non-disabled user) session
    /// whose token hashes to `sha256` at `now`, together with the user's
    /// membership role on `project` when `project` is `Some`.
    fn find_active(
        &self,
        sha256: &[u8; 32],
        project: Option<&ProjectId>,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<ActiveSession>, StoreError>> + Send;
}

impl SessionSource for Store {
    async fn find_active(
        &self,
        sha256: &[u8; 32],
        project: Option<&ProjectId>,
        now: Timestamp,
    ) -> Result<Option<ActiveSession>, StoreError> {
        self.access()
            .sessions()
            .find_active_by_digest(sha256, project, now)
            .await
    }
}
