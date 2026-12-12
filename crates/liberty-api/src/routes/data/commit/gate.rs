//! The authentication gate of `/data/mutate`, `/data/actions` and the asset
//! uploads (whose document is a commit too): requires a member of the
//! project by the one membership rule (`401 SIO-401-ANF` when anonymous,
//! 403 for a stranger holding no role there); per-dataset and
//! per-document write grants (`create`, `update`, `editHistory`, addon dataset
//! overrides) are enforced on the resolved dataset and planned commit
//! (M5 Task G2b; closes audit `api/mutate-grant-gate`). Human review: auth.

use liberty_auth::{AuthError, Identity, authorize_member};
use liberty_core::ProjectId;
use liberty_store::Author;

use crate::error::ApiError;
use crate::extract::RequestIdentity;

/// The author of a commit by `identity` into `project`, requiring a member.
pub(in crate::routes) fn author(
    identity: &RequestIdentity,
    project: &ProjectId,
) -> Result<Author, ApiError> {
    author_of(&identity.0, project)
}

/// The author of a commit by raw `identity` into `project`, requiring a direct
/// member (shared by HTTP `/data/mutate`, `/data/actions`, and MCP content
/// writes).
pub(in crate::routes::data) fn author_of(
    identity: &Identity,
    project: &ProjectId,
) -> Result<Author, ApiError> {
    authorize_member(identity, Some(project))?;
    let user = identity.user.as_ref().ok_or(AuthError::SessionNotFound)?;
    Ok(Author::new(user.id()))
}
