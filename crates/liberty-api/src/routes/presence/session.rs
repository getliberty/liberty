//! Per-socket WebSocket transport loop: `Unauthenticated` → `Authenticated`
//! lifecycle, Bifur `"♥"` heartbeats, live revocation, graceful shutdown, and
//! guaranteed RAII `disconnect` cleanup. Human review: auth, concurrency.

use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use governor::clock::DefaultClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use liberty_core::{DatasetScope, PresenceLimits};
use liberty_listen::{PresenceRecv, PresenceSession, PresenceSubscription};
use liberty_wire::presence::close_code;
use tokio::sync::{OwnedSemaphorePermit, watch};
use tokio::time::{Instant, MissedTickBehavior, Sleep};

use super::auth::Authorized;
use super::dispatch::handle_text;
use super::reply::{
    ReplySink, next_sub_event, revocation_close, send_close, wait_revocation, wait_shutdown,
    write_timeout,
};
use crate::admission::PageSlotBudget;
use crate::admission::listener_slot::ListenerSlot;
use crate::routes::data::listen::{ReauthEnd, Reauthorize};
use crate::state::AppState;

pub(super) type AnnounceLimiter = RateLimiter<NotKeyed, InMemoryState, DefaultClock>;

/// Initial authentication state handed from the HTTP upgrade into [`run`].
pub(super) enum InitialAuth {
    Pending(OwnedSemaphorePermit),
    Authorized {
        auth: Box<Authorized>,
        slot: ListenerSlot,
    },
}

pub(super) enum SocketState {
    Unauthenticated {
        deadline: Pin<Box<Sleep>>,
        _pending_permit: OwnedSemaphorePermit,
    },
    Authenticated(Box<Authed>),
}

pub(super) struct Authed {
    pub(super) session: PresenceSession,
    pub(super) reauthorize: Option<Reauthorize>,
    pub(super) limiter: AnnounceLimiter,
    pub(super) subs: Vec<(String, PresenceSubscription)>,
    _slot: ListenerSlot,
}

pub(super) enum LoopAction {
    Continue,
    Close(u16, &'static str),
    Stop,
}

impl Authed {
    pub(super) fn new(
        state: &AppState,
        scope: DatasetScope,
        auth: Authorized,
        slot: ListenerSlot,
    ) -> Self {
        let limits = state.presence.limits();
        Self {
            session: state.presence.open_session(scope, auth.user_id),
            reauthorize: auth.reauthorize,
            limiter: build_limiter(limits),
            subs: Vec::new(),
            _slot: slot,
        }
    }
}

struct LoopCtx<'a> {
    state: &'a AppState,
    scope: &'a DatasetScope,
    budget: &'a PageSlotBudget,
    shutdown: watch::Receiver<bool>,
    ping_ticker: tokio::time::Interval,
    last_activity: Instant,
    limits: PresenceLimits,
}

/// Drives one presence WebSocket from upgrade to clean close, guaranteeing
/// `PresenceSession::close` runs on every exit path.
pub(super) async fn run(
    mut socket: WebSocket,
    state: Arc<AppState>,
    scope: DatasetScope,
    budget: PageSlotBudget,
    initial: InitialAuth,
) {
    let limits = *state.presence.limits();
    let mut sock_state = match initial {
        InitialAuth::Pending(pending_permit) => SocketState::Unauthenticated {
            deadline: Box::pin(tokio::time::sleep(limits.auth_timeout)),
            _pending_permit: pending_permit,
        },
        InitialAuth::Authorized { auth, slot } => {
            SocketState::Authenticated(Box::new(Authed::new(&state, scope.clone(), *auth, slot)))
        }
    };
    let mut ping_ticker = tokio::time::interval(limits.ping_interval);
    ping_ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping_ticker.reset();
    let mut ctx = LoopCtx {
        state: &state,
        scope: &scope,
        budget: &budget,
        shutdown: state.presence.shutdown_signal(),
        ping_ticker,
        last_activity: Instant::now(),
        limits,
    };

    let close_reason = loop {
        let action = match &mut sock_state {
            SocketState::Unauthenticated { .. } => {
                select_unauthenticated(&mut socket, &mut sock_state, &mut ctx).await
            }
            SocketState::Authenticated(_) => {
                select_authenticated(&mut socket, &mut sock_state, &mut ctx).await
            }
        };
        match action {
            LoopAction::Continue => {}
            LoopAction::Close(code, reason) => break Some((code, reason)),
            LoopAction::Stop => break None,
        }
    };

    if let SocketState::Authenticated(authed) = sock_state {
        drop(authed.subs);
        authed.session.close().await;
    }
    if let Some((code, reason)) = close_reason {
        send_close(&mut socket, code, reason, write_timeout(&ctx.limits)).await;
    }
}

