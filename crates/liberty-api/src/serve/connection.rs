//! One connection's life: serve it until it closes, shutting it down
//! gracefully (each at most once; the connection then finishes its open
//! requests and closes) when
//!
//! - it has been idle for `connection_idle_timeout`: an idle HTTP/2
//!   connection's graceful shutdown sends GOAWAY and a PING and closes when
//!   the PING is answered; a peer that never answers would keep it open, so
//!   it is dropped `http2_keep_alive_timeout` later (it has no request in
//!   progress);
//! - it reaches `max_connection_age` or `max_requests_per_connection`
//!   (nginx's `keepalive_time` and `keepalive_requests`), which retires it
//!   without cutting a healthy response (review R5 round 5). Its event
//!   streams (listeners) end at their next event boundary and reconnect.
//!   HTTP/1 closes after the current response: it sends `Connection:
//!   close` only when retirement comes before that response's head, and
//!   is never closed hard (the stall and rate rules bound that response).
//!   HTTP/2 sends GOAWAY; its finite response bodies run on under the
//!   stall and rate rules, and once none has been open for
//!   `shutdown_grace` the connection is dropped: what is left then is
//!   small responses a client never takes, sitting in hyper's send buffer
//!   where no stall rule sees them (round 4);
//! - the server shuts down (the server closes what is left, `run.rs`).
//!
//! A connection whose socket or response body stalls for
//! `response_write_stall` ([`Stalls`](super::stall::Stalls)) is dropped,
//! checked every quarter of that limit. Every drop is logged with its
//! [`Dropped`] reason.

use std::fmt::Display;
use std::future::Future;
use std::num::NonZeroU32;
use std::pin::{Pin, pin};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{Instant, Interval, MissedTickBehavior, interval, sleep};

use super::activity::Activity;
use super::stall::Stall;

/// When a connection is let go.
#[derive(Debug, Clone, Copy)]
pub(super) struct Timeouts {
    /// No request in progress for this long: shut down gracefully.
    pub(super) idle: Duration,
    /// An idle connection still open this long after its graceful shutdown
    /// began is dropped.
    pub(super) idle_close: Duration,
    /// A socket or response body stalled this long drops the connection.
    pub(super) stall: Duration,
    /// When the connection is retired.
    pub(super) retire: Retire,
}

/// When a connection is retired, and how long it then has to finish.
#[derive(Debug, Clone, Copy)]
pub(super) struct Retire {
    pub(super) age: Duration,
    pub(super) requests: NonZeroU32,
    pub(super) grace: Duration,
}

/// Why a connection was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dropped {
    /// A stall rule fired.
    Stalled(Stall),
    /// An idle connection did not finish its graceful shutdown.
    IdleShutdownUnfinished,
    /// A retired HTTP/2 connection did not finish within its grace after
    /// its last response body ended.
    RetiredUnfinished(Retired),
}

/// Why a connection was retired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Retired {
    Age,
    Requests,
}

impl std::fmt::Display for Dropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stalled(stall) => write!(f, "{stall} (response_write_stall)"),
            Self::IdleShutdownUnfinished => f.write_str(
                "idle connection did not finish its graceful shutdown (http2_keep_alive_timeout)",
            ),
            Self::RetiredUnfinished(retired) => write!(
                f,
                "{} reached; data still unsent shutdown_grace after the last response body ended",
                match retired {
                    Retired::Age => "max_connection_age",
                    Retired::Requests => "max_requests_per_connection",
                }
            ),
        }
    }
}

/// Drives `connection` to its end. `graceful_shutdown` starts its graceful
/// shutdown; `closing` turns true when the server shuts down.
pub(super) async fn drive<C, E>(
    connection: C,
    graceful_shutdown: fn(Pin<&mut C>),
    activity: Activity,
    timeouts: Timeouts,
    mut closing: watch::Receiver<bool>,
) where
    C: Future<Output = Result<(), E>>,
    E: Display,
{
    let mut connection = pin!(connection);
    let mut idle = pin!(activity.idle(timeouts.idle));
    let mut retiring = pin!(retirement(
        sleep(timeouts.retire.age),
        activity.served(timeouts.retire.requests),
    ));
    // Armed when an idle connection's graceful shutdown begins.
    let mut idle_close = pin!(sleep(Duration::MAX));
    let mut idle_closing = false;
    // Polled once the connection is retired.
    let mut drained = pin!(activity.drained(timeouts.retire.grace));
    let mut retired = None;
    let mut stall_check = stall_check(timeouts.stall);
    let mut shutting_down = false;
    let dropped = loop {
        tokio::select! {
            result = connection.as_mut() => return closed(result),
            () = &mut idle, if !shutting_down => {
                idle_closing = true;
                idle_close.set(sleep(timeouts.idle_close));
            }
            why = &mut retiring, if !shutting_down => {
                retired = Some(why);
                activity.retire();
            }
            signal = closing.wait_for(|closing| *closing), if !shutting_down => server_closing(signal),
            _ = stall_check.tick() => {
                if let Some(stall) = activity.stalls().stalled(timeouts.stall, Instant::now()) {
                    break Dropped::Stalled(stall);
                }
                continue;
            }
            () = &mut idle_close, if idle_closing => break Dropped::IdleShutdownUnfinished,
            () = &mut drained, if retired.is_some() => {
                if let Some(retired) = retired {
                    break Dropped::RetiredUnfinished(retired);
                }
                continue;
            }
        }
        // Every branch that gets here begins the graceful shutdown.
        graceful_shutdown(connection.as_mut());
        shutting_down = true;
    };
    tracing::debug!(reason = %dropped, "connection dropped");
}

/// Why the connection is retired, once `aged` (its age limit) or `served`
/// (its request limit) completes.
async fn retirement(aged: impl Future<Output = ()>, served: impl Future<Output = ()>) -> Retired {
    tokio::select! {
        () = aged => Retired::Age,
        () = served => Retired::Requests,
    }
}

/// The ticks that check for a `stall`: every quarter of it.
fn stall_check(stall: Duration) -> Interval {
    // `interval` refuses a zero period.
    let mut check = interval((stall / 4).max(Duration::from_millis(1)));
    check.set_missed_tick_behavior(MissedTickBehavior::Delay);
    check
}

/// The connection's end. An error is the client's (reset, malformed or
/// late head, preface timeout): the connection is closed, nothing else to
/// do.
fn closed<E: Display>(result: Result<(), E>) {
    if let Err(error) = result {
        tracing::debug!(%error, "connection closed with an error");
    }
}

/// The server shuts down. A dropped sender means the server is gone: shut
/// down too.
fn server_closing<T>(signal: Result<T, watch::error::RecvError>) {
    if let Err(error) = signal {
        tracing::debug!(%error, "the server's shutdown signal is gone");
    }
}
