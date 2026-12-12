//! The cap on open listener streams (`HttpLimits::max_listeners`).
//!
//! A listener's response head is ready at once, so the request cap
//! (`middleware::bounds`) stops counting it; without this cap any caller
//! could hold an unbounded number of streams open. A stream endpoint takes
//! a [`ListenerSlot`] as an extractor (after the credentials, so a bad
//! token is still 401) and moves it into its body with [`ListenerSlot::hold`]:
//! the slot is released when the body is dropped, i.e. when the client
//! disconnects or the stream ends. No slot free: 503 `Overloaded` at once,
//! like the request cap.

use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::Stream;
use futures_util::stream::{BoxStream, StreamExt};
use tokio::sync::OwnedSemaphorePermit;

use super::{AdmissionGate, GateKind};
use crate::error::{ApiError, RequiredExtension};
use crate::extract::from_parts_extractor;

/// The listener slots shared by every request (a request extension
/// inserted by the bounds middleware).
#[derive(Debug, Clone)]
pub(crate) struct ListenerSlots(AdmissionGate);

impl ListenerSlots {
    /// Wraps the server's shared listener [`AdmissionGate`].
    pub(crate) fn from_gate(gate: AdmissionGate) -> Self {
        Self(gate)
    }

    /// A free slot, or `Overloaded`.
    pub(crate) fn acquire(&self) -> Result<ListenerSlot, ApiError> {
        match self.0.try_acquire() {
            Ok(permit) => Ok(ListenerSlot { _permit: permit }),
            // `NoPermits` or `Closed` (never closed): either way no slot.
            Err(refused) => {
                tracing::warn!(%refused, "listener refused: every listener slot is taken");
                Err(ApiError::Overloaded(Some(GateKind::Listeners)))
            }
        }
    }
}

/// One open listener's slot; released when dropped.
#[derive(Debug)]
pub(crate) struct ListenerSlot {
    _permit: OwnedSemaphorePermit,
}

impl ListenerSlot {
    /// `events`, holding this slot until the stream is dropped.
    pub(crate) fn hold<T: Send + 'static>(
        self,
        events: BoxStream<'static, T>,
    ) -> BoxStream<'static, T> {
        Held {
            events,
            _slot: self,
        }
        .boxed()
    }
}

from_parts_extractor!(
    ListenerSlot,
    |parts| match parts.extensions.get::<ListenerSlots>() {
        Some(slots) => slots.acquire(),
        None => Err(ApiError::missing_layer(
            "ListenerSlot",
            RequiredExtension::Bounds,
        )),
    }
);

/// A stream that owns a slot for as long as it lives.
struct Held<T> {
    events: BoxStream<'static, T>,
    _slot: ListenerSlot,
}

impl<T> Stream for Held<T> {
    type Item = T;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        self.events.poll_next_unpin(cx)
    }
}

#[cfg(test)]
mod tests {
    use futures_util::stream;

    use super::*;

    #[test]
    fn a_slot_is_held_until_its_stream_is_dropped() {
        let gate = AdmissionGate::new(super::super::GateKind::Listeners, 1);
        let slots = ListenerSlots::from_gate(gate.clone());
        let held = slots.acquire().unwrap().hold(stream::iter([1]).boxed());
        assert_eq!(gate.in_use(), 1);
        assert!(matches!(
            slots.acquire(),
            Err(ApiError::Overloaded(Some(GateKind::Listeners)))
        ));
        drop(held);
        assert_eq!(gate.in_use(), 0);
        assert!(slots.acquire().is_ok());
    }
}
