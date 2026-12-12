//! A deadline for a whole request body (security audit 2026-12-03, SEC-2):
//! `tower_http`'s `TimeoutBody` restarts its timer at every frame, so a
//! client that trickles one byte at a time never trips it. This body fails
//! once its deadline passes, however steadily the bytes come. The deadline
//! is size-aware ([`BodyReadDeadline`]): `base` from when the body is
//! wrapped, plus `per_mib` for every MiB received, so a large body on a
//! slow but honest link keeps going while a trickled one holds its request
//! slot for about `base`.
//!
//! [`BodyProgress`] shares the bytes received with the request timeout
//! (`bounds`). On an upload route ([`grow_with_body`], set by
//! `BodyLimit::Upload`) the timeout grows by the same allowance, so an
//! upload that streams at an honest rate is not cut off by
//! `request_timeout`; every other route keeps it fixed (Human review:
//! limits).

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;
use liberty_core::BodyReadDeadline;
use tokio::time::{Instant, Sleep, sleep_until};

use crate::admission::body_memory::{BodyGuard, guard_body};

/// The body did not arrive in full in time; extractors answer it 400.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the request body did not arrive within {} ms", .0.as_millis())]
pub(crate) struct BodyReadTimeout(pub(crate) Duration);

/// The bytes of one request body received so far, and whether its route
/// lets them grow the request timeout.
#[derive(Debug, Clone, Default)]
pub(crate) struct BodyProgress(Arc<Progress>);

#[derive(Debug, Default)]
struct Progress {
    received: AtomicUsize,
    grows: AtomicBool,
}

impl BodyProgress {
    /// How long the request may take until its response head: `timeout`,
    /// plus on a growing route the `limits` allowance of the bytes received
    /// so far (saturating, so there is always a limit). O(1).
    pub(crate) fn allowed(&self, timeout: Duration, limits: BodyReadDeadline) -> Duration {
        if !self.0.grows.load(Ordering::Relaxed) {
            return timeout;
        }
        let received = self.0.received.load(Ordering::Relaxed);
        timeout.saturating_add(limits.saturating_allowance(received))
    }

    fn add(&self, bytes: usize) {
        self.0.received.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// The route layer of `BodyLimit::Upload`: the request timeout grows with
/// the body ([`BodyProgress::allowed`]). A request served without the
/// `bounds` layer has no request timeout to grow, and passes unchanged.
pub(crate) async fn grow_with_body(request: Request, next: Next) -> Response {
    if let Some(progress) = request.extensions().get::<BodyProgress>() {
        progress.0.grows.store(true, Ordering::Relaxed);
    }
    next.run(request).await
}

/// Wraps a request body so it fails with [`BodyReadTimeout`] once its
/// size-aware deadline passes.
pub(crate) struct DeadlineBody {
    /// `None` once the allowance outgrew what an `Instant` holds: the
    /// request timeout still bounds the body.
    deadline: Option<Pin<Box<Sleep>>>,
    limits: BodyReadDeadline,
    started: Instant,
    progress: BodyProgress,
}

impl DeadlineBody {
    /// Wraps `inner`, counting what it receives in `progress`; its clock
    /// starts now.
    pub(crate) fn wrap(inner: Body, limits: BodyReadDeadline, progress: BodyProgress) -> Body {
        let started = Instant::now();
        guard_body(
            inner,
            Self {
                deadline: Some(Box::pin(sleep_until(started + limits.base))),
                limits,
                started,
                progress,
            },
        )
    }

    /// Moves the deadline later by the allowance of `bytes` received.
    fn extend(&mut self, bytes: usize) {
        self.progress.add(bytes);
        let Some(deadline) = self.deadline.as_mut() else {
            return;
        };
        match self
            .limits
            .allowance(bytes)
            .and_then(|extra| deadline.deadline().checked_add(extra))
        {
            Some(later) => deadline.as_mut().reset(later),
            None => self.deadline = None,
        }
    }
}

impl BodyGuard for DeadlineBody {
    fn on_data(&mut self, bytes: usize) -> Result<(), axum::BoxError> {
        self.extend(bytes);
        Ok(())
    }

    fn on_pending(&mut self, cx: &mut Context<'_>) -> Poll<axum::BoxError> {
        let started = self.started;
        let Some(deadline) = self.deadline.as_mut() else {
            return Poll::Pending;
        };
        match deadline.as_mut().poll(cx) {
            Poll::Ready(()) => {
                let allowed = deadline.deadline().saturating_duration_since(started);
                Poll::Ready(BodyReadTimeout(allowed).into())
            }
            Poll::Pending => Poll::Pending,
        }
    }
}
