//! [`BodyMemory`]: the bytes request text may hold before any query slot
//! or memory share applies (security audit 2026-12-05,
//! `sec/prebudget-body-params-memory`): a buffered body and its query
//! string, with what parsing them into values makes.
//!
//! One process-wide pool of `HttpLimits::body_memory` bytes ([`BodyPool`]),
//! of which one client address holds at most
//! `HttpLimits::body_memory_per_client` (`peer::table`, review H2; charged
//! first). Each byte a
//! request sends costs [`PARSED_BYTES_PER_TEXT_BYTE`]: its query string
//! when the bounds middleware admits it, and its body frame by frame as
//! [`JsonBody`](crate::extract::JsonBody) buffers it, before the frame is
//! kept. A charge that does not fit is shed at once with 503
//! ([`BodyMemoryFull`]); nothing waits. What a request took is given back
//! when its last [`RequestBudget`](super::RequestBudget) is dropped: the
//! parsed values live inside the handler, which ends before the response
//! head is sent (a listener's stream keeps no charge: it holds only its
//! listener slot). A request that did not
//! come through the bounds middleware has no budget and only the
//! endpoint's body limit bounds it. One `try_acquire` per frame.

use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use hyper::body::{Body as _, Frame, SizeHint};
use liberty_core::HttpLimits;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::peer::{Peer, PeerPermit, PeerTable};

/// What one byte of request text may cost once parsed (its one home:
/// `HttpLimits::PARSED_BYTES_PER_TEXT_BYTE`).
const PARSED_BYTES_PER_TEXT_BYTE: usize = HttpLimits::PARSED_BYTES_PER_TEXT_BYTE;

/// The request text no request may add to: the pool is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the server holds as much request text as it may; retry later")]
pub(crate) struct BodyMemoryFull;

/// The process-wide pool, and what each client address may hold of it
/// (review H2: a part, so one client cannot take it all once the pool
/// holds more than one largest request).
#[derive(Debug, Clone)]
pub(crate) struct BodyPool {
    pool: Arc<Semaphore>,
    peers: PeerTable,
}

impl BodyPool {
    /// A pool of `bytes`, `per_client` of it per address
    /// (`HttpLimits::body_memory`, `HttpLimits::body_memory_per_client`).
    pub(crate) fn new(bytes: usize, per_client: usize) -> Self {
        let bytes = bytes.min(Semaphore::MAX_PERMITS);
        Self {
            pool: Arc::new(Semaphore::new(bytes)),
            peers: PeerTable::new(per_client.min(bytes)),
        }
    }

    /// The pool `limits` describe.
    pub(crate) fn of(limits: &HttpLimits) -> Self {
        Self::new(limits.body_memory, limits.body_memory_per_client)
    }

    /// A pool that never refuses, for test budgets built outside the
    /// bounds middleware.
    #[cfg(test)]
    pub(crate) fn unbounded() -> Self {
        Self::new(usize::MAX, usize::MAX)
    }
}

/// What one request (from `peer`, when known) has taken of a [`BodyPool`].
#[derive(Debug, Clone)]
pub(crate) struct BodyMemory {
    pool: BodyPool,
    peer: Option<Peer>,
    held: Arc<Mutex<Held>>,
}

/// The permits a request holds: of the pool, and of its address's share.
#[derive(Debug, Default)]
struct Held {
    pool: Option<OwnedSemaphorePermit>,
    peer: Option<PeerPermit>,
}

impl BodyMemory {
    /// A request's share of `pool`, holding nothing yet.
    pub(crate) fn for_request(pool: &BodyPool, peer: Option<Peer>) -> Self {
        Self {
            pool: pool.clone(),
            peer,
            held: Arc::default(),
        }
    }

    /// Takes what `text_bytes` of request text cost, for as long as this
    /// request holds its budget.
    pub(crate) fn charge(&self, text_bytes: usize) -> Result<(), BodyMemoryFull> {
        let cost = text_bytes
            .checked_mul(PARSED_BYTES_PER_TEXT_BYTE)
            .and_then(|cost| u32::try_from(cost).ok())
            .ok_or(BodyMemoryFull)?;
        if cost == 0 {
            return Ok(());
        }
        // The address's share first, then the pool; a failure gives back
        // what this charge took.
        let charged = self
            .pool
            .peers
            .try_charge(&self.pool.pool, self.peer, cost)
            .ok_or(BodyMemoryFull)?;
        // The lock guards only the merges; a panic cannot break them.
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        match held.pool.as_mut() {
            Some(held) => held.merge(charged.pool),
            None => held.pool = Some(charged.pool),
        }
        if let Some(peer) = charged.peer {
            match held.peer.as_mut() {
                Some(held) => held.merge(peer),
                None => held.peer = Some(peer),
            }
        }
        Ok(())
    }

