//! Bifur JSON-RPC 2.0 request dispatch for presence WebSocket connections: enforces the
//! `Unauthenticated` → `Authenticated` typestate, per-socket GCRA rate limits,
//! and server-stamped user identity. Human review: auth.

use liberty_core::DatasetScope;
use liberty_listen::PresenceError;
use liberty_wire::presence::{
    PresenceUnsubscribeParams, RequestId, RpcMethod, RpcMethodError, RpcParseError, RpcRequest,
    close_code, rpc_code,
};

use super::auth::{Authorized, authorize_credentials, parse_authorization};
use super::reply::ReplySink;
use super::session::{AnnounceLimiter, Authed, LoopAction, SocketState};
use crate::admission::PageSlotBudget;
use crate::admission::listener_slot::ListenerSlots;
use crate::routes::data::listen::Reauthorize;
use crate::state::AppState;

/// Parses and dispatches one JSON-RPC 2.0 text frame under the socket's auth
/// typestate (unauthenticated sockets close on any invalid/non-auth frame).
pub(super) async fn handle_text(
    sink: &mut ReplySink<'_>,
    sock_state: &mut SocketState,
    state: &AppState,
    scope: &DatasetScope,
    budget: &PageSlotBudget,
    text: &str,
) -> LoopAction {
    let request = match RpcRequest::parse(text) {
        Ok(req) => req,
        Err(err) => {
            let (code, msg) = match err {
                RpcParseError::ParseError(m) => (rpc_code::PARSE_ERROR, m),
                RpcParseError::InvalidRequest(m) => (rpc_code::INVALID_REQUEST, m),
            };
            return invalid_frame(sink, sock_state, RequestId::Null, code, msg).await;
        }
    };
    let id = request.id.clone().unwrap_or(RequestId::Null);
    let method = match request.decode_method() {
        Ok(method) => method,
        Err(err) => {
            let (code, msg) = match err {
                RpcMethodError::MethodNotFound(n) => {
                    (rpc_code::METHOD_NOT_FOUND, format!("Method not found: {n}"))
                }
                RpcMethodError::InvalidParams(m) => (rpc_code::INVALID_PARAMS, m),
            };
            return invalid_frame(sink, sock_state, id, code, msg).await;
        }
    };
    match sock_state {
        SocketState::Unauthenticated { .. } => {
            handle_unauthenticated(sink, sock_state, state, scope, budget, id, method).await
        }
        SocketState::Authenticated(authed) => {
            handle_authenticated(sink, authed, state, scope, budget, id, method).await
        }
    }
}

async fn invalid_frame(
    sink: &mut ReplySink<'_>,
    sock_state: &mut SocketState,
    id: RequestId,
    code: i32,
    message: impl Into<String>,
) -> LoopAction {
    match sock_state {
        SocketState::Unauthenticated { .. } => {
            error_then_close(
                sink,
                id,
                code,
                message,
                (close_code::BAD_REQUEST, "Bad request"),
                None,
            )
            .await
        }
        SocketState::Authenticated(authed) => {
            sink.reply_error(id, code, message, authed.reauthorize.as_mut())
                .await
        }
    }
}

