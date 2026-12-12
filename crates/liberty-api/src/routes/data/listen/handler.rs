//! The listen endpoint: its route and handler, the response a listener
//! gets (its stream, or a `channelError`), and one event as SSE.

use std::collections::hash_map::RandomState;

use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use futures_util::stream::{self as futures_stream, StreamExt};
use http::HeaderMap;
use liberty_core::DatasetScope;
use liberty_wire::ListenEvent;

use super::open;
use super::reauthorize::{Reauthorize, revocable};
use super::sse::{self, Event, Events};
use crate::admission::RequestBudget;
use crate::admission::listener_slot::ListenerSlot;
use crate::error::ApiError;
use crate::extract::{ApiVersion, DatasetName, ProjectHost, RawQuery, RequestIdentity};
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// The listen endpoint.
pub(in crate::routes::data) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/listen/{dataset}",
    Scope::Dataset,
    AuthNeed::ReadAccess,
    route,
);

fn route() -> MethodRouter<Arc<AppState>> {
    get(listen)
}

#[expect(
    clippy::too_many_arguments,
    reason = "axum handlers take one argument per extractor"
)]
async fn listen(
    State(state): State<Arc<AppState>>,
    RequestIdentity(identity): RequestIdentity,
    slot: ListenerSlot,
    budget: RequestBudget,
    ProjectHost(project): ProjectHost,
    ApiVersion(version): ApiVersion,
    DatasetName(dataset): DatasetName,
    RawQuery(pairs): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let reauthorize = Reauthorize::follow(&state, Some(&project), &headers, &identity).await?;
    let scope = DatasetScope { project, dataset };
    let request = open::Request {
        state: &state,
        budget: &budget,
        identity: &identity,
        scope: &scope,
        version,
    };
    answer_with(
        request.open(&pairs, &headers).await,
        slot,
        &state,
        reauthorize,
    )
}

/// The response to a listener: its opening events and then its `events`
/// when it opened, until `reauthorize` (if any) ends them; its own problem
/// (parameters, query, a missing dataset) as one `channelError` on the
/// stream; a server failure as an HTTP error before it.
pub(in crate::routes) fn answer_with(
    opening: Result<super::Opened, ApiError>,
    slot: ListenerSlot,
    state: &AppState,
    reauthorize: Option<Reauthorize>,
) -> Result<Response, ApiError> {
    match opening {
        Ok((opening, events)) => {
            let events = match reauthorize {
                Some(watch) => revocable(events, watch),
                None => events,
            };
            Ok(stream_of(opening, events, slot, state))
        }
        Err(error) if error.status().is_client_error() => refuse(&error),
        Err(error) => Err(error),
    }
}

/// The stream of a refused listener: one `channelError`, then the end.
fn refuse(error: &ApiError) -> Result<Response, ApiError> {
    let event = frame(&ListenEvent::ChannelError(error.channel_error()))?;
    Ok(sse::refusal(event))
}

/// `opening`, then `events` with keep-alives, holding `slot` as long;
/// ended when its connection retires.
fn stream_of(
    opening: Vec<Event>,
    events: Events,
    slot: ListenerSlot,
    state: &AppState,
) -> Response {
    let events = futures_stream::iter(opening).chain(events).boxed();
    sse::response(slot.hold(events), state.limits.keep_alive)
}

/// One listener event as SSE: its serde tag becomes the `event:` name,
/// the other fields the single-line JSON `data:`.
pub(super) fn frame(event: &ListenEvent) -> Result<Event, ApiError> {
    let mut data = serde_json::to_value(event)
        .map_err(|error| ApiError::internal(format!("listen event: {error}")))?;
    let name = data
        .as_object_mut()
        .and_then(|fields| fields.remove("type"))
        .and_then(|name| name.as_str().map(str::to_owned))
        .ok_or_else(|| ApiError::internal("listen event without a type tag".to_owned()))?;
    sse::json(&name, None, &data.to_string())
}

/// An opaque, practically unique listener name (not a secret): a process
/// counter hashed with fresh random keys.
pub(in crate::routes::data) fn listener_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(NEXT.fetch_add(1, Ordering::Relaxed));
    format!("liberty-{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_names_differ() {
        assert_ne!(listener_name(), listener_name());
    }
}
