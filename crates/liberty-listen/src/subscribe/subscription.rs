//! [`Subscription`]: one listener's stream of [`Frame`]s: the backfill of
//! a resume, then its live queue. Each queued transaction is expanded into
//! its events only as the stream is polled, and its byte share is released
//! once its last event is out. The stream ends with an [`End`] when the
//! listener was cut off or its dataset halted; dropping it unsubscribes.

use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::stream::{BoxStream, Stream, StreamExt};
use liberty_store::Seq;
use tokio::sync::mpsc;

use crate::core::delivery::Delivery;
use crate::core::slots::Key;
use crate::core::subscriber::Live;
use crate::error::End;
use crate::event::Frame;
use crate::event::encode::{EventSpec, FIRST_EVENT};
use crate::spec::EventShape;
use crate::subscribe::resume::Backfill;
use crate::tail::actor::Command;

/// How a subscription opened (the first event the endpoint sends).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// A new stream: `welcome`; the client refetches.
    Welcome,
    /// A resume from a retained position: `welcomeback`; missed events
    /// follow.
    Welcomeback,
    /// A resume that is not possible (unknown or too old position):
    /// `reset`; the client refetches.
    Reset,
}

/// One listener's events.
pub struct Subscription {
    opening: Opening,
    frames: BoxStream<'static, Result<Frame, End>>,
}

impl Subscription {
    pub(crate) fn new(opening: Opening, source: Source) -> Self {
        let frames = futures_util::stream::unfold(source, |mut source| async move {
            let item = source.next().await?;
            Some((item, source))
        })
        .boxed();
        Self { opening, frames }
    }

    /// How it opened.
    pub fn opening(&self) -> Opening {
        self.opening
    }
}

impl Stream for Subscription {
    type Item = Result<Frame, End>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.frames.poll_next_unpin(cx)
    }
}

/// Where a subscription's events come from.
pub(crate) struct Source {
    pub(crate) shape: EventShape,
    pub(crate) backfill: Option<Backfill>,
    pub(crate) backlog: std::collections::VecDeque<Delivery>,
    pub(crate) live: Live,
    /// Live transactions at or before it were in the backfill.
    pub(crate) skip_through: Seq,
    /// The delivery being expanded and its next match.
    pub(crate) current: Option<(Delivery, usize)>,
    pub(crate) done: bool,
    pub(crate) _registration: Registration,
}

impl Source {
    async fn next(&mut self) -> Option<Result<Frame, End>> {
        if self.done {
            return None;
        }
        loop {
            if let Some(frame) = self.expand() {
                return Some(Ok(frame));
            }
            if let Some(delivery) = self.backlog.pop_front() {
                self.start(delivery);
                continue;
            }
            if let Some(backfill) = &mut self.backfill {
                match backfill.next_page().await {
                    Ok(Some(page)) => self.backlog.extend(page),
                    Ok(None) => self.backfill = None,
                    Err(end) => return self.finish(Some(end)),
                }
                continue;
            }
            match self.live.queue.recv().await {
                Some(delivery) if delivery.txn.seq <= self.skip_through => {}
                Some(delivery) => self.start(delivery),
                None => {
                    let end = self.live.terminal_reason();
                    return self.finish(Some(end));
                }
            }
        }
    }

    /// Expands `delivery` next, from its first event for this subscriber.
    fn start(&mut self, delivery: Delivery) {
        let from = delivery.from;
        self.current = Some((delivery, from));
    }

    /// The next event of the delivery being expanded; drops it (releasing
    /// its byte share) after its last.
    fn expand(&mut self) -> Option<Frame> {
        let (delivery, next) = self.current.as_mut()?;
        let Some(found) = delivery.matches.get(*next) else {
            self.current = None;
            return None;
        };
        let frame = EventSpec {
            txn: &delivery.txn,
            index: found.index,
            shape: self.shape,
            transition: found.transition,
            boundary: found.boundary,
            total: delivery.matches.len(),
            current: *next + FIRST_EVENT,
        }
        .frame();
        *next += 1;
        Some(frame)
    }

    fn finish(&mut self, end: Option<End>) -> Option<Result<Frame, End>> {
        self.done = true;
        end.map(Err)
    }
}

/// Unsubscribes from the tailer when the subscription is dropped.
pub(crate) struct Registration {
    pub(crate) commands: mpsc::UnboundedSender<Command>,
    pub(crate) key: Key,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // A closed tailer has no subscriber left to remove.
        if self.commands.send(Command::Unsubscribe(self.key)).is_err() {
            tracing::trace!("the tailer stopped before its subscriber");
        }
    }
}
