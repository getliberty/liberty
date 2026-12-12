//! [`Activity`]: the requests of one connection: how many are in progress,
//! so the connection can be shut down once it has had none for
//! `connection_idle_timeout` (HTTP/2 has no idle timeout of its own; review
//! round 1 of SEC-2), and how many it has served, so it can be retired
//! after `max_requests_per_connection` (review R5 round 4), and which
//! protocol it speaks, so retiring it closes an HTTP/2 connection only
//! once its response bodies have ended (round 5), and whether it is
//! retiring, which ends its [`EndlessStream`] responses (listeners) at an
//! event boundary so they reconnect elsewhere. A request is in progress from
//! when hyper hands it to the service until its response body ends or is
//! dropped, so an open listener stream keeps its connection until then.
//!
//! The response body is wrapped in [`Tracked`], which also records for
//! [`Stalls`] how the client takes it and enforces `min_response_rate`.
//!
//! One `watch` channel per connection; a request costs two
//! `send_modify` calls (an uncontended lock each) and one boxed body.

use std::future::Future;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use liberty_core::MinDataRate;
use tokio::sync::watch;

use super::body::Tracked;
use super::endless::EndlessStream;
use super::stall::{CompletionDeadline, Stalls};

/// The requests of one connection, and their response bodies.
#[derive(Clone)]
pub(super) struct Activity {
    counts: Arc<watch::Sender<Counts>>,
    stalls: Stalls,
    rate: Option<MinDataRate>,
}

/// Requests in progress, requests begun, the connection's protocol (from
/// its first request), and whether it is retiring.
#[derive(Clone, Copy, Default)]
struct Counts {
    open: usize,
    served: u32,
    protocol: Option<Protocol>,
    retiring: bool,
}

/// Completes once the connection retires.
pub(super) type Retiring = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The protocol a connection speaks, as its requests show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Protocol {
    /// HTTP/1.x: one response at a time; retiring it ends the connection
    /// after that response (`Connection: close`).
    Http1,
    /// HTTP/2: many streams; data a client never takes can stay in hyper's
    /// send buffer after its body ended.
    Http2,
}

impl From<http::Version> for Protocol {
    fn from(version: http::Version) -> Self {
        if version == http::Version::HTTP_2 {
            Self::Http2
        } else {
            Self::Http1
        }
    }
}

/// One request in progress; dropping it ends the request.
pub(super) struct InProgress {
    counts: Arc<watch::Sender<Counts>>,
    stalls: Stalls,
    rate: Option<MinDataRate>,
}

impl Activity {
    /// The activity of a new connection whose responses must be taken at
    /// `rate` (`None`: no minimum rate).
    pub(super) fn new(rate: Option<MinDataRate>) -> Self {
        Self {
            counts: Arc::new(watch::Sender::new(Counts::default())),
            stalls: Stalls::new(),
            rate,
        }
    }

    /// A request over `version` starts.
    pub(super) fn begin(&self, version: http::Version) -> InProgress {
        self.counts.send_modify(|counts| {
            counts.open += 1;
            counts.served = counts.served.saturating_add(1);
            if counts.protocol.is_none() {
                counts.protocol = Some(version.into());
            }
        });
        InProgress {
            counts: Arc::clone(&self.counts),
            stalls: self.stalls.clone(),
            rate: self.rate,
        }
    }

    /// The connection's socket and response bodies.
    pub(super) fn stalls(&self) -> &Stalls {
        &self.stalls
    }

    /// Completes once no request has been in progress for `timeout`.
    pub(super) async fn idle(&self, timeout: Duration) {
        let mut counts = self.counts.subscribe();
        loop {
            // `self` holds the sender, so these waits cannot fail; if one
            // did, the connection counts as idle (a graceful shutdown).
            if counts.wait_for(|counts| counts.open == 0).await.is_err() {
                return;
            }
            // Any change (even a request that began and ended between two
            // polls) restarts the clock.
            tokio::select! {
                () = tokio::time::sleep(timeout) => return,
                changed = counts.changed() => if changed.is_err() {
                    return;
                },
            }
        }
    }

