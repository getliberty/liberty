//! `GET /v{v}/data/live/events/{dataset}`: the Live Content API stream
//! (used by Studio's presentation tool only), also
//! addressed as `/v{v}/projects/{project}/datasets/{dataset}/live/events`. Every
//! change visible through the listen hub invalidates its layer's query tag.
//! The client sends the last SSE id on reconnect. A retained message can
//! resume, while an opening id or expired position requires a fresh read
//! (`@sanity/client` test/live.test.ts, restart and Last-Event-ID cases).
//!
//! Like listen: credentials fail as HTTP 400/401 before the stream, then a
//! listener slot is taken (503 when none is free); unknown or invalid
//! parameters and a missing dataset are one `channelError` on the stream.
//! `includeDrafts` needs credentials (HTTP 401 without them).

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use http::HeaderMap;
use liberty_core::DatasetScope;
use liberty_listen::{Frame, Opening, ResumeToken};
use liberty_wire::{ListenParams, LiveCursor, LiveMessage, LiveParams};

use super::listen::{self, Event};
use super::query::sync_tags;
use crate::admission::RequestBudget;
use crate::admission::listener_slot::ListenerSlot;
use crate::error::ApiError;
use crate::extract::{
    ApiVersion, DatasetName, HostCaller, ProjectCaller, RawQuery, RequestIdentity,
};
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// The live events endpoint.
pub(super) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/live/events/{dataset}",
    Scope::Dataset,
    AuthNeed::ReadAccess,
    route,
);

/// The same endpoint for a `dataset` resource addressed by path
/// (`@sanity/client` `src/data/live.ts` with a `resource` of type
/// `dataset`, `dataMethods.ts` `_getDataUrl`), on any host.
pub(super) const PROJECT_PATH_ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/projects/{project}/datasets/{dataset}/live/events",
    Scope::Versioned,
    AuthNeed::ReadAccess,
    project_path_route,
)
.fallback_501();

fn route() -> MethodRouter<Arc<AppState>> {
    get(live::<HostCaller>)
}

fn project_path_route() -> MethodRouter<Arc<AppState>> {
    get(live::<ProjectCaller>)
}

async fn live<C: Into<ProjectCaller>>(
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    (ApiVersion(version), headers): (ApiVersion, HeaderMap),
    caller: C,
    slot: ListenerSlot,
    DatasetName(dataset): DatasetName,
    RawQuery(pairs): RawQuery,
) -> Result<Response, ApiError> {
    let ProjectCaller {
        project,
        identity: RequestIdentity(identity),
    } = caller.into();
    let params = LiveParams::parse(&pairs).map_err(ApiError::from);
    if matches!(&params, Ok(params) if params.include_drafts) && !identity.holds_role() {
        return Err(ApiError::Unauthorized {
            message: "includeDrafts needs an authenticated request".to_owned(),
            error_code: None,
        });
    }
    let reauthorize =
        listen::Reauthorize::follow(&state, Some(&project), &headers, &identity).await?;
    let scope = DatasetScope { project, dataset };
    let request = listen::Request {
        state: &state,
        budget: &budget,
        identity: &identity,
        scope: &scope,
        version,
    };
    let opening = match params {
        Ok(params) => open(&request, &params, &headers).await,
        Err(error) => Err(error),
    };
    listen::answer_with(opening, slot, &state, reauthorize)
}

async fn open(
    request: &listen::Request<'_>,
    params: &LiveParams,
    headers: &HeaderMap,
) -> Result<listen::Opened, ApiError> {
    let tags = Tags::new(request.scope, params.include_drafts)?;
    let last = headers.get(listen::LAST_EVENT_ID);
    let resume = last
        .and_then(|id| tags.cursor.decode(id.as_bytes()))
        .and_then(|id| match id.parse::<ResumeToken>() {
            Ok(token) => Some(token),
            Err(error) => {
                tracing::debug!(%error, "unrecognized live position, restarting");
                None
            }
        });
    let changes = ListenParams {
        query: Some("*".to_owned()),
        include_mutations: false,
        ..ListenParams::default()
    };
    let sub = request.subscribe(&changes, Ok(resume)).await?;
    let opening = match sub.opening() {
        Opening::Welcomeback => Vec::new(),
        Opening::Welcome if last.is_none() => vec![start("welcome")?],
        Opening::Reset | Opening::Welcome => vec![start("restart")?],
    };
    let recorder = request.state.telemetry.shared_recorder();
    Ok((
        opening,
        listen::map_events(sub, recorder, move |frame| tags.message(frame).transpose()),
    ))
}

/// An opening event precedes the first replayable message. Reconnecting
/// from this id forces a refetch even if updates arrived during the gap.
fn start(name: &'static str) -> Result<Event, ApiError> {
    listen::json(name, Some(&listen::listener_name()), "{}")
}

/// Serialize once per subscription. The hub already filtered grants and
/// excluded release versions. On opted-in streams a draft invalidates both
/// tags: raw queries read drafts but only have the dataset tag. This can
/// refresh a published query in a preview client. Streams without draft
/// opt-in receive no notification at all for a draft edit.
struct Tags {
    cursor: LiveCursor,
    published: String,
    drafts: Option<String>,
}

impl Tags {
    fn new(scope: &DatasetScope, include_drafts: bool) -> Result<Self, ApiError> {
        let published = sync_tags::published(scope);
        let drafts = include_drafts.then(|| sync_tags::drafts(scope));
        let cursor = LiveCursor::new(drafts.as_deref().unwrap_or(&published));
        Ok(Self {
            cursor,
            published: payload(&[&published])?,
            drafts: drafts
                .as_deref()
                .map(|tag| payload(&[&published, tag]))
                .transpose()?,
        })
    }

    fn message(&self, frame: &Frame) -> Option<Result<Event, ApiError>> {
        let data = if frame.is_draft() {
            self.drafts.as_ref()?
        } else {
            &self.published
        };
        Some(listen::json(
            "message",
            Some(&self.cursor.encode(frame.id())),
            data,
        ))
    }
}

fn payload(tags: &[&str]) -> Result<String, ApiError> {
    serde_json::to_string(&LiveMessage { tags })
        .map_err(|error| ApiError::internal(format!("live tags: {error}")))
}
