//! The `/data/query` response: the envelope (`{ms, query?, result,
//! syncTags, explain?}`, `liberty_wire::QueryResponse`) serialised around
//! the result's JSON, which is never copied, in a body whose result bytes
//! hold the result's memory until the last of them is dropped
//! (`admission::result_memory`), out of hyper's send buffer too, and must
//! all be sent by the result's completion deadline
//! (`HttpLimits::result_deadline`, `serve::CompletionDeadline`).
//!
//! The envelope is serialised by its own `Serialize` with a placeholder
//! for the result that records where it starts, so the field names and
//! order keep their one home in the wire type; the body is then the bytes
//! before it, the result, and the bytes after it. Byte for byte what
//! serialising the whole response would give (`tests`).

use std::cell::Cell;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::response::{IntoResponse, Response};
use http::HeaderValue;
use http::header::CONTENT_TYPE;
use hyper::body::{Frame, SizeHint};
use liberty_core::HttpLimits;
use liberty_wire::{ContentSourceMap, QueryResponse};
use serde::{Serialize, Serializer};
use tokio::time::Instant;

use super::source_map;
use crate::admission::result_memory::{HeldJson, ResultLease};
use crate::error::ApiError;
use crate::serve::{CompletionDeadline, MAX_CHUNK, Unsent};

/// What the placeholder writes in place of the result.
const PLACEHOLDER: &[u8] = b"null";

/// The response of `envelope` with `result` (`None`: `null`, for
/// `explain=only`) and optional pre-serialised `result_source_map` JSON bytes,
/// as `application/json`, for a request that `started`: a result must be sent
/// whole by `started` plus [`HttpLimits::result_deadline`] of the response's
/// length. `O(envelope)`: both `result` and `result_source_map` move zero-copy
/// into the body without serialising on the async worker.
pub(crate) fn query_response(
    mut envelope: QueryResponse<()>,
    result: Option<HeldJson>,
    result_source_map: Option<Vec<u8>>,
    started: Instant,
    limits: &HttpLimits,
) -> Result<Response, ApiError> {
    if result_source_map.is_some() {
        envelope.result_source_map = Some(ContentSourceMap::default());
    }
    let (head, tail) = envelope_around_result(envelope)?;
    let (mid, map_bytes, tail) = match result_source_map {
        Some(map) => {
            let (mid, tail) = source_map::split_placeholder(tail)?;
            (mid, map, tail)
        }
        None => (Bytes::new(), Vec::new(), tail),
    };
    let Some(result) = result else {
        let body = ResultBody::new(head, PLACEHOLDER.to_vec(), mid, map_bytes, tail, None);
        return Ok(json_response(body));
    };
    let (json, memory) = result.into_parts();
    let length = head.len() + json.len() + mid.len() + map_bytes.len() + tail.len();
    let (deadline, held) = hold(memory, length, started, limits);
    let body = ResultBody::new(head, json.into_bytes(), mid, map_bytes, tail, Some(held));
    Ok(deadline.mark(json_response(body)))
}

/// `json` as the whole `application/json` response (`/data/doc`), holding
/// its memory and sent by its completion deadline as a query result is.
pub(crate) fn whole_json_response(
    json: HeldJson,
    started: Instant,
    limits: &HttpLimits,
) -> Response {
    let (json, memory) = json.into_parts();
    let (deadline, held) = hold(memory, json.len(), started, limits);
    let body = ResultBody::new(
        Bytes::new(),
        json.into_bytes(),
        Bytes::new(),
        Vec::new(),
        Bytes::new(),
        Some(held),
    );
    deadline.mark(json_response(body))
}

/// What a response of `length` bytes holding `memory` holds, and the
/// deadline that watches it.
fn hold(
    memory: ResultLease,
    length: usize,
    started: Instant,
    limits: &HttpLimits,
) -> (CompletionDeadline, Held) {
    let by = started + limits.result_deadline(length as u64);
    let (deadline, unsent) = CompletionDeadline::new(by);
    let held = Held {
        _memory: memory,
        _unsent: unsent,
    };
    (deadline, held)
}

fn json_response(body: ResultBody) -> Response {
    let content_type = HeaderValue::from_static("application/json");
    ([(CONTENT_TYPE, content_type)], Body::new(body)).into_response()
}

