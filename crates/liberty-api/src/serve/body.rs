//! [`Tracked`]: the response body the connection sends. It keeps its
//! request in progress until it ends ([`InProgress`]), hands hyper at most
//! [`MAX_CHUNK`] bytes per frame, and records for
//! [`Stalls`](super::stall::Stalls) which frames hyper took (review R5
//! round 3, N3).
//!
//! hyper asks for the next frame only once it has taken the last one (into
//! the HTTP/2 stream's window, or HTTP/1's write buffer), so a poll after a
//! frame means that frame was taken. A large frame would be taken whole
//! into hyper's send buffer, where a slow client could pin it unwatched;
//! chunks keep "taken" within one chunk of what the client received.
//! Splitting is zero-copy (`Bytes::split_to`).
//!
//! Each poll also checks `min_response_rate`: a body taken too slowly fails
//! with [`TooSlow`], so hyper resets only its HTTP/2 stream (an HTTP/1
//! connection, which has one response at a time, closes). A stream that is
//! never polled again is the stall rule's ([`Stalls`](super::stall::Stalls)).
//!
//! An [`EndlessStream`](super::EndlessStream) (a listener) never ends on
//! its own. Signal retirement but let the stream finish the event it
//! started. One event can span several HTTP frames.

use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use hyper::body::{Frame, SizeHint};
use liberty_core::MinDataRate;

use super::activity::{InProgress, Retiring};
use super::stall::Registration;

/// The most bytes handed to hyper in one frame: HTTP/2's default frame
/// size, so a chunk is about one frame on the wire.
pub(crate) const MAX_CHUNK: usize = 16 << 10;

/// A response body as the connection sends it.
pub(super) struct Tracked {
    inner: Body,
    /// What is left of the last data frame of `inner`.
    rest: Bytes,
    /// The size of the frame handed to hyper last, until hyper asks for
    /// the next one.
    handed: Option<u64>,
    registration: Registration,
    /// The minimum rate (`None`: none is enforced).
    rate: Option<MinDataRate>,
    /// For an endless stream: completes when the connection retires, which
    /// ends the stream.
    retiring: Option<Retiring>,
    usage: Option<crate::telemetry::ResponseUsage>,
    _request: InProgress,
}

/// A response body taken below `min_response_rate`: the error that ends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TooSlow;

impl std::fmt::Display for TooSlow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the client took the response below min_response_rate")
    }
}

impl std::error::Error for TooSlow {}

impl Tracked {
    pub(super) fn new(
        inner: Body,
        registration: Registration,
        rate: Option<MinDataRate>,
        retiring: Option<Retiring>,
        request: InProgress,
        usage: Option<crate::telemetry::ResponseUsage>,
    ) -> Self {
        Self {
            inner,
            rest: Bytes::new(),
            handed: None,
            registration,
            rate,
            retiring,
            usage,
            _request: request,
        }
    }

    /// Notify once and continue polling the body until the event boundary.
    fn signal_retirement(&mut self, cx: &mut Context<'_>) {
        if let Some(retiring) = self.retiring.as_mut()
            && retiring.as_mut().poll(cx).is_ready()
        {
            self.retiring = None;
        }
    }

    /// The next chunk of `rest`, recorded as handed over.
    fn next_chunk(&mut self) -> Frame<Bytes> {
        let chunk = self.rest.split_to(self.rest.len().min(MAX_CHUNK));
        self.hand(chunk.len());
        Frame::data(chunk)
    }

    fn hand(&mut self, bytes: usize) {
        // usize is at most 64 bits on every supported target.
        if let Some(usage) = &mut self.usage {
            usage.hand(bytes as u64);
        }
        self.handed = Some(bytes as u64);
        self.registration.produced();
    }
}

impl hyper::body::Body for Tracked {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if let Some(bytes) = this.handed.take() {
            this.registration.taken(bytes);
        }
        if this
            .rate
            .is_some_and(|rate| this.registration.too_slow(rate))
        {
            tracing::debug!(rule = %TooSlow, "a response is ended");
            this.registration.idle();
            return Poll::Ready(Some(Err(axum::Error::new(TooSlow))));
        }
        if !this.rest.is_empty() {
            return Poll::Ready(Some(Ok(this.next_chunk())));
        }
        this.signal_retirement(cx);
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => match frame.into_data() {
                Ok(data) => {
                    this.rest = data;
                    Poll::Ready(Some(Ok(this.next_chunk())))
                }
                // Trailers: nothing to split.
                Err(frame) => {
                    this.hand(0);
                    Poll::Ready(Some(Ok(frame)))
                }
            },
            // Ended, failed, or waiting on its own data: nothing waits for
            // the client.
            other => {
                this.registration.idle();
                other
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty() && self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        let inner = self.inner.size_hint();
        let rest = self.rest.len() as u64;
        let mut hint = SizeHint::new();
        if let Some(upper) = inner.upper() {
            hint.set_upper(upper.saturating_add(rest));
        }
        hint.set_lower(inner.lower().saturating_add(rest));
        hint
    }
}

#[cfg(test)]
mod tests {
    use hyper::body::Body as _;

    use super::super::activity::Activity;
    use super::*;

    #[tokio::test]
    async fn a_large_body_is_handed_over_in_chunks() {
        let activity = Activity::new(None);
        let text = vec![7_u8; MAX_CHUNK * 2 + 5];
        let body = Tracked::new(
            Body::from(text.clone()),
            activity.stalls().register(),
            None,
            None,
            activity.begin(http::Version::HTTP_11),
            None,
        );
        assert_eq!(body.size_hint().exact(), Some(text.len() as u64));
        let mut body = body;
        let mut sizes = Vec::new();
        let mut received = Vec::new();
        while let Some(frame) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await
        {
            let data = frame.unwrap().into_data().unwrap();
            sizes.push(data.len());
            received.extend_from_slice(&data);
        }
        assert_eq!(sizes, [MAX_CHUNK, MAX_CHUNK, 5]);
        assert_eq!(received, text);
        assert!(body.is_end_stream());
    }

    // Paused time: the rate depends only on the clock.
    #[tokio::test(start_paused = true)]
    async fn a_body_taken_below_the_rate_fails_when_polled() {
        let rate = MinDataRate {
            bytes_per_second: std::num::NonZeroU64::new(MAX_CHUNK as u64).unwrap(),
            grace: std::time::Duration::from_secs(1),
        };
        let activity = Activity::new(None);
        let mut body = Tracked::new(
            Body::from(vec![1_u8; MAX_CHUNK * 8]),
            activity.stalls().register(),
            Some(rate),
            None,
            activity.begin(http::Version::HTTP_11),
            None,
        );
        // One chunk per second keeps the rate.
        for _ in 0..3 {
            assert!(next(&mut body).await.unwrap().is_ok());
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
        }
        // Then one in three seconds does not.
        tokio::time::advance(std::time::Duration::from_secs(2)).await;
        let error = next(&mut body).await.unwrap().unwrap_err();
        assert!(error.to_string().contains("min_response_rate"), "{error}");
    }

    async fn next(body: &mut Tracked) -> Option<Result<Frame<Bytes>, axum::Error>> {
        std::future::poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx)).await
    }
}
