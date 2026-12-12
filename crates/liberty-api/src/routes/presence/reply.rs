//! Bounded WebSocket frame/close reply helpers for Bifur JSON-RPC responses
//! and errors. Every outbound `socket.send` is bounded by [`write_timeout`],
//! graceful shutdown, and (when authenticated) live revocation so a stalled
//! peer can never pin `ListenerSlot` / `presence_pending_auth` or hang shutdown.

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket};
use futures_util::future::select_all;
use liberty_core::PresenceLimits;
use liberty_listen::{PresenceError, PresenceRecv, PresenceSubscription};
use liberty_wire::presence::{
    HEARTBEAT, RequestId, RpcErrorResponse, RpcResponse, close_code, encode_presence_notification,
    rpc_code,
};
use tokio::sync::watch;
use tokio::time::Instant;

use super::session::LoopAction;
use crate::routes::data::listen::{ReauthEnd, Reauthorize};

/// Upper bound on any single outbound presence WebSocket frame write.
pub(super) const PRESENCE_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Effective write timeout for one outbound frame (clamped to `idle_timeout`
/// so tests with tight idle budgets observe fast eviction).
pub(super) fn write_timeout(limits: &PresenceLimits) -> Duration {
    PRESENCE_WRITE_TIMEOUT.min(limits.idle_timeout)
}

/// Resolves once the presence hub signals shutdown (or drops its sender).
pub(super) async fn wait_shutdown(shutdown: &mut watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    if shutdown.wait_for(|closing| *closing).await.is_err() {
        tracing::debug!("presence hub shutdown sender dropped");
    }
}

/// Resolves when `reauthorize` reports token/role revocation or session end.
pub(super) async fn wait_revocation(reauthorize: &mut Option<Reauthorize>) -> ReauthEnd {
    match reauthorize.as_mut() {
        Some(watch) => watch.next_end().await,
        None => std::future::pending().await,
    }
}

async fn wait_revocation_ref(reauthorize: Option<&mut Reauthorize>) -> ReauthEnd {
    match reauthorize {
        Some(watch) => watch.next_end().await,
        None => std::future::pending().await,
    }
}

/// Bounded outbound WebSocket writer for a single presence session.
pub(super) struct ReplySink<'a> {
    socket: &'a mut WebSocket,
    shutdown: &'a mut watch::Receiver<bool>,
    timeout: Duration,
}

impl<'a> ReplySink<'a> {
    pub(super) fn new(
        socket: &'a mut WebSocket,
        shutdown: &'a mut watch::Receiver<bool>,
        timeout: Duration,
    ) -> Self {
        Self {
            socket,
            shutdown,
            timeout,
        }
    }

    pub(super) async fn reply_ok<T: serde::Serialize>(
        &mut self,
        id: RequestId,
        result: T,
        reauth: Option<&mut Reauthorize>,
    ) -> LoopAction {
        let body = match serde_json::to_string(&RpcResponse::ok(id, result)) {
            Ok(json) => json,
            Err(error) => {
                tracing::error!(%error, "serializing presence RPC response failed");
                return LoopAction::Close(1011, "Internal error");
            }
        };
        self.send_text(body, reauth).await
    }

    pub(super) async fn reply_error(
        &mut self,
        id: RequestId,
        code: i32,
        message: impl Into<String>,
        reauth: Option<&mut Reauthorize>,
    ) -> LoopAction {
        match encode_error(id, code, message) {
            Some(body) => self.send_text(body, reauth).await,
            None => LoopAction::Close(1011, "Internal error"),
        }
    }

    /// Sends one error frame before a close; returns `false` when the write
    /// failed, timed out, or was preempted (caller should stop immediately).
    pub(super) async fn send_error_frame(
        &mut self,
        id: RequestId,
        code: i32,
        message: impl Into<String>,
        reauth: Option<&mut Reauthorize>,
    ) -> bool {
        let Some(body) = encode_error(id, code, message) else {
            return true;
        };
        self.send_frame(Message::Text(body.into()), reauth).await
    }

    pub(super) async fn reply_presence_err(
        &mut self,
        id: RequestId,
        error: PresenceError,
        reauth: Option<&mut Reauthorize>,
    ) -> LoopAction {
        let code = match &error {
            PresenceError::TooManySubscriptions { .. }
            | PresenceError::TooManySessions { .. }
            | PresenceError::TooManyLocations { .. }
            | PresenceError::SessionIdTooLong { .. }
            | PresenceError::EventTooLarge { .. } => rpc_code::INVALID_PARAMS,
            PresenceError::Serialize(_) | PresenceError::Transport(_) => -32603,
        };
        self.reply_error(id, code, error.to_string(), reauth).await
    }

