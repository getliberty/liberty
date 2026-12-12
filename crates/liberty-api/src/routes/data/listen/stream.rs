//! A subscription as SSE events: each [`Frame`] as one `mutation` event
//! (its shared chunks preserved on the `data:` line), and how the
//! stream ends. Human review: an end that loses no event.
//!
//! - A subscriber that fell behind (`End::Lagged`), whose tailer fell
//!   behind history retention (`End::Reset`), whose backfill read failed
//!   (`End::Interrupted`) or whose dataset's log cannot be delivered
//!   (`End::Halted`): the stream closes without `disconnect`, so the
//!   client reconnects with its last event id and resumes or resets.
//! - A filter that fails on a document (`End::Filter`): one
//!   `channelError`, then the end.
//!
//! Each event handed on records its delivery lag
//! (`liberty.listen.delivery_lag`, `telemetry::record_delivery_lag`).

use std::sync::Arc;

use futures_util::stream::{self, StreamExt};
use liberty_core::telemetry::Histogram;
use liberty_listen::{End, Frame, Subscription};
use liberty_wire::ListenEvent;

use super::chunks;
use super::handler::frame;
use super::sse::{self, Event, Events};
use crate::error::{ApiError, BadRequestKind};
use crate::telemetry::{Recorder, record_delivery_lag};

/// The events of `subscription`, until it ends; each records its lag on
/// `recorder`.
pub(super) fn events(subscription: Subscription, recorder: Arc<dyn Recorder>) -> Events {
    map_events(subscription, recorder, |frame| mutation(frame).map(Some))
}

/// Project authorized frames onto an SSE protocol, recording on `recorder`
/// the delivery lag of each frame that becomes an event. Filtering never
/// changes the hub's queue budgets or the handling of an interrupted
/// subscription.
pub(in crate::routes::data) fn map_events(
    subscription: Subscription,
    recorder: Arc<dyn Recorder>,
    project: impl Fn(&Frame) -> Result<Option<Event>, ApiError> + Send + 'static,
) -> Events {
    let state = Some((subscription, recorder, project));
    stream::unfold(state, |state| async move {
        let (mut subscription, recorder, project) = state?;
        loop {
            let last = match subscription.next().await? {
                Ok(frame) => match project(&frame) {
                    Ok(Some(event)) => {
                        let lag = Histogram::ListenDeliveryLag;
                        record_delivery_lag(recorder.as_ref(), lag, frame.committed_at());
                        return Some((event, Some((subscription, recorder, project))));
                    }
                    Ok(None) => continue,
                    Err(error) => failed(&error),
                },
                Err(end) => ended(&end),
            };
            return last.map(|event| (event, None));
        }
    })
    .boxed()
}

/// `frame` as a `mutation` event.
fn mutation(frame: &Frame) -> Result<Event, ApiError> {
    let id = std::str::from_utf8(frame.id())
        .map_err(|error| ApiError::internal(format!("a listener event id: {error}")))?;
    chunks::mutation(frame.event(), id, frame.data()).ok_or_else(sse::invalid_field)
}

/// The last event of a stream that ended with `end`, if any.
fn ended(end: &End) -> Option<Event> {
    let error = match end {
        End::Lagged(cut) => {
            tracing::info!(?cut, "a listener fell behind: closed for it to resume");
            return None;
        }
        End::Reset { after, through } => {
            tracing::warn!(
                after,
                through,
                "a listener fell behind history retention: closed for it to reset"
            );
            return None;
        }
        End::Interrupted(reason) => {
            tracing::warn!(%reason, "a listener's backfill failed: closed for it to resume");
            return None;
        }
        End::Halted(reason) => {
            // Not the client's doing: it reconnects and resumes once the
            // dataset is delivered again (its open is refused meanwhile).
            tracing::error!(%reason, "a listener's dataset halted: closed for it to resume");
            return None;
        }
        End::Filter(reason) => ApiError::BadRequest {
            kind: BadRequestKind::HttpBadRequest,
            description: format!("the listener's filter failed: {reason}"),
        },
    };
    failed(&error)
}

/// One `channelError` for `error`, then the end.
pub(super) fn failed(error: &ApiError) -> Option<Event> {
    match frame(&ListenEvent::ChannelError(error.channel_error())) {
        Ok(event) => Some(event),
        Err(framing) => {
            tracing::error!(%framing, error = ?error.code(), "a listener's last event could not be written");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_listen::{End, FilterFailure, HaltReason, InterruptReason};

    use super::ended;

    #[test]
    fn a_halt_closes_the_stream_without_an_event() {
        let halt = End::Halted(HaltReason::LogGap { after: 1, found: 3 });
        assert!(ended(&halt).is_none());
    }

    #[test]
    fn a_retention_reset_closes_the_stream_without_an_event() {
        let reset = End::Reset {
            after: 1,
            through: 3,
        };
        assert!(ended(&reset).is_none());
    }

    #[test]
    fn interrupted_closes_without_event_and_filter_emits_channel_error() {
        let interrupted = End::Interrupted(InterruptReason::TailerStopped);
        assert!(ended(&interrupted).is_none());

        let filter_end = End::Filter(FilterFailure::MissingBodies("doc-1".parse().unwrap()));
        let event = ended(&filter_end).expect("channelError event");
        let rendered = String::from_utf8(event.iter().flat_map(|c| c.iter().copied()).collect())
            .expect("utf-8 SSE");
        assert!(rendered.contains("event: channelError\n"), "{rendered}");
        assert!(
            rendered.contains("the listener's filter failed: document doc-1 was tested before its bodies were read"),
            "{rendered}"
        );
    }
}
