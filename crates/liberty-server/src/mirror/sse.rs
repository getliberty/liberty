//! Bounded streaming SSE frame parser and `liberty-wire` listener event decoder.
//! Enforces `max_line_bytes` on every line and frame payload so a hostile source
//! cannot cause unbounded memory growth.

use std::time::Duration;

use http_body_util::BodyExt as _;
use liberty_wire::{ListenEvent, MutationEvent};
use serde_json::Value;
use tokio::time::error::Elapsed;
use tokio::time::timeout;

use super::{MirrorError, redact};

/// Decoded listener event from one SSE frame.
#[derive(Debug)]
pub(crate) enum DecodedEvent {
    Welcome,
    Welcomeback,
    Mutation {
        event: Box<MutationEvent>,
        payload_bytes: u64,
    },
    Reset,
    ChannelError,
    Disconnect,
}

/// Overhead added to `2 * max_document_bytes` for SSE mutation envelopes
/// carrying both `result` and `previous` plus metadata fields.
const SSE_ENVELOPE_OVERHEAD_BYTES: u64 = 64 << 10;

/// Returns the bounded SSE line/payload cap for a configured `max_document_bytes`.
pub(crate) const fn max_sse_envelope_bytes(max_document_bytes: u64) -> u64 {
    max_document_bytes
        .saturating_mul(2)
        .saturating_add(SSE_ENVELOPE_OVERHEAD_BYTES)
}

/// Streaming SSE reader over a hyper response body with line & idle caps.
/// Cancel-safe across `tokio::select!` / `tokio::time::timeout`: partial lines
/// live in `buf` and partial SSE frames live in `frame` until a blank line
/// completes the frame.
pub(crate) struct SseReader<B = hyper::body::Incoming> {
    body: B,
    buf: Vec<u8>,
    frame: FrameBuilder,
    max_line_bytes: u64,
    idle_timeout: Duration,
    eof: bool,
}

#[derive(Default)]
struct FrameBuilder {
    event: Option<String>,
    id: Option<String>,
    data: String,
    has_data: bool,
}

impl<B> SseReader<B>
where
    B: hyper::body::Body<Data = axum::body::Bytes> + Unpin,
    B::Error: std::fmt::Display,
{
    pub(crate) fn new(body: B, max_line_bytes: u64, idle_timeout: Duration) -> Self {
        Self {
            body,
            buf: Vec::new(),
            frame: FrameBuilder::default(),
            max_line_bytes,
            idle_timeout,
            eof: false,
        }
    }

    /// Reads the next decoded listener event, skipping keepalive comments.
    /// Returns `Ok(None)` on clean EOF. Cancel-safe: dropping the returned
    /// future never discards buffered lines or partial SSE fields.
    pub(crate) async fn next_event(&mut self) -> Result<Option<DecodedEvent>, MirrorError> {
        loop {
            let Some(line) = self.next_line().await? else {
                if self.frame.has_data || self.frame.event.is_some() {
                    return Err(MirrorError::Protocol("truncated trailing SSE frame"));
                }
                return Ok(None);
            };
            if line.is_empty() {
                if self.frame.has_data || self.frame.event.is_some() {
                    let frame = std::mem::take(&mut self.frame);
                    return decode_frame(frame).map(Some);
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            self.push_field(&line)?;
        }
    }

    fn push_field(&mut self, line: &str) -> Result<(), MirrorError> {
        let (field, raw_val) = match line.split_once(':') {
            Some((k, v)) => (k, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.frame.event = Some(raw_val.to_owned()),
            "id" => self.frame.id = Some(raw_val.to_owned()),
            "data" => {
                if self.frame.has_data {
                    self.frame.data.push('\n');
                }
                if (self.frame.data.len() as u64).saturating_add(raw_val.len() as u64)
                    > self.max_line_bytes
                {
                    return Err(MirrorError::Protocol("SSE event exceeds max document size"));
                }
                self.frame.data.push_str(raw_val);
                self.frame.has_data = true;
            }
            _ => {}
        }
        Ok(())
    }

    async fn next_line(&mut self) -> Result<Option<String>, MirrorError> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                if (pos as u64) > self.max_line_bytes {
                    return Err(MirrorError::Protocol("SSE line exceeds max document size"));
                }
                let mut raw: Vec<u8> = self.buf.drain(..=pos).collect();
                raw.pop();
                if raw.last() == Some(&b'\r') {
                    raw.pop();
                }
                let text = String::from_utf8(raw).map_err(|err| {
                    redact(err, MirrorError::Protocol("SSE line is not valid UTF-8"))
                })?;
                return Ok(Some(text));
            }
            if self.eof {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                if (self.buf.len() as u64) > self.max_line_bytes {
                    return Err(MirrorError::Protocol("SSE line exceeds max document size"));
                }
                let raw = std::mem::take(&mut self.buf);
                let text = String::from_utf8(raw).map_err(|err| {
                    redact(
                        err,
                        MirrorError::Protocol("SSE trailing line is not valid UTF-8"),
                    )
                })?;
                return Ok(Some(text));
            }
            let frame = timeout(self.idle_timeout, self.body.frame())
                .await
                .map_err(|Elapsed { .. }| MirrorError::Timeout)?;
            match frame {
                Some(Ok(chunk)) => {
                    if let Some(data) = chunk.data_ref() {
                        check_chunk_line_cap(self.buf.len(), data, self.max_line_bytes)?;
                        self.buf.extend_from_slice(data);
                    }
                }
                Some(Err(err)) => return Err(MirrorError::Transport(err.to_string())),
                None => self.eof = true,
            }
        }
    }
}