    /// The connection retires: its event streams end at their next event
    /// boundary.
    pub(super) fn retire(&self) {
        self.counts.send_modify(|counts| counts.retiring = true);
    }

    /// After a retiring connection's graceful shutdown began: completes
    /// once no response body has been open for `grace` (what is left then
    /// is data hyper holds for a client that does not take it), and never
    /// on HTTP/1, whose one response the stall and rate rules bound and
    /// after which hyper closes the connection itself. Event streams end
    /// at retirement, so only finite bodies are waited for.
    pub(super) async fn drained(&self, grace: Duration) {
        if self.counts.borrow().protocol == Some(Protocol::Http1) {
            std::future::pending::<()>().await;
        }
        self.idle(grace).await;
    }

    /// Completes once `max` requests have begun.
    pub(super) async fn served(&self, max: NonZeroU32) {
        let mut counts = self.counts.subscribe();
        // `self` holds the sender, so this wait cannot fail; if it did, the
        // connection is retired (a graceful shutdown).
        if counts
            .wait_for(|counts| counts.served >= max.get())
            .await
            .is_err()
        {
            tracing::debug!("the request count of a connection is gone");
        }
    }
}

impl InProgress {
    /// Keeps the request in progress until `response`'s body ends or is
    /// dropped.
    pub(super) fn until_body_ends(
        self,
        mut response: http::Response<Body>,
    ) -> http::Response<Body> {
        let registration = self.stalls.register();
        if let Some(deadline) = CompletionDeadline::of(&response) {
            self.stalls.finish_by(deadline);
        }
        let rate = self.rate;
        let retiring = response
            .extensions_mut()
            .remove::<EndlessStream>()
            .map(|stream| self.retiring(stream));
        let usage = response
            .extensions_mut()
            .remove::<crate::telemetry::ResponseUsage>();
        response.map(|inner| {
            Body::new(Tracked::new(
                inner,
                registration,
                rate,
                retiring,
                self,
                usage,
            ))
        })
    }

    /// Completes once the connection retires.
    fn retiring(&self, stream: EndlessStream) -> Retiring {
        let mut counts = self.counts.subscribe();
        Box::pin(async move {
            // The request holds the sender, so this wait cannot fail; if it
            // did, the stream ends as if retired (it reconnects).
            if counts.wait_for(|counts| counts.retiring).await.is_err() {
                tracing::debug!("the retirement signal of a connection is gone");
            }
            stream.retire();
        })
    }
}

