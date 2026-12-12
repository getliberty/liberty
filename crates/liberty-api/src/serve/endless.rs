//! A connection retires an endless response between application events.
//! HTTP frames are smaller than events. The signal must end the outer
//! stream before flattening so the current event drains completely.

use std::{convert::Infallible, sync::Arc};

use axum::body::{Body, Bytes};
use axum::response::Response;
use futures_util::stream::{self, Stream, StreamExt};
use tokio::sync::Notify;

/// The connection owns the retirement signal. Exactly one body receives it.
#[derive(Debug, Clone)]
pub(crate) struct EndlessStream(Arc<Notify>);

impl EndlessStream {
    /// Each event owns its ordered chunks. Retirement stops the next event,
    /// even if the body is idle or its current chunk is under backpressure.
    pub(crate) fn response(events: impl Stream<Item = Vec<Bytes>> + Send + 'static) -> Response {
        let signal = Arc::new(Notify::new());
        let bytes = events
            .take_until(Arc::clone(&signal).notified_owned())
            .flat_map(stream::iter)
            .map(Ok::<_, Infallible>);
        let mut response = Response::new(Body::from_stream(bytes));
        response.extensions_mut().insert(Self(signal));
        response
    }

    /// Retain the permit if a previous event is still being delivered.
    pub(super) fn retire(self) {
        self.0.notify_one();
    }
}
