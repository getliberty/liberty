//! [`TokenSource`]: the port the robot-backed token authenticator reads tokens
//! through, and its adapter over the store's `public.robots` and
//! `public.robot_memberships` tables. Human review: auth.

use std::future::Future;

use liberty_core::{ProjectId, RobotId, Timestamp};
use liberty_store::{Catalog, StoreError, StoredToken};

/// Where robot API tokens are stored, found by the SHA-256 digest of their
/// text for a target project at `now`. Implemented by [`Catalog`] (over
/// `public.robots` and `public.robot_memberships`); tests use an in-memory
/// table.
pub trait TokenSource: Send + Sync + std::fmt::Debug + 'static {
    /// Returns the active (unexpired) robot whose token hashes to `sha256` at
    /// `now` with its effective roles on `project`, or `None` when unknown,
    /// expired, or not authorized for `project`.
    fn find(
        &self,
        sha256: &[u8; 32],
        project: &ProjectId,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<StoredToken>, StoreError>> + Send;

    /// Records that the robots `ids` were used now.
    fn touch(&self, ids: &[RobotId]) -> impl Future<Output = Result<(), StoreError>> + Send;
}

impl TokenSource for Catalog {
    async fn find(
        &self,
        sha256: &[u8; 32],
        project: &ProjectId,
        now: Timestamp,
    ) -> Result<Option<StoredToken>, StoreError> {
        self.tokens().find_for_project(sha256, project, now).await
    }

    async fn touch(&self, ids: &[RobotId]) -> Result<(), StoreError> {
        self.tokens().touch(ids).await
    }
}