impl Drop for InProgress {
    fn drop(&mut self) {
        self.counts.send_modify(|counts| counts.open -= 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Duration = Duration::from_millis(50);

    // Paused time: the clock moves only when every task waits, so these
    // do not depend on the machine's load.
    #[tokio::test(start_paused = true)]
    async fn a_connection_is_idle_only_without_open_requests() {
        let activity = Activity::new(None);
        let response = activity
            .begin(http::Version::HTTP_11)
            .until_body_ends(http::Response::new(Body::empty()));
        let idle = activity.idle(IDLE);
        tokio::pin!(idle);
        // An open response body (a listener stream) keeps the connection.
        let waited = tokio::time::timeout(IDLE * 10, idle.as_mut()).await;
        assert!(waited.is_err());
        drop(response);
        tokio::time::timeout(IDLE * 2, idle).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_restarts_the_idle_clock() {
        let activity = Activity::new(None);
        let idle = activity.idle(IDLE);
        tokio::pin!(idle);
        assert!(tokio::time::timeout(IDLE / 2, idle.as_mut()).await.is_err());
        drop(activity.begin(http::Version::HTTP_11));
        let waited = tokio::time::timeout(IDLE * 3 / 4, idle.as_mut()).await;
        assert!(waited.is_err());
        tokio::time::timeout(IDLE, idle).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn an_http2_connection_drains_after_its_last_body_and_http1_never() {
        let http2 = Activity::new(None);
        let response = http2
            .begin(http::Version::HTTP_2)
            .until_body_ends(http::Response::new(Body::empty()));
        let drained = http2.drained(IDLE);
        tokio::pin!(drained);
        // An open body (a healthy download) holds the grace back.
        let waited = tokio::time::timeout(IDLE * 10, drained.as_mut()).await;
        assert!(waited.is_err());
        drop(response);
        tokio::time::timeout(IDLE * 2, drained).await.unwrap();
        let http1 = Activity::new(None);
        drop(http1.begin(http::Version::HTTP_11));
        let waited = tokio::time::timeout(IDLE * 10, http1.drained(IDLE)).await;
        assert!(waited.is_err());
    }

    /// An event stream that never ends on its own.
    fn event_stream() -> http::Response<Body> {
        let events = futures_util::stream::pending::<Result<axum::body::Bytes, std::io::Error>>();
        http::Response::builder()
            .header(http::header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(events))
            .unwrap()
    }

    #[tokio::test]
    async fn retirement_drains_the_whole_event_before_ending_either_protocol() {
        use super::super::body::MAX_CHUNK;
        use axum::body::Bytes;

        for version in [http::Version::HTTP_11, http::Version::HTTP_2] {
            for retire_after in [1, 2] {
                let activity = Activity::new(None);
                let parts = vec![
                    Bytes::from_static(b"event: mutation\nid: txn#doc\ndata: "),
                    Bytes::from(vec![b'x'; MAX_CHUNK + 7]),
                    Bytes::from_static(b"\n\n"),
                ];
                let expected = parts.concat();
                let events = futures_util::stream::iter([parts.clone(), parts]);
                let response = EndlessStream::response(events);
                let mut body = activity
                    .begin(version)
                    .until_body_ends(response)
                    .into_body();
                let mut received = Vec::new();
                let mut frames = 0;
                while let Some(frame) = next_frame(&mut body).await {
                    received.extend_from_slice(&frame.unwrap().into_data().unwrap());
                    frames += 1;
                    if frames == retire_after {
                        activity.retire();
                    }
                }
                assert_eq!(
                    received.len(),
                    expected.len(),
                    "{version:?} after {retire_after}"
                );
                assert_eq!(received, expected);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_endless_stream_ends_when_its_connection_retires() {
        let activity = Activity::new(None);
        let response = EndlessStream::response(futures_util::stream::pending());
        let mut body = activity
            .begin(http::Version::HTTP_2)
            .until_body_ends(response)
            .into_body();
        let waited = tokio::time::timeout(IDLE * 10, next_frame(&mut body)).await;
        assert!(waited.is_err());
        activity.retire();
        let ended = tokio::time::timeout(IDLE, next_frame(&mut body))
            .await
            .unwrap();
        assert!(ended.is_none());
        // hyper drops an ended body, which ends the request: only finite
        // bodies hold the drain.
        drop(body);
        tokio::time::timeout(IDLE * 2, activity.drained(IDLE))
            .await
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn an_unmarked_event_stream_is_finite_and_not_ended_at_retirement() {
        let activity = Activity::new(None);
        let mut body = activity
            .begin(http::Version::HTTP_2)
            .until_body_ends(event_stream())
            .into_body();
        activity.retire();
        let waited = tokio::time::timeout(IDLE * 10, next_frame(&mut body)).await;
        assert!(waited.is_err(), "ended at retirement");
    }

    #[tokio::test(start_paused = true)]
    async fn the_request_count_completes_at_the_maximum() {
        let activity = Activity::new(None);
        let max = NonZeroU32::new(2).unwrap();
        let served = activity.served(max);
        tokio::pin!(served);
        drop(activity.begin(http::Version::HTTP_11));
        let waited = tokio::time::timeout(IDLE, served.as_mut()).await;
        assert!(waited.is_err());
        drop(activity.begin(http::Version::HTTP_11));
        tokio::time::timeout(IDLE, served).await.unwrap();
    }

    async fn next_frame(
        body: &mut Body,
    ) -> Option<Result<hyper::body::Frame<axum::body::Bytes>, axum::Error>> {
        use hyper::body::Body as _;
        std::future::poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx)).await
    }
}