    pub(super) async fn send_ping_tick(
        &mut self,
        last_activity: Instant,
        limits: &PresenceLimits,
        mut reauth: Option<&mut Reauthorize>,
    ) -> LoopAction {
        if last_activity.elapsed() >= limits.idle_timeout {
            return LoopAction::Close(1001, "Idle timeout");
        }
        let heartbeat = Message::Text(Utf8Bytes::from_static(HEARTBEAT));
        if !self.send_frame(heartbeat, reauth.as_deref_mut()).await {
            return LoopAction::Stop;
        }
        if !self.send_frame(Message::Ping(Bytes::new()), reauth).await {
            return LoopAction::Stop;
        }
        LoopAction::Continue
    }

    pub(super) async fn send_sub_event(
        &mut self,
        subs: &mut Vec<(String, PresenceSubscription)>,
        idx: usize,
        sub_id: &str,
        recv: PresenceRecv,
        reauth: Option<&mut Reauthorize>,
    ) -> LoopAction {
        match recv {
            PresenceRecv::Event(event_json) => {
                match encode_presence_notification(sub_id, &event_json) {
                    Ok(framed) => self.send_text(framed, reauth).await,
                    Err(error) => {
                        tracing::error!(%error, "encoding presence notification failed");
                        LoopAction::Close(1011, "Internal error")
                    }
                }
            }
            PresenceRecv::Lagged => LoopAction::Close(1008, "Slow consumer"),
            PresenceRecv::Closed => {
                if idx < subs.len() {
                    subs.swap_remove(idx);
                }
                LoopAction::Continue
            }
        }
    }

    async fn send_text(&mut self, body: String, reauth: Option<&mut Reauthorize>) -> LoopAction {
        if self.send_frame(Message::Text(body.into()), reauth).await {
            LoopAction::Continue
        } else {
            LoopAction::Stop
        }
    }

    async fn send_frame(&mut self, msg: Message, reauth: Option<&mut Reauthorize>) -> bool {
        let timed = tokio::time::timeout(self.timeout, self.socket.send(msg));
        tokio::select! {
            biased;
            () = wait_shutdown(self.shutdown) => false,
            _ = wait_revocation_ref(reauth) => false,
            res = timed => match res {
                Ok(Ok(())) => true,
                Ok(Err(error)) => {
                    tracing::debug!(%error, "presence WebSocket send failed");
                    false
                }
                Err(_) => {
                    tracing::debug!(timeout = ?self.timeout, "presence WebSocket send timed out");
                    false
                }
            },
        }
    }
}

/// Sends a final WebSocket close frame within a bounded write timeout so a
/// stalled peer can never hang teardown or server shutdown.
pub(super) async fn send_close(
    socket: &mut WebSocket,
    code: u16,
    reason: &'static str,
    timeout: Duration,
) {
    let frame = CloseFrame {
        code,
        reason: Utf8Bytes::from_static(reason),
    };
    match tokio::time::timeout(timeout, socket.send(Message::Close(Some(frame)))).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::debug!(%error, code, reason, "sending presence close frame failed");
        }
        Err(_) => {
            tracing::debug!(
                ?timeout,
                code,
                reason,
                "sending presence close frame timed out"
            );
        }
    }
}

/// Maps a live revocation/reauthorization termination into its WebSocket close.
pub(super) fn revocation_close(end: &ReauthEnd) -> LoopAction {
    match end {
        ReauthEnd::Refused(_) | ReauthEnd::Changed => {
            LoopAction::Close(close_code::UNAUTHORIZED, "Unauthorized")
        }
        ReauthEnd::Unfollowed | ReauthEnd::Failed => LoopAction::Close(1001, "Reconnect required"),
    }
}

/// Awaits the next event across all active room subscriptions on a socket.
pub(super) async fn next_sub_event(
    subs: &mut [(String, PresenceSubscription)],
) -> (usize, String, PresenceRecv) {
    if subs.is_empty() {
        return std::future::pending().await;
    }
    let futs = subs.iter_mut().map(|(sid, sub)| {
        let sid = sid.clone();
        Box::pin(async move { (sid, sub.recv().await) })
    });
    let ((sid, recv), idx, _) = select_all(futs).await;
    (idx, sid, recv)
}

fn encode_error(id: RequestId, code: i32, message: impl Into<String>) -> Option<String> {
    match serde_json::to_string(&RpcErrorResponse::new(id, code, message)) {
        Ok(json) => Some(json),
        Err(error) => {
            tracing::error!(%error, "serializing presence RPC error failed");
            None
        }
    }
}