async fn select_unauthenticated(
    socket: &mut WebSocket,
    sock_state: &mut SocketState,
    ctx: &mut LoopCtx<'_>,
) -> LoopAction {
    enum Pending {
        Shutdown,
        Timeout,
        Tick,
        Frame(Option<Result<Message, axum::Error>>),
    }
    let SocketState::Unauthenticated { deadline, .. } = sock_state else {
        return LoopAction::Stop;
    };
    let ev = tokio::select! {
        biased;
        () = wait_shutdown(&mut ctx.shutdown) => Pending::Shutdown,
        () = deadline.as_mut() => Pending::Timeout,
        ev = async {
            tokio::select! {
                _ = ctx.ping_ticker.tick() => Pending::Tick,
                frame = socket.recv() => Pending::Frame(frame),
            }
        } => ev,
    };
    let left = deadline
        .deadline()
        .saturating_duration_since(Instant::now());
    let timeout = write_timeout(&ctx.limits).min(left);
    match ev {
        Pending::Shutdown => LoopAction::Close(1001, "Server shutting down"),
        Pending::Timeout => LoopAction::Close(close_code::UNAUTHORIZED, "Authorization timeout"),
        Pending::Tick => {
            ReplySink::new(socket, &mut ctx.shutdown, timeout)
                .send_ping_tick(ctx.last_activity, &ctx.limits, None)
                .await
        }
        Pending::Frame(frame) => handle_frame(socket, sock_state, ctx, frame, timeout).await,
    }
}

async fn select_authenticated(
    socket: &mut WebSocket,
    sock_state: &mut SocketState,
    ctx: &mut LoopCtx<'_>,
) -> LoopAction {
    enum Fair {
        Sub(usize, String, PresenceRecv),
        Tick,
        Frame(Option<Result<Message, axum::Error>>),
    }
    let SocketState::Authenticated(authed) = sock_state else {
        return LoopAction::Stop;
    };
    let (reauth, subs) = (&mut authed.reauthorize, &mut authed.subs);
    let outcome = poll_authenticated(&mut ctx.shutdown, reauth, async {
        tokio::select! {
            (idx, sid, recv) = next_sub_event(subs) => Fair::Sub(idx, sid, recv),
            _ = ctx.ping_ticker.tick() => Fair::Tick,
            frame = socket.recv() => Fair::Frame(frame),
        }
    })
    .await;
    let timeout = write_timeout(&ctx.limits);
    match outcome {
        PollOutcome::Shutdown => LoopAction::Close(1001, "Server shutting down"),
        PollOutcome::Revoked(end) => revocation_close(&end),
        PollOutcome::Fair(Fair::Sub(idx, sid, recv)) => {
            ReplySink::new(socket, &mut ctx.shutdown, timeout)
                .send_sub_event(subs, idx, &sid, recv, reauth.as_mut())
                .await
        }
        PollOutcome::Fair(Fair::Tick) => {
            ReplySink::new(socket, &mut ctx.shutdown, timeout)
                .send_ping_tick(ctx.last_activity, &ctx.limits, reauth.as_mut())
                .await
        }
        PollOutcome::Fair(Fair::Frame(frame)) => {
            handle_frame(socket, sock_state, ctx, frame, timeout).await
        }
    }
}

