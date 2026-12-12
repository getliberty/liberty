//! A listen request as a subscription of the node's hub, and its opening
//! events. Human review: read access (SEC-6) and the resume token.

use std::sync::Arc;

use http::HeaderMap;
use liberty_auth::Identity;
use liberty_core::{ApiVersion, DatasetScope, Policy, ProjectId};
use liberty_groq::{Caller, Mode, QueryCache};
use liberty_listen::{
    EventShape, ListenError, ListenFilter, ListenerSpec, Opening, ResumeToken, Visible,
};
use liberty_store::{DatasetHandle, ReadAccess};
use liberty_wire::{ListenEvent, ListenParams, ListenerName, ResetPayload};

use super::handler::{frame, listener_name};
use super::sse::{self, Event};
use super::stream::events;
use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::{ApiError, BadRequestKind};
use crate::framework::{GrantLookup, ResolvedReadAccess, compiled_queries_for};
use crate::routes::data::engine::{Compile, compiled, query_error};
use crate::state::AppState;

/// Size of the padding comment `evs_preamble` asks for, which pushes the stream through buffering proxies.
const PREAMBLE_BYTES: usize = 2056;

/// The resume header (the `lastEventId` parameter is the fallback).
pub(in crate::routes::data) const LAST_EVENT_ID: &str = "last-event-id";

/// What a listen request asks for.
pub(in crate::routes::data) struct Request<'a> {
    pub(in crate::routes::data) state: &'a AppState,
    pub(in crate::routes::data) budget: &'a RequestBudget,
    pub(in crate::routes::data) identity: &'a Identity,
    pub(in crate::routes::data) scope: &'a DatasetScope,
    pub(in crate::routes::data) version: ApiVersion,
}

impl Request<'_> {
    /// Validates the listener and subscribes it: its opening events and
    /// the events after them.
    pub(super) async fn open(
        self,
        pairs: &[(String, String)],
        headers: &HeaderMap,
    ) -> Result<super::Opened, ApiError> {
        let params = ListenParams::parse(pairs)?;
        let sub = self
            .subscribe(&params, resume_token(headers, &params))
            .await?;
        let opened = sub.opening();
        let recorder = self.state.telemetry.shared_recorder();
        Ok((opening(params.preamble, opened)?, events(sub, recorder)))
    }

    /// The common admission and authorization path for listen and live events.
    pub(in crate::routes::data) async fn subscribe(
        &self,
        params: &ListenParams,
        resume: Result<Option<ResumeToken>, ListenError>,
    ) -> Result<liberty_listen::Subscription, ApiError> {
        let query = required_query(params)?;
        // Resolved before the filter compiles: a caller who may read
        // nothing compiles it for this request only, as `/data/query`.
        let resolved = ResolvedReadAccess::resolve(
            GrantLookup::BeforeQuery(&self.state.grants, self.budget),
            self.scope,
            self.identity,
        )
        .await?;
        let shared = &self.state.compiled_queries;
        let cache = resolved
            .compiled_queries(&self.state.grants, self.scope, shared)
            .await?;
        let compiled = (self.budget, cache, &self.scope.project);
        let caller = Caller::in_dataset(self.scope, self.identity.user_id());
        let filter =
            compile_filter(self.state, compiled, query, self.version, (params, caller)).await?;
        let slot = StoreSlot::take(self.budget).await?;
        let dataset = self.state.store.dataset(self.scope).await?;
        let access = resolved.for_acl(dataset.acl_mode);
        let sub = subscribe_with(
            self.state,
            &dataset,
            params,
            filter,
            access,
            self.version,
            resume,
            query,
        )
        .await?;
        drop(slot);
        Ok(sub)
    }
}

/// Validates and opens a listener stream against an already-resolved
/// [`DatasetHandle`] (reused by `/collaboration/comments/listen` with a
/// tenant-scoped [`ReadAccess`] on the collaboration store), for
/// `identity`.
pub(in crate::routes) async fn open_for_handle(
    state: &AppState,
    budget: &RequestBudget,
    (dataset, identity): (&DatasetHandle, &Identity),
    access: ReadAccess,
    version: ApiVersion,
    pairs: &[(String, String)],
    headers: &HeaderMap,
) -> Result<super::Opened, ApiError> {
    let params = ListenParams::parse(pairs)?;
    let query = required_query(&params)?;
    let cache = compiled_queries_for(&access, &state.compiled_queries);
    let compiled = (budget, cache, &dataset.scope.project);
    let caller = Caller::in_dataset(&dataset.scope, identity.user_id());
    let filter = compile_filter(state, compiled, query, version, (&params, caller)).await?;
    let slot = StoreSlot::take(budget).await?;
    let sub = subscribe_with(
        state,
        dataset,
        &params,
        filter,
        access,
        version,
        resume_token(headers, &params),
        query,
    )
    .await?;
    drop(slot);
    let opened = sub.opening();
    let recorder = state.telemetry.shared_recorder();
    Ok((opening(params.preamble, opened)?, events(sub, recorder)))
}

fn required_query(params: &ListenParams) -> Result<&str, ApiError> {
    params.query.as_deref().ok_or_else(|| ApiError::QueryParse {
        description: "no query".to_owned(),
        query: String::new(),
        // Synthetic missing-query refusal keeps explicit `0..0` offsets
        // (matching `listen_refused_no_query.snap`), unlike GROQ parse errors
        // whose zero offsets are omitted via `failure::non_zero`.
        start: Some(0),
        end: Some(0),
    })
}

