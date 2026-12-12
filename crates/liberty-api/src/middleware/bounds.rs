//! Server-level resource bounds (`liberty_core::HttpLimits`), applied
//! once around every endpoint (code audit 2026-12-03 row 25):
//!
//! - **Concurrency with load shedding:** a request that finds every slot
//!   taken is answered 503 at once ([`ApiError::Overloaded`]); nothing
//!   queues. A slot is held until the response head is ready; open
//!   listener streams hold a listener slot instead.
//! - **Listeners:** a listener stream holds a
//!   [`ListenerSlot`](crate::admission::listener_slot::ListenerSlot) for its
//!   whole lifetime (`max_listeners`), refused with the same 503.
//! - **Timeout:** the response head must be ready within
//!   `request_timeout` (504, [`ApiError::Timeout`]). On upload routes
//!   only, it grows by the `body_read.per_mib` allowance of the body bytes
//!   received ([`BodyProgress::allowed`]): a 2 GiB upload at an honest
//!   rate finishes, a trickled body still fails its body deadline.
//! - **Body deadline:** the request body must arrive in full within
//!   `body_read` ([`DeadlineBody`], size-aware), so a trickled upload cannot
//!   hold its slot until the request timeout (security audit SEC-2).
//!
//! - **Request text:** its query string is charged to the shared
//!   [`BodyMemory`](crate::admission::body_memory::BodyMemory) before the endpoint
//!   runs. A buffered body is charged as it is read. An over-budget request
//!   gets a 503 immediately
//!   (security audit 2026-12-05, `sec/prebudget-body-params-memory`).
//!
//! Each request gets a [`RequestBudget`](crate::admission::RequestBudget).

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use liberty_core::{BodyReadDeadline, HttpLimits};
use tokio::time::Instant;

use super::body_deadline::{BodyProgress, DeadlineBody};
use crate::admission::budget::RequestAdmission;
use crate::admission::listener_slot::ListenerSlots;
use crate::admission::peer::Peer;
use crate::admission::result_memory::ResultMemory;
use crate::admission::{AdmissionGates, WaitingGate};
use crate::error::ApiError;

/// The bounds shared by every request.
#[derive(Debug)]
struct Bounds {
    admission: RequestAdmission,
    listeners: ListenerSlots,
    body_read: BodyReadDeadline,
}

/// Wraps `router` with load shedding, the listener slots, the query slots
/// and store reserve slots from `gates`, `result_memory` and the timeout
/// (body limits are per endpoint: `routes::registry`).
pub(crate) fn apply<S>(
    router: Router<S>,
    limits: &HttpLimits,
    gates: AdmissionGates,
    result_memory: ResultMemory,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let listeners = ListenerSlots::from_gate(gates.listeners.clone());
    let bounds = Arc::new(Bounds {
        admission: RequestAdmission::new(limits, gates, result_memory),
        listeners,
        body_read: limits.body_read,
    });
    router.layer(from_fn_with_state(bounds, bound))
}

async fn bound(State(bounds): State<Arc<Bounds>>, request: Request, next: Next) -> Response {
    let peer = request.extensions().get::<Peer>().copied();
    let query_string = request.uri().query().map_or(0, str::len);
    let (_slot, budget) = match bounds.admission.admit(peer, query_string) {
        Ok(admitted) => admitted,
        Err(error) => return error.into_response(),
    };
    let progress = BodyProgress::default();
    let waiting_gate = budget.waiting_gate.clone();
    let started = budget.started;
    let mut request =
        request.map(|body| DeadlineBody::wrap(body, bounds.body_read, progress.clone()));
    request.extensions_mut().insert(bounds.listeners.clone());
    request.extensions_mut().insert(progress.clone());
    request.extensions_mut().insert(budget);
    let response = next.run(request);
    within_deadline(&bounds, started, &progress, &waiting_gate, response).await
}

/// `response`, or 504 once the request's time is up
/// ([`BodyProgress::allowed`], which an upload's body moves later).
/// `tokio::time::timeout` takes any wait, however far.
async fn within_deadline(
    bounds: &Bounds,
    started: Instant,
    progress: &BodyProgress,
    waiting_gate: &WaitingGate,
    response: impl Future<Output = Response>,
) -> Response {
    let mut response = std::pin::pin!(response);
    loop {
        let allowed = progress.allowed(bounds.admission.timeout, bounds.body_read);
        let left = allowed.saturating_sub(started.elapsed());
        if left.is_zero() {
            return ApiError::Timeout {
                duration: bounds.admission.timeout,
                gate: waiting_gate.current(),
            }
            .into_response();
        }
        if let Ok(response) = tokio::time::timeout(left, response.as_mut()).await {
            return response;
        }
    }
}
