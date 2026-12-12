//! HTTP upgrade endpoint for Studio live presence (`GET /{version}/socket/{dataset}`).
//!
//! # Security (human review: auth)
//!
//! - Browser Studio clients in token mode cannot send custom `Authorization`
//!   headers on the WebSocket HTTP handshake; they upgrade anonymously and
//!   immediately send an `authorization` JSON-RPC request (`Bearer <token>`).
//! - Clients sending `Authorization: Bearer <token>` on the HTTP upgrade are
//!   verified (membership + dataset existence + read access) before upgrading.
//! - Cookies are NEVER accepted as data-plane credentials (Q6 / SEC-5).
//! - Every open WebSocket holds a [`ListenerSlot`] for its entire lifetime.

use std::sync::Arc;

use axum::extract::{State, WebSocketUpgrade};
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use http::HeaderMap;
use liberty_auth::Credentials;
use liberty_core::DatasetScope;

use super::auth::{AuthRefusal, authorize_identity};
use super::session::{self, InitialAuth};
use crate::admission::listener_slot::ListenerSlots;
use crate::admission::store_slot::StoreSlot;
use crate::admission::{GateKind, RequestBudget};
use crate::error::ApiError;
use crate::extract::{ApiVersion, DatasetName, ProjectHost, RequestIdentity, credentials};
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// The Studio live presence WebSocket endpoint.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[EndpointSpec::route(
    "/{version}/socket/{dataset}",
    Scope::Dataset,
    AuthNeed::AuthenticatedAfterLookup,
    route,
)];

fn route() -> MethodRouter<Arc<AppState>> {
    get(upgrade)
}

#[expect(
    clippy::too_many_arguments,
    reason = "axum handlers take one argument per extractor"
)]
async fn upgrade(
    State(state): State<Arc<AppState>>,
    RequestIdentity(identity): RequestIdentity,
    budget: RequestBudget,
    ProjectHost(project): ProjectHost,
    ApiVersion(_version): ApiVersion,
    DatasetName(dataset): DatasetName,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let scope = DatasetScope { project, dataset };
    let creds = credentials(&headers)?;
    let initial = match creds {
        Credentials::Anonymous => {
            let permit = Arc::clone(&state.presence_pending_auth)
                .try_acquire_owned()
                .map_err(|err| {
                    tracing::warn!(%err, "presence pending-auth cap reached");
                    ApiError::Overloaded(Some(GateKind::Listeners))
                })?;
            InitialAuth::Pending(permit)
        }
        creds @ Credentials::Bearer(_) => {
            let store_slot = StoreSlot::take(&budget).await?;
            let authorized = authorize_identity(&state, &scope, creds, identity, &store_slot)
                .await
                .map_err(AuthRefusal::into_api_error)?;
            drop(store_slot);
            let slot = ListenerSlots::from_gate(state.admission.listeners.clone()).acquire()?;
            InitialAuth::Authorized {
                auth: Box::new(authorized),
                slot,
            }
        }
    };
    let max_frame = state.presence.limits().max_frame_bytes;
    let page_budget = budget.into_page_slot_budget();
    Ok(ws
        .max_message_size(max_frame)
        .max_frame_size(max_frame)
        .on_upgrade(move |socket| async move {
            session::run(socket, state, scope, page_budget, initial).await;
        }))
}