/// The listener's filter, compiled under `budget` through `cache` (the
/// project's compiled queries, or none: `compiled_queries_for`) for
/// `project`, evaluated for `caller`.
async fn compile_filter(
    state: &AppState,
    (budget, cache, project): (&RequestBudget, Option<&Arc<QueryCache>>, &ProjectId),
    query: &str,
    version: ApiVersion,
    (params, caller): (&ListenParams, Caller),
) -> Result<ListenFilter, ApiError> {
    let limits = state.query_limits;
    let compile = Compile {
        cache,
        project,
        text: query,
        mode: Mode::Delta,
        api: version,
    };
    let kept = compiled(budget, compile, limits).await?;
    let bound = (params.params.clone(), caller);
    ListenFilter::new(kept, query, bound, version, limits)
        .map_err(|error| refused(state, error, query))
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper shared by data/listen and collaboration/listen"
)]
async fn subscribe_with(
    state: &AppState,
    dataset: &DatasetHandle,
    params: &ListenParams,
    filter: ListenFilter,
    access: ReadAccess,
    version: ApiVersion,
    resume: Result<Option<ResumeToken>, ListenError>,
    query: &str,
) -> Result<liberty_listen::Subscription, ApiError> {
    let spec = spec(params, filter, access, version);
    let token = resume.map_err(|error| refused(state, error, query))?;
    state
        .listen
        .subscribe(dataset, spec, token)
        .await
        .map_err(|error| refused(state, error, query))
}

/// The client's last event id (header first), when it sent one; one
/// that names no event is refused (a `reset` is for an event the log
/// no longer has).
fn resume_token(
    headers: &HeaderMap,
    params: &ListenParams,
) -> Result<Option<ResumeToken>, ListenError> {
    if !params.enable_resume {
        return Ok(None);
    }
    let text = match headers.get(LAST_EVENT_ID).map(|value| value.to_str()) {
        Some(Ok(text)) => text,
        Some(Err(error)) => {
            return Err(ListenError::ResumeToken(format!(
                "Last-Event-ID is not text: {error}"
            )));
        }
        None => match params.last_event_id.as_deref() {
            Some(text) => text,
            None => return Ok(None),
        },
    };
    text.parse().map(Some)
}

/// Why the hub refused this listener, as the client's answer.
fn refused(state: &AppState, error: ListenError, query: &str) -> ApiError {
    match error {
        ListenError::Filter(error) => query_error(error, query, state.limits.request_timeout),
        ListenError::UnsupportedFilter(_) => ApiError::BadRequest {
            kind: BadRequestKind::HttpBadRequest,
            description: error.to_string(),
        },
        ListenError::ResumeToken(_) => ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: error.to_string(),
        },
        ListenError::Halted(_) | ListenError::TailerStopped => {
            ApiError::Unavailable(error.to_string())
        }
        ListenError::Store(error) => error.into(),
    }
}

/// The subscription `params` ask for in API `version`, over `filter`,
/// seeing what `access` allows.
fn spec(
    params: &ListenParams,
    filter: ListenFilter,
    access: ReadAccess,
    version: ApiVersion,
) -> ListenerSpec {
    ListenerSpec {
        filter: Arc::new(filter),
        visible: Visible::new(access, all_versions(params, version)),
        shape: EventShape {
            result: params.include_result,
            previous: params.include_previous_revision,
            mutations: params.include_mutations,
            effects: params.mendoza_effects,
            visibility: params.visibility,
        },
    }
}

/// Whether the listener sees release versions: `includeAllVersions`, in
/// a version where they exist on the wire (before it, it is ignored).
fn all_versions(params: &ListenParams, version: ApiVersion) -> bool {
    params.include_all_versions && Policy::ReleaseVersions.applies(version)
}

/// The events a listener that `opened` so starts with: the padding
/// comment when `preamble` asks for it, then `welcome`, `welcomeback` or
/// `reset`.
fn opening(preamble: bool, opened: Opening) -> Result<Vec<Event>, ApiError> {
    let mut events = Vec::with_capacity(2);
    if preamble {
        events.push(sse::preamble(PREAMBLE_BYTES));
    }
    let listener_name = listener_name();
    events.push(frame(&match opened {
        Opening::Welcome => ListenEvent::Welcome(ListenerName { listener_name }),
        Opening::Welcomeback => ListenEvent::Welcomeback(ListenerName { listener_name }),
        Opening::Reset => ListenEvent::Reset(ResetPayload {
            listener_name: Some(listener_name),
        }),
    })?);
    Ok(events)
}

#[cfg(test)]
mod tests {
    use liberty_core::api_version;
    use liberty_wire::ListenParams;

    use super::all_versions;

    #[test]
    fn include_all_versions_counts_where_release_versions_exist() {
        let pairs = [
            ("query".to_owned(), "*".to_owned()),
            ("includeAllVersions".to_owned(), "true".to_owned()),
        ];
        let params = ListenParams::parse(&pairs).unwrap();
        assert!(all_versions(&params, api_version!(2025, 2, 19)));
        assert!(!all_versions(&params, api_version!(2021, 3, 25)));
    }
}