/// `envelope` serialised, split where its result goes.
fn envelope_around_result(envelope: QueryResponse<()>) -> Result<(Bytes, Bytes), ApiError> {
    let written = Cell::new(0);
    let at = Cell::new(None);
    let QueryResponse {
        ms,
        query,
        result: (),
        result_source_map,
        sync_tags,
        explain,
    } = envelope;
    let marked = QueryResponse {
        ms,
        query,
        result: Placeholder {
            written: &written,
            at: &at,
        },
        result_source_map,
        sync_tags,
        explain,
    };
    let mut out = Counting {
        bytes: Vec::new(),
        written: &written,
    };
    serde_json::to_writer(&mut out, &marked)
        .map_err(|error| ApiError::internal(format!("query response envelope: {error}")))?;
    let mut bytes = Bytes::from(out.bytes);
    let start = at
        .get()
        .filter(|start| bytes.get(*start..start + PLACEHOLDER.len()) == Some(PLACEHOLDER))
        .ok_or_else(|| ApiError::internal("query response envelope has no result".to_owned()))?;
    let head = bytes.split_to(start);
    let tail = bytes.split_off(PLACEHOLDER.len());
    Ok((head, tail))
}

/// A writer that counts what it was given.
struct Counting<'c> {
    bytes: Vec<u8>,
    written: &'c Cell<usize>,
}

impl std::io::Write for Counting<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.bytes.extend_from_slice(buf);
        self.written.set(self.bytes.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The result's place in the envelope: writes [`PLACEHOLDER`] and records
/// how many bytes were written before it (`serde_json` writes straight
/// through to its writer, so that is where the result starts).
struct Placeholder<'c> {
    written: &'c Cell<usize>,
    at: &'c Cell<Option<usize>>,
}

impl Serialize for Placeholder<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.at.set(Some(self.written.get()));
        serializer.serialize_unit()
    }
}

/// What a result's bytes hold until the last of them is dropped: its
/// memory, and the token its completion deadline watches.
struct Held {
    _memory: ResultLease,
    _unsent: Unsent,
}

/// Bytes that hold [`Held`] until dropped (`Bytes::from_owner`).
struct Owned<B> {
    bytes: B,
    _held: Arc<Held>,
}

impl<B: AsRef<[u8]>> AsRef<[u8]> for Owned<B> {
    fn as_ref(&self) -> &[u8] {
        self.bytes.as_ref()
    }
}

/// `bytes`, holding `held` (if any) until the last of them is dropped.
fn owned<B: AsRef<[u8]> + Into<Bytes> + Send + 'static>(
    bytes: B,
    held: Option<Arc<Held>>,
) -> Bytes {
    match held {
        Some(held) => Bytes::from_owner(Owned { bytes, _held: held }),
        None => bytes.into(),
    }
}

/// A response body of a few chunks.
struct ResultBody {
    chunks: std::array::IntoIter<Bytes, 5>,
    remaining: u64,
}

impl ResultBody {
    /// The body `head`, `result`, `mid`, `source_map`, `tail`, whose `result`
    /// and `source_map` bytes hold `held` until the last byte is sent and
    /// dropped. One that fits a frame ([`MAX_CHUNK`]) is joined into one chunk,
    /// so it ends as soon as the connection takes its one frame; a larger one
    /// is streamed zero-copy.
    fn new(
        head: Bytes,
        result: Vec<u8>,
        mid: Bytes,
        source_map: Vec<u8>,
        tail: Bytes,
        held: Option<Held>,
    ) -> Self {
        let length = head.len() + result.len() + mid.len() + source_map.len() + tail.len();
        let held = held.map(Arc::new);
        let chunks = if length <= MAX_CHUNK {
            let joined = [&head[..], &result, &mid, &source_map, &tail].concat();
            [
                owned(joined, held),
                Bytes::new(),
                Bytes::new(),
                Bytes::new(),
                Bytes::new(),
            ]
        } else {
            let map = if source_map.is_empty() {
                Bytes::new()
            } else {
                owned(source_map, held.clone())
            };
            [head, owned(result, held), mid, map, tail]
        };
        Self {
            chunks: chunks.into_iter(),
            remaining: length as u64,
        }
    }
}

impl hyper::body::Body for ResultBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        let next = this.chunks.find(|chunk| !chunk.is_empty());
        if let Some(chunk) = &next {
            this.remaining -= chunk.len() as u64;
        }
        Poll::Ready(next.map(|chunk| Ok(Frame::data(chunk))))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}

#[cfg(test)]
mod tests {
    use liberty_wire::QueryResponse;
    use serde_json::value::RawValue;

    use super::envelope_around_result;

    fn envelope(query: Option<&str>, explain: Option<&str>) -> QueryResponse<()> {
        QueryResponse {
            ms: 12,
            query: query.map(str::to_owned),
            result: (),
            result_source_map: None,
            sync_tags: None,
            explain: explain.map(str::to_owned),
        }
    }

