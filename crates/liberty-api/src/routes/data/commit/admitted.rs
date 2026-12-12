//! [`Admitted`]: everything a write endpoint checks before it reads the
//! body, as one parts extractor, so an anonymous, refused or shed request
//! never makes the server buffer its body. Order: the caller and the write
//! gate (401, a stranger 403) → the API version → the endpoint's URL parameters (400)
//! → the dataset name → a commit permit of the node and the dataset (429).

use std::marker::PhantomData;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use http::request::Parts;
use liberty_auth::Identity;
use liberty_core::{ApiVersion, DatasetScope};
use liberty_store::Author;

use super::gate;
use crate::admission::commit_permits::CommitPermit;
use crate::error::ApiError;
use crate::extract::{self, DatasetName, ProjectCaller, ProjectCallerSource};
use crate::state::AppState;

/// A signed-in caller admitted to attempt a write into a dataset, holding one
/// of its commit permits. `C` is how the caller and its project are found (host
/// or path); `P` is the endpoint's URL parameters.
pub(in crate::routes::data) struct Admitted<C, P> {
    pub(in crate::routes::data) scope: DatasetScope,
    pub(in crate::routes::data) identity: Identity,
    pub(in crate::routes::data) author: Author,
    /// The request's API version (its policies: `liberty_core::Policy`).
    pub(in crate::routes::data) version: ApiVersion,
    pub(in crate::routes::data) params: P,
    pub(in crate::routes::data) permit: CommitPermit,
    caller: PhantomData<fn() -> C>,
}

impl<C, P> FromRequestParts<Arc<AppState>> for Admitted<C, P>
where
    C: ProjectCallerSource,
    P: FromRequestParts<Arc<AppState>, Rejection = ApiError> + Send,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let ProjectCaller { project, identity } = C::from_request_parts(parts, state).await?.into();
        let author = gate::author(&identity, &project)?;
        let extract::ApiVersion(version) =
            extract::ApiVersion::from_request_parts(parts, state).await?;
        let params = P::from_request_parts(parts, state).await?;
        let DatasetName(dataset) = DatasetName::from_request_parts(parts, state).await?;
        let scope = DatasetScope { project, dataset };
        let permit = state.commit_permits.try_acquire(&scope)?;
        Ok(Self {
            scope,
            identity: identity.0,
            author,
            version,
            params,
            permit,
            caller: PhantomData,
        })
    }
}