async fn error_then_close(
    sink: &mut ReplySink<'_>,
    id: RequestId,
    code: i32,
    message: impl Into<String>,
    close: (u16, &'static str),
    reauth: Option<&mut Reauthorize>,
) -> LoopAction {
    if sink.send_error_frame(id, code, message, reauth).await {
        LoopAction::Close(close.0, close.1)
    } else {
        LoopAction::Stop
    }
}

async fn handle_unauthenticated(
    sink: &mut ReplySink<'_>,
    sock_state: &mut SocketState,
    state: &AppState,
    scope: &DatasetScope,
    budget: &PageSlotBudget,
    id: RequestId,
    method: RpcMethod,
) -> LoopAction {
    let RpcMethod::Authorization(params) = method else {
        let close = (close_code::UNAUTHORIZED, "Unauthorized");
        return error_then_close(
            sink,
            id,
            rpc_code::UNAUTHORIZED,
            "Unauthorized",
            close,
            None,
        )
        .await;
    };
    match run_authorization(sink, state, scope, budget, &id, &params.authorization, None).await {
        Ok(authorized) => {
            let Ok(slot) = ListenerSlots::from_gate(state.admission.listeners.clone()).acquire()
            else {
                let close = (1013, "Server overloaded");
                return error_then_close(sink, id, -32603, "Server overloaded", close, None).await;
            };
            // Replacing `Unauthenticated` drops its pending-auth permit immediately.
            let mut authed = Box::new(Authed::new(state, scope.clone(), authorized, slot));
            let action = sink.reply_ok(id, true, authed.reauthorize.as_mut()).await;
            *sock_state = SocketState::Authenticated(authed);
            action
        }
        Err(close) => close,
    }
}

async fn handle_authenticated(
    sink: &mut ReplySink<'_>,
    authed: &mut Authed,
    state: &AppState,
    scope: &DatasetScope,
    budget: &PageSlotBudget,
    id: RequestId,
    method: RpcMethod,
) -> LoopAction {
    match method {
        RpcMethod::Authorization(params) => {
            let reauth = authed.reauthorize.as_mut();
            if let Some(action) =
                check_rate_limit(sink, &authed.limiter, &id, "authorization", reauth).await
            {
                return action;
            }
            let raw = &params.authorization;
            let reauth = authed.reauthorize.as_mut();
            match run_authorization(sink, state, scope, budget, &id, raw, reauth).await {
                Ok(authorized) => {
                    authed.session.switch_user(authorized.user_id).await;
                    authed.reauthorize = authorized.reauthorize;
                    sink.reply_ok(id, true, authed.reauthorize.as_mut()).await
                }
                Err(close) => close,
            }
        }
        RpcMethod::PresenceSubscribe => handle_subscribe(sink, authed, id).await,
        RpcMethod::PresenceUnsubscribe(p) => handle_unsubscribe(sink, authed, id, p).await,
        RpcMethod::PresenceAnnounce(p) => {
            handle_rate_limited(sink, authed, id, "announce", |session| {
                Box::pin(session.announce(p.data.session_id, p.data.locations))
            })
            .await
        }
        RpcMethod::PresenceRollCall(p) => {
            handle_rate_limited(sink, authed, id, "rollCall", |session| {
                Box::pin(session.roll_call(p.session))
            })
            .await
        }
        RpcMethod::PresenceDisconnect(p) => {
            handle_rate_limited(sink, authed, id, "disconnect", |session| {
                Box::pin(async move { session.disconnect_session(&p.session).await })
            })
            .await
        }
    }
}

/// Runs `authorization` RPC verification; on refusal sends the JSON-RPC error
/// frame and returns `Err(LoopAction::Close(..))` (or `Stop` if send failed).
async fn run_authorization(
    sink: &mut ReplySink<'_>,
    state: &AppState,
    scope: &DatasetScope,
    budget: &PageSlotBudget,
    id: &RequestId,
    raw_authorization: &str,
    reauth: Option<&mut Reauthorize>,
) -> Result<Authorized, LoopAction> {
    let result = match parse_authorization(raw_authorization) {
        Ok(creds) => authorize_credentials(state, scope, budget, creds).await,
        Err(refusal) => Err(refusal),
    };
    match result {
        Ok(auth) => Ok(auth),
        Err(refusal) => {
            let (rpc_err, ws_close, msg) = refusal.rpc_and_close();
            Err(error_then_close(sink, id.clone(), rpc_err, msg, (ws_close, msg), reauth).await)
        }
    }
}

async fn handle_subscribe(
    sink: &mut ReplySink<'_>,
    authed: &mut Authed,
    id: RequestId,
) -> LoopAction {
    let reauth = authed.reauthorize.as_mut();
    match authed.session.subscribe() {
        Ok((sub_id, sub)) => {
            authed.subs.push((sub_id.clone(), sub));
            sink.reply_ok(id, sub_id, reauth).await
        }
        Err(err) => sink.reply_presence_err(id, err, reauth).await,
    }
}

async fn handle_unsubscribe(
    sink: &mut ReplySink<'_>,
    authed: &mut Authed,
    id: RequestId,
    params: PresenceUnsubscribeParams,
) -> LoopAction {
    let reauth = authed.reauthorize.as_mut();
    if authed.session.unsubscribe(&params.subscription_id) {
        authed
            .subs
            .retain(|(sid, _)| sid != &params.subscription_id);
        sink.reply_ok(id, true, reauth).await
    } else {
        let code = rpc_code::SUBSCRIPTION_NOT_FOUND;
        sink.reply_error(id, code, "Subscription not found", reauth)
            .await
    }
}

async fn handle_rate_limited<F>(
    sink: &mut ReplySink<'_>,
    authed: &mut Authed,
    id: RequestId,
    kind: &str,
    op: F,
) -> LoopAction
where
    F: for<'s> FnOnce(
        &'s mut liberty_listen::PresenceSession,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), PresenceError>> + Send + 's>,
    >,
{
    if let Some(action) = check_rate_limit(
        sink,
        &authed.limiter,
        &id,
        kind,
        authed.reauthorize.as_mut(),
    )
    .await
    {
        return action;
    }
    let result = op(&mut authed.session).await;
    let reauth = authed.reauthorize.as_mut();
    match result {
        Ok(()) => sink.reply_ok(id, serde_json::Value::Null, reauth).await,
        Err(err) => sink.reply_presence_err(id, err, reauth).await,
    }
}

async fn check_rate_limit(
    sink: &mut ReplySink<'_>,
    limiter: &AnnounceLimiter,
    id: &RequestId,
    kind: &str,
    reauth: Option<&mut Reauthorize>,
) -> Option<LoopAction> {
    if limiter.check().is_ok() {
        return None;
    }
    let msg = format!("Presence {kind} rate limit exceeded");
    Some(
        sink.reply_error(id.clone(), rpc_code::RATE_LIMITED, msg, reauth)
            .await,
    )
}