enum PollOutcome<T> {
    Shutdown,
    Revoked(ReauthEnd),
    Fair(T),
}

/// Strict priority for shutdown and revocation; `fair` polls `Sub`, `Tick`,
/// and `Frame` without bias so room bursts cannot starve heartbeats or RPCs.
async fn poll_authenticated<T>(
    shutdown: &mut watch::Receiver<bool>,
    reauth: &mut Option<Reauthorize>,
    fair: impl std::future::Future<Output = T>,
) -> PollOutcome<T> {
    tokio::select! {
        biased;
        () = wait_shutdown(shutdown) => PollOutcome::Shutdown,
        end = wait_revocation(reauth) => PollOutcome::Revoked(end),
        ev = fair => PollOutcome::Fair(ev),
    }
}

async fn handle_frame(
    socket: &mut WebSocket,
    sock_state: &mut SocketState,
    ctx: &mut LoopCtx<'_>,
    frame: Option<Result<Message, axum::Error>>,
    timeout: Duration,
) -> LoopAction {
    match frame {
        Some(Ok(Message::Text(text))) => {
            ctx.last_activity = Instant::now();
            let mut sink = ReplySink::new(socket, &mut ctx.shutdown, timeout);
            handle_text(
                &mut sink, sock_state, ctx.state, ctx.scope, ctx.budget, &text,
            )
            .await
        }
        Some(Ok(Message::Pong(_))) => {
            if matches!(sock_state, SocketState::Authenticated(_)) {
                ctx.last_activity = Instant::now();
            }
            LoopAction::Continue
        }
        Some(Ok(Message::Ping(_))) => match sock_state {
            // Unauthenticated pings close immediately (prevents ping-flood backpressure DoS).
            SocketState::Unauthenticated { .. } => LoopAction::Stop,
            SocketState::Authenticated(_) => {
                ctx.last_activity = Instant::now();
                LoopAction::Continue
            }
        },
        Some(Ok(Message::Binary(_))) => {
            LoopAction::Close(close_code::BAD_REQUEST, "Binary frames are not supported")
        }
        Some(Ok(Message::Close(_))) | None => LoopAction::Stop,
        Some(Err(error)) => {
            tracing::debug!(%error, "presence WebSocket receive error");
            LoopAction::Stop
        }
    }
}

fn build_limiter(limits: &PresenceLimits) -> AnnounceLimiter {
    let per_sec = NonZeroU32::new(limits.announce_per_second).unwrap_or(NonZeroU32::MIN);
    let burst = NonZeroU32::new(limits.announce_burst).unwrap_or(NonZeroU32::MIN);
    RateLimiter::direct(Quota::per_second(per_sec).allow_burst(burst))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fair_authenticated_select_never_starves_tick_or_frame_while_preserving_shutdown_priority()
     {
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let mut reauth = None;
        let (mut subs, mut ticks, mut frames) = (0usize, 0usize, 0usize);

        for _ in 0..120 {
            let pick = poll_authenticated(&mut shutdown_rx, &mut reauth, async {
                tokio::select! {
                    () = std::future::ready(()) => "sub",
                    () = std::future::ready(()) => "tick",
                    () = std::future::ready(()) => "frame",
                }
            })
            .await;
            match pick {
                PollOutcome::Fair("sub") => subs += 1,
                PollOutcome::Fair("tick") => ticks += 1,
                PollOutcome::Fair("frame") => frames += 1,
                _ => panic!("expected fair branch"),
            }
        }
        assert!(
            subs > 0 && ticks > 0 && frames > 0,
            "({subs}, {ticks}, {frames})"
        );

        shutdown_tx.send_replace(true);
        for _ in 0..20 {
            let pick = poll_authenticated(&mut shutdown_rx, &mut reauth, async {
                tokio::select! {
                    () = std::future::ready(()) => "sub",
                    () = std::future::ready(()) => "tick",
                    () = std::future::ready(()) => "frame",
                }
            })
            .await;
            assert!(matches!(pick, PollOutcome::Shutdown));
        }
    }
}
