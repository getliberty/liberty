//! Shared head-only extractor for collaboration endpoints (built with
//! `from_parts_extractor!`, keeping async `RequestIdentity` extraction in
//! `extract::auth::identity`).

use http::HeaderMap;
use liberty_core::ApiVersion as CoreApiVersion;

use super::scope::CollaborationContext;
use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{
    ApiVersion, CheckedProject, Host, RawQuery, RequestIdentity, from_parts_extractor,
};
use crate::host::HostTarget;
use crate::state::AppState;

/// The head fields every collaboration handler reads before resolving tenant
/// scope and permissions.
pub(super) struct CollaborationHead {
    pub(super) target: HostTarget,
    pub(super) checked: Option<CheckedProject>,
    pub(super) budget: RequestBudget,
    pub(super) version: CoreApiVersion,
    pub(super) pairs: Vec<(String, String)>,
    pub(super) headers: HeaderMap,
}

from_parts_extractor!(CollaborationHead, |parts| {
    let target = Host::from_parts(parts)?.clone();
    let checked = parts.extensions.get::<CheckedProject>().cloned();
    let budget = RequestBudget::from_parts(parts)?;
    let ApiVersion(version) = ApiVersion::from_parts(parts)?;
    let RawQuery(pairs) = RawQuery::from_parts(parts);
    let headers = parts.headers.clone();
    Ok(Self {
        target,
        checked,
        budget,
        version,
        pairs,
        headers,
    })
});

impl CollaborationHead {
    /// Resolves read-only collaboration context and returns remaining query params.
    pub(super) async fn resolve_read(
        &self,
        state: &AppState,
        identity: RequestIdentity,
    ) -> Result<(StoreSlot, CollaborationContext, Vec<(String, String)>), ApiError> {
        CollaborationContext::resolve_read(
            state,
            &self.budget,
            &self.pairs,
            identity,
            &self.target,
            self.checked.as_ref(),
            &self.headers,
        )
        .await
    }

    /// Acquires a [`StoreSlot`], resolves the [`CollaborationContext`], and
    /// verifies comment write permission.
    pub(super) async fn resolve_write(
        &self,
        state: &AppState,
        identity: RequestIdentity,
    ) -> Result<(StoreSlot, CollaborationContext), ApiError> {
        let (slot, ctx, _) = self.resolve_read(state, identity).await?;
        ctx.require_comment_write(state).await?;
        Ok((slot, ctx))
    }
}