    /// `body`, charging each data frame before it passes on; a frame that
    /// does not fit fails the body with [`BodyMemoryFull`].
    pub(crate) fn meter(&self, body: Body) -> Body {
        guard_body(body, self.clone())
    }

    /// Bytes no request holds now.
    #[cfg(test)]
    pub(crate) fn available(&self) -> usize {
        self.pool.pool.available_permits()
    }
}

/// Per-frame guard applied while streaming an incoming [`Body`].
///
/// Shared by [`BodyMemory`] (request text budget) and
/// [`DeadlineBody`](crate::middleware::body_deadline::DeadlineBody) (whole-body
/// read deadline) so the `hyper::body::Body` forwarding lives once.
pub(crate) trait BodyGuard: Unpin {
    /// Called before each incoming data frame of `bytes` is yielded.
    fn on_data(&mut self, bytes: usize) -> Result<(), axum::BoxError>;

    /// Called when the inner body is `Poll::Pending`; returning `Poll::Ready`
    /// terminates the stream with that error.
    fn on_pending(&mut self, _cx: &mut Context<'_>) -> Poll<axum::BoxError> {
        Poll::Pending
    }
}

/// Wraps `inner` with `guard`.
pub(crate) fn guard_body<G: BodyGuard + Send + 'static>(inner: Body, guard: G) -> Body {
    Body::new(GuardedBody { inner, guard })
}

impl BodyGuard for BodyMemory {
    fn on_data(&mut self, bytes: usize) -> Result<(), axum::BoxError> {
        self.charge(bytes).map_err(Into::into)
    }
}

struct GuardedBody<G> {
    inner: Body,
    guard: G,
}

impl<G: BodyGuard> GuardedBody<G> {
    fn poll_next(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::BoxError>>> {
        match Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(frame) => {
                if let Some(Ok(frame)) = &frame
                    && let Some(data) = frame.data_ref()
                    && let Err(error) = self.guard.on_data(data.len())
                {
                    return Poll::Ready(Some(Err(error)));
                }
                Poll::Ready(frame.map(|frame| frame.map_err(Into::into)))
            }
            Poll::Pending => match self.guard.on_pending(cx) {
                Poll::Ready(error) => Poll::Ready(Some(Err(error))),
                Poll::Pending => Poll::Pending,
            },
        }
    }
}

impl<G: BodyGuard> hyper::body::Body for GuardedBody<G> {
    type Data = Bytes;
    type Error = axum::BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.get_mut().poll_next(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_costs_its_parsed_size_until_the_request_lets_go() {
        let pool = BodyPool::new(10 * PARSED_BYTES_PER_TEXT_BYTE, usize::MAX);
        let first = BodyMemory::for_request(&pool, None);
        first.charge(4).unwrap();
        first.charge(4).unwrap();
        let second = BodyMemory::for_request(&pool, None);
        assert_eq!(second.charge(4), Err(BodyMemoryFull));
        second.charge(2).unwrap();
        drop(first);
        assert_eq!(second.available(), 8 * PARSED_BYTES_PER_TEXT_BYTE);
    }

    #[tokio::test]
    async fn a_body_past_the_pool_fails_before_it_is_kept() {
        let pool = BodyPool::new(10 * PARSED_BYTES_PER_TEXT_BYTE, usize::MAX);
        let memory = BodyMemory::for_request(&pool, None);
        let error = axum::body::to_bytes(memory.meter(Body::from("x".repeat(11))), usize::MAX)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("request text"), "{error}");
        assert_eq!(memory.available(), 10 * PARSED_BYTES_PER_TEXT_BYTE);
    }

    /// Review H2: one address holds at most its part of the pool, so
    /// another still gets its text in.
    #[test]
    fn one_address_takes_at_most_its_part() {
        let pool = BodyPool::new(
            40 * PARSED_BYTES_PER_TEXT_BYTE,
            10 * PARSED_BYTES_PER_TEXT_BYTE,
        );
        let peer = |last| Some(Peer::of(std::net::IpAddr::from([10, 0, 0, last])));
        let one = BodyMemory::for_request(&pool, peer(1));
        one.charge(10).unwrap();
        let again = BodyMemory::for_request(&pool, peer(1));
        assert_eq!(again.charge(1), Err(BodyMemoryFull));
        let other = BodyMemory::for_request(&pool, peer(2));
        other.charge(10).unwrap();
        drop(one);
        again.charge(10).unwrap();
        assert_eq!(other.available(), 20 * PARSED_BYTES_PER_TEXT_BYTE);
    }
}