fn check_chunk_line_cap(
    buf_len: usize,
    data: &[u8],
    max_line_bytes: u64,
) -> Result<(), MirrorError> {
    let mut current = buf_len as u64;
    for segment in data.split(|&b| b == b'\n') {
        if current.saturating_add(segment.len() as u64) > max_line_bytes {
            return Err(MirrorError::Protocol("SSE line exceeds max document size"));
        }
        current = 0;
    }
    Ok(())
}

fn decode_frame(frame: FrameBuilder) -> Result<DecodedEvent, MirrorError> {
    let event_name = frame
        .event
        .ok_or(MirrorError::Protocol("SSE frame missing event name"))?;
    let payload_bytes = frame.data.len() as u64;
    let mut obj: Value = serde_json::from_str(&frame.data).map_err(|err| {
        redact(
            err,
            MirrorError::Protocol("SSE data payload is not valid JSON"),
        )
    })?;
    let map = obj.as_object_mut().ok_or(MirrorError::Protocol(
        "SSE data payload is not a JSON object",
    ))?;
    if map
        .insert("type".to_owned(), Value::String(event_name))
        .is_some()
    {
        return Err(MirrorError::Protocol(
            "SSE payload unexpectedly carried type field",
        ));
    }
    let decoded: ListenEvent<Value> = serde_json::from_value(obj).map_err(|err| {
        redact(
            err,
            MirrorError::Protocol("SSE payload does not match listener wire schema"),
        )
    })?;
    match decoded {
        ListenEvent::Welcome(_) => Ok(DecodedEvent::Welcome),
        ListenEvent::Welcomeback(_) => Ok(DecodedEvent::Welcomeback),
        ListenEvent::Mutation(ev) => {
            if ev.event_id.is_empty() || ev.event_id.contains(['\0', '\n', '\r']) {
                return Err(MirrorError::Protocol("invalid or empty mutation eventId"));
            }
            if let Some(sse_id) = frame.id
                && sse_id != ev.event_id
            {
                return Err(MirrorError::Protocol("SSE id differs from payload eventId"));
            }
            Ok(DecodedEvent::Mutation {
                event: ev,
                payload_bytes,
            })
        }
        ListenEvent::Reset(_) => Ok(DecodedEvent::Reset),
        ListenEvent::ChannelError(_) => Ok(DecodedEvent::ChannelError),
        ListenEvent::Disconnect(_) => Ok(DecodedEvent::Disconnect),
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use axum::body::{Body, Bytes};
    use futures_util::stream;
    use tokio::sync::mpsc;

    use super::*;

    fn stream_body(mut rx: mpsc::Receiver<Bytes>) -> Body {
        Body::from_stream(stream::poll_fn(move |cx| {
            rx.poll_recv(cx).map(|opt| opt.map(Ok::<_, Infallible>))
        }))
    }

    #[tokio::test]
    async fn next_event_is_cancel_safe_across_split_chunks() {
        let (tx, rx) = mpsc::channel(4);
        let mut reader = SseReader::new(stream_body(rx), 64 << 10, Duration::from_secs(5));
        tx.send(Bytes::from_static(b"event: mutation\nid: ev-1\n"))
            .await
            .unwrap();
        let timed = tokio::time::timeout(Duration::from_millis(30), reader.next_event()).await;
        assert!(
            timed.is_err(),
            "first poll must cancel while waiting for data chunk"
        );

        let payload = concat!(
            "data: {\"eventId\":\"ev-1\",\"documentId\":\"doc-1\",\"transactionId\":\"t1\",",
            "\"transition\":\"appear\",\"identity\":\"u1\",\"mutations\":[],",
            "\"result\":{\"_id\":\"doc-1\",\"_type\":\"post\",\"_rev\":\"t1\"},",
            "\"resultRev\":\"t1\",\"timestamp\":\"2026-01-01T00:00:00Z\",",
            "\"transactionTotalEvents\":1,\"transactionCurrentEvent\":1,\"visibility\":\"query\"}\n\n"
        );
        tx.send(Bytes::from_static(payload.as_bytes()))
            .await
            .unwrap();
        drop(tx);

        let decoded = reader
            .next_event()
            .await
            .expect("resumed read must preserve partial frame")
            .expect("decoded event");
        match decoded {
            DecodedEvent::Mutation { event, .. } => {
                assert_eq!(event.event_id, "ev-1");
                assert_eq!(event.document_id.to_string(), "doc-1");
            }
            other => panic!("expected mutation, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn next_line_rejects_oversized_line_even_when_chunk_has_newline() {
        let comment = format!(
            ":{}\nevent: welcome\ndata: {{\"listenerName\":\"all\"}}\n\n",
            "x".repeat(200)
        );
        let mut reader = SseReader::new(Body::from(comment), 64, Duration::from_secs(5));
        let err = reader
            .next_event()
            .await
            .expect_err("oversized comment line must fail");
        assert!(
            matches!(err, MirrorError::Protocol(_)),
            "unexpected error: {err:?}"
        );

        let body = Body::from(format!("event: welcome\ndata: {}\n\n", "x".repeat(200)));
        let mut reader = SseReader::new(body, 64, Duration::from_secs(5));
        let err = reader
            .next_event()
            .await
            .expect_err("oversized data line must fail");
        assert!(
            matches!(err, MirrorError::Protocol(_)),
            "unexpected error: {err:?}"
        );
    }
}
