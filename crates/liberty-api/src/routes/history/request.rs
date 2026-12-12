//! What every history endpoint settles before it reads: the caller holds
//! the `history` permission (signed in without it: 403; who may ask at all
//! is `AuthNeed::History`'s, before the handler: anonymous 401
//! `unauthenticatedError`, which Studio maps to an ended session, a stranger
//! 403), the dataset exists, and what the caller may read in it. Human
//! review: access.

use std::num::NonZeroUsize;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use http::request::Parts;
use liberty_auth::{Identity, Permission, history_access};
use liberty_core::{DatasetScope, DocumentId};
use liberty_store::{DatasetHandle, ReadAccess, RequestedId};

use crate::admission::RequestBudget;
use crate::admission::store_slot::{CatalogReply, StoreSlot};
use crate::error::{ApiError, BadRequestKind};
use crate::extract::{DatasetName, ProjectHost, RawQuery, RequestIdentity, ids, param};
use crate::framework::{grant_error, resolve_dataset_grants};
use crate::state::AppState;

/// Default page size for document and release events when `limit` is omitted.
pub(super) const DEFAULT_EVENTS_LIMIT: NonZeroUsize = NonZeroUsize::MIN.saturating_add(99);

/// The dataset a history request reads and what its caller may see.
pub(super) struct HistoryCaller {
    pub(super) ds: DatasetHandle,
    pub(super) access: ReadAccess,
}

/// Who asks a history endpoint and of which dataset: the extractors every
/// handler took first, in their order (identity, budget, project host,
/// dataset), before its own parameters.
pub(super) struct HistoryRequest {
    identity: Identity,
    /// The request's budget (its stream pages wait under it too).
    pub(super) budget: RequestBudget,
    scope: DatasetScope,
}

impl FromRequestParts<Arc<AppState>> for HistoryRequest {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let RequestIdentity(identity) = RequestIdentity::from_request_parts(parts, state).await?;
        let budget = RequestBudget::from_request_parts(parts, state).await?;
        let ProjectHost(project) = ProjectHost::from_request_parts(parts, state).await?;
        let DatasetName(dataset) = DatasetName::from_request_parts(parts, state).await?;
        Ok(Self {
            identity,
            budget,
            scope: DatasetScope { project, dataset },
        })
    }
}

impl HistoryRequest {
    /// The [`HistoryCaller`] of this request (a member: the central auth
    /// rules refused anyone else, before any slot is taken or parameter
    /// read), with the store slot it reads under.
    pub(super) async fn caller(
        &self,
        state: &AppState,
    ) -> Result<(HistoryCaller, StoreSlot), ApiError> {
        let slot = StoreSlot::take(&self.budget).await?;
        let caller = self.authorize_caller(state).await?;
        Ok((caller, slot))
    }

    /// Like [`Self::caller`], reserving [`ResultMemory`](crate::admission::result_memory::ResultMemory)
    /// before taking the store slot via [`CatalogReply::stored`] so oversized
    /// or slow-read JSON replies are budgeted cleanly.
    pub(super) async fn caller_for_reply(
        &self,
        state: &AppState,
    ) -> Result<(HistoryCaller, CatalogReply<'_>), ApiError> {
        let reply = CatalogReply::stored(&self.budget).await?;
        let caller = self.authorize_caller(state).await?;
        Ok((caller, reply))
    }

    async fn authorize_caller(&self, state: &AppState) -> Result<HistoryCaller, ApiError> {
        let compiled =
            resolve_dataset_grants(&state.grants, &self.scope.project, &self.identity, None)
                .await?;
        if !compiled
            .as_ref()
            .is_some_and(|grants| grants.has_permission(Permission::History))
        {
            return Err(ApiError::ReadDenied(Permission::History.insufficient(None)));
        }
        let ds = state.store.dataset(&self.scope).await?;
        let access = history_access(&self.identity, &self.scope, compiled.as_ref())
            .map_err(|err| grant_error(&err))?;
        Ok(HistoryCaller { ds, access })
    }

    /// Authorizes the history caller and parses the shared [`liberty_wire::EventsParams`]
    /// query string for both document and release events endpoints.
    pub(super) async fn events_caller(
        &self,
        state: &AppState,
        pairs: &[(String, String)],
    ) -> Result<(HistoryCaller, StoreSlot, liberty_wire::EventsParams), ApiError> {
        let (caller, slot) = self.caller(state).await?;
        let params = liberty_wire::EventsParams::parse(pairs)?;
        Ok((caller, slot, params))
    }
}

/// Shared extractor for both `/events/documents/{id}` and `/events/releases/{id}`.
pub(super) struct EventsCall {
    history: HistoryRequest,
    pairs: Vec<(String, String)>,
    pub(super) id: String,
}

impl FromRequestParts<Arc<AppState>> for EventsCall {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let history = HistoryRequest::from_request_parts(parts, state).await?;
        let RawQuery(pairs) = RawQuery::from_request_parts(parts, state).await?;
        let id = param(parts, "id")?;
        Ok(Self { history, pairs, id })
    }
}

impl EventsCall {
    /// Authorizes the history caller and parses the shared [`liberty_wire::EventsParams`].
    pub(super) async fn open(
        &self,
        state: &AppState,
    ) -> Result<(HistoryCaller, StoreSlot, liberty_wire::EventsParams), ApiError> {
        self.history.events_caller(state, &self.pairs).await
    }
}

/// Parses one events path/query field into `T`, returning `ApiError::BadRequest`
/// with `kind` and `label` on syntax failure.
pub(super) fn parse_events_field<T>(
    text: &str,
    label: &str,
    kind: BadRequestKind,
) -> Result<T, ApiError>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    text.parse().map_err(|error| ApiError::BadRequest {
        kind,
        description: format!("invalid {label} {text:?}: {error}"),
    })
}

/// The document ids of a raw `{ids}` segment (split and decoded as for
/// `/data/doc`), at most `max`. Text outside the id syntax names no
/// document, so it has no history and is left out.
pub(super) fn document_ids(segment: &str, max: usize) -> Result<Vec<DocumentId>, ApiError> {
    Ok(ids(segment, max)?
        .into_iter()
        .filter_map(|id| match id {
            RequestedId::Document(id) => Some(id),
            RequestedId::Unnamable(_) => None,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use liberty_auth::{BuiltinRole, builtin_compiled};

    use super::*;

    #[test]
    fn builtin_roles_hold_history_permission() {
        for role in BuiltinRole::ALL {
            assert!(
                builtin_compiled(role.name())
                    .unwrap()
                    .has_permission(Permission::History),
                "{role:?}"
            );
        }
    }

    #[test]
    fn unnamable_ids_have_no_history() {
        let found = document_ids("a,-x,drafts.a", 10).unwrap();
        let texts: Vec<_> = found.iter().map(ToString::to_string).collect();
        assert_eq!(texts, ["a", "drafts.a"]);
    }
}
