//! Bearer admission: the management resolver checks the presented
//! credential (a session or robot token, never a data-plane identity such
//! as the dev token) before the handler runs its command. A session bound
//! to a project (handed to an origin it stores) authenticates on that
//! project only, as on the data plane: elsewhere it is unknown credentials
//! (401; decision `2026-12-18-session-admission-fix`).

use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::middleware::Next;
use axum::response::Response;
use liberty_auth::AuthError;
use liberty_manage::{CallContext, RequestId};

use super::answers::resolve_error;
use super::route::Admission;
use super::{ManagementCall, ManagementRoute};
use crate::admission::{peer::Peer, store_slot::StoreSlot};
use crate::error::{ApiError, NotFoundKind, RequiredExtension};
use crate::extract::{credentials, request_project};
use crate::host::HostTarget;
use crate::state::AppState;

pub(in crate::framework) async fn check(
    State((state, route)): State<(Arc<AppState>, ManagementRoute)>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let (mut parts, body) = request.into_parts();
    let bound = route.bind(&parts.method, parts.extensions.get::<HostTarget>())?;
    let management = state
        .management
        .as_ref()
        .ok_or(ApiError::NotFound(NotFoundKind::Route))?;
    let peer = parts
        .extensions
        .get::<Peer>()
        .copied()
        .ok_or_else(|| ApiError::missing_layer("management", RequiredExtension::Connection))?;
    let credentials = credentials(&parts.headers)?;
    let _slot = StoreSlot::from_request_parts(&mut parts, &state).await?;
    let caller = management
        .resolver
        .authenticate(&credentials)
        .await
        .map_err(resolve_error)?;
    if let Some(bound) = caller.bound_project()
        && request_project(&parts)? != Some(bound)
    {
        return Err(AuthError::SessionNotFound.into());
    }
    parts.extensions.insert(ManagementCall {
        bound,
        management: Arc::clone(management),
        context: CallContext::http(caller, RequestId::new(), peer.into()),
        admission: Admission::Bearer,
    });
    Ok(next.run(Request::from_parts(parts, body)).await)
}