    /// The wire is byte-identical to serialising the whole response, for
    /// empty, unicode, escaped and nested results, with and without the
    /// optional fields.
    #[tokio::test]
    async fn the_envelope_around_the_result_is_the_whole_response() {
        let results = [
            "null",
            "[]",
            "\"\"",
            "{}",
            r#""héllo ☃ 😀 \"quoted\" \\ null""#,
            r#"{"a":[1,2.5,-0.0,true,null],"null":"null","é":{}}"#,
        ]
        .map(str::to_owned);
        // Larger than a frame: sent as three chunks, not joined.
        let large = format!("\"{}\"", "é😀".repeat(10_000));
        let results = results.into_iter().chain([large]);
        let envelopes = [
            envelope(None, None),
            envelope(Some(r#"*[_type == "é😀" && x == null]"#), None),
            envelope(Some("1"), Some("SELECT \"null\"\n-- coverage: None")),
        ];
        for result in results {
            for shape in &envelopes {
                let raw = RawValue::from_string(result.clone()).unwrap();
                let whole = QueryResponse {
                    ms: shape.ms,
                    query: shape.query.clone(),
                    result: raw,
                    result_source_map: shape.result_source_map.clone(),
                    sync_tags: shape.sync_tags.clone(),
                    explain: shape.explain.clone(),
                };
                let expected = serde_json::to_vec(&whole).unwrap();
                let (head, tail) = envelope_around_result(QueryResponse {
                    ms: shape.ms,
                    query: shape.query.clone(),
                    result: (),
                    result_source_map: shape.result_source_map.clone(),
                    sync_tags: shape.sync_tags.clone(),
                    explain: shape.explain.clone(),
                })
                .unwrap();
                let body = super::ResultBody::new(
                    head,
                    result.as_bytes().to_vec(),
                    axum::body::Bytes::new(),
                    Vec::new(),
                    tail,
                    None,
                );
                let sent = axum::body::to_bytes(axum::body::Body::new(body), usize::MAX)
                    .await
                    .unwrap();
                assert_eq!(sent.as_ref(), expected.as_slice(), "{result}");
            }
        }
    }

    /// Splicing pre-serialised `resultSourceMap` bytes is byte-identical to
    /// serialising the full `QueryResponse`, for both small (joined) and
    /// large (`> MAX_CHUNK`, zero-copy) source maps.
    #[tokio::test]
    async fn spliced_source_map_is_byte_identical_to_whole_response() {
        use std::collections::BTreeMap;

        use liberty_wire::{
            ContentSourceMap, SourceMapDocument, SourceMapMapping, SourceMapSource,
        };

        let small_map = ContentSourceMap {
            documents: vec![SourceMapDocument {
                id: "doc-1".into(),
                doc_type: "post".into(),
                project_id: None,
                dataset: None,
            }],
            paths: vec!["$['title']".into()],
            mappings: BTreeMap::from([(
                "$['title']".into(),
                SourceMapMapping::Value {
                    source: SourceMapSource::DocumentValue {
                        document: 0,
                        path: 0,
                    },
                },
            )]),
        };
        let mut large_mappings = BTreeMap::new();
        for i in 0..1_200 {
            large_mappings.insert(
                format!("$['field_{i}']"),
                SourceMapMapping::Value {
                    source: SourceMapSource::DocumentValue {
                        document: 0,
                        path: 0,
                    },
                },
            );
        }
        let large_map = ContentSourceMap {
            documents: small_map.documents.clone(),
            paths: small_map.paths.clone(),
            mappings: large_mappings,
        };

        for map in [small_map, large_map] {
            for shape in [
                envelope(None, None),
                envelope(Some("*[0]{title}"), Some("SELECT 1")),
            ] {
                let result = r#"{"title":"hello"}"#;
                let whole = QueryResponse {
                    ms: shape.ms,
                    query: shape.query.clone(),
                    result: RawValue::from_string(result.to_owned()).unwrap(),
                    result_source_map: Some(map.clone()),
                    sync_tags: Some(vec!["s1:tag".into()]),
                    explain: shape.explain.clone(),
                };
                let expected = serde_json::to_vec(&whole).unwrap();

                let mut wire_env = QueryResponse {
                    ms: shape.ms,
                    query: shape.query.clone(),
                    result: (),
                    result_source_map: Some(ContentSourceMap::default()),
                    sync_tags: Some(vec!["s1:tag".into()]),
                    explain: shape.explain.clone(),
                };
                wire_env.result_source_map = Some(ContentSourceMap::default());
                let (head, tail) = envelope_around_result(wire_env).unwrap();
                let (mid, tail) = super::source_map::split_placeholder(tail).unwrap();
                let map_bytes = serde_json::to_vec(&map).unwrap();
                let body = super::ResultBody::new(
                    head,
                    result.as_bytes().to_vec(),
                    mid,
                    map_bytes,
                    tail,
                    None,
                );
                let sent = axum::body::to_bytes(axum::body::Body::new(body), usize::MAX)
                    .await
                    .unwrap();
                assert_eq!(sent.as_ref(), expected.as_slice());
            }
        }
    }
}
