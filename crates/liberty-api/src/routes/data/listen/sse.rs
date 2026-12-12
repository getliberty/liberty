//! Only emit idle comments between complete events. Flattening after the
//! timeout lets HTTP backpressure pause any chunk without splitting an
//! event with a keep-alive or polling the subscription for the next one.

use std::{convert::Infallible, time::Duration};

use axum::body::{Body, Bytes};
use axum::response::{IntoResponse, Response};
use futures_util::stream::{self, BoxStream, StreamExt};
use http::header::{CACHE_CONTROL, CONTENT_TYPE};

use super::chunks;
use crate::error::ApiError;
use crate::serve::EndlessStream;

pub(in crate::routes) type Event = Vec<Bytes>;
pub(in crate::routes) type Events = BoxStream<'static, Event>;

/// Opening events followed by the subscription's event stream.
pub(in crate::routes) type Opened = (Vec<Event>, Events);

pub(in crate::routes::data) fn json(
    name: &str,
    id: Option<&str>,
    data: &str,
) -> Result<Event, ApiError> {
    let mut text = chunks::prefix(name, id)
        .filter(|_| !data.contains(['\n', '\r']))
        .ok_or_else(invalid_field)?;
    text.reserve(data.len() + 2);
    text.push_str(data);
    text.push_str("\n\n");
    Ok(vec![Bytes::from(text)])
}

pub(super) fn invalid_field() -> ApiError {
    ApiError::internal("invalid listener event field".to_owned())
}

pub(super) fn preamble(spaces: usize) -> Event {
    vec![Bytes::from(format!(": {}\n\n", " ".repeat(spaces)))]
}

fn with_idle(events: Events, interval: Duration) -> impl futures_util::Stream<Item = Event> {
    stream::unfold(events, move |mut events| async move {
        let next = tokio::select! {
            biased;
            event = events.next() => event?,
            () = tokio::time::sleep(interval) => vec![Bytes::from_static(b":\n\n")],
        };
        Some((next, events))
    })
}

pub(super) fn response(events: Events, interval: Duration) -> Response {
    headers(EndlessStream::response(with_idle(events, interval)))
}

/// A refused subscription carries just one event. Send it even on a
/// retiring connection.
pub(super) fn refusal(event: Event) -> Response {
    let chunks = stream::iter(event).map(Ok::<_, Infallible>);
    headers(Response::new(Body::from_stream(chunks)))
}

fn headers(response: Response) -> Response {
    let headers = [
        (CONTENT_TYPE, "text/event-stream"),
        (CACHE_CONTROL, "no-cache"),
    ];
    (headers, response).into_response()
}

#[cfg(test)]
mod tests {
    use axum::body::{Bytes, to_bytes};
    use axum::response::{IntoResponse, Sse, sse::Event};
    use futures_util::stream::{self, StreamExt};
    use std::{convert::Infallible, time::Duration};

    use super::super::chunks;

    async fn encoded(event: Event) -> Bytes {
        let response = Sse::new(stream::iter([Ok::<_, Infallible>(event)])).into_response();
        to_bytes(response.into_body(), 4096).await.unwrap()
    }

    #[tokio::test]
    async fn subscribers_share_the_payload_and_receive_axum_wire_bytes() {
        let id = "txn#drafts.a";
        let data = [
            Bytes::from(String::from("{\"title\":")),
            Bytes::from(String::from("\"hé\\nllo\"}")),
        ];
        let first = chunks::mutation("mutation", id, &data).unwrap();
        let other = chunks::mutation("mutation", id, &data).unwrap();
        for part in &data {
            for event in [&first, &other] {
                assert!(event.iter().any(|chunk| chunk.as_ptr() == part.as_ptr()));
            }
        }
        let reference = Event::default()
            .event("mutation")
            .id(id)
            .data(String::from_utf8(data.concat()).unwrap());
        assert_eq!(first.concat(), encoded(reference).await);
    }

    #[tokio::test]
    async fn control_events_match_axum() {
        for name in [
            "welcome",
            "welcomeback",
            "reset",
            "restart",
            "channelError",
            "message",
        ] {
            for id in [None, Some("cursor")] {
                let data = r#"{"note":"é\r\n"}"#;
                let mut reference = Event::default().event(name);
                if let Some(id) = id {
                    reference = reference.id(id);
                }
                let actual = super::json(name, id, data).unwrap();
                assert_eq!(actual.concat(), encoded(reference.data(data)).await);
            }
        }
        assert_eq!(
            super::preamble(17).concat(),
            encoded(Event::default().comment(" ".repeat(17))).await
        );
    }

    #[test]
    fn only_single_line_fields_reach_the_wire() {
        for newline in ["\r", "\n"] {
            assert!(super::json(newline, None, "{}").is_err());
            assert!(super::json("welcome", None, newline).is_err());
            assert!(chunks::mutation("mutation", newline, &[]).is_none());
        }
        assert!(chunks::mutation("mutation", "a\0b", &[]).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn idle_heartbeats_never_interrupt_a_partial_event() {
        let delay = Duration::from_secs(2);
        let parts = chunks::mutation("mutation", "txn#doc", &[Bytes::from_static(b"{}")]).unwrap();
        let events = stream::iter([parts.clone()])
            .chain(stream::pending())
            .boxed();
        let response = super::response(events, delay);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["cache-control"], "no-cache");
        let mut bytes = response.into_body().into_data_stream();
        for part in parts {
            tokio::time::advance(delay * 2).await;
            assert_eq!(bytes.next().await.unwrap().unwrap(), part);
        }
        let heartbeat = encoded(Event::DEFAULT_KEEP_ALIVE).await;
        for _ in 0..2 {
            let since = tokio::time::Instant::now();
            assert_eq!(bytes.next().await.unwrap().unwrap(), heartbeat);
            assert!(since.elapsed() >= delay);
        }
    }
}
