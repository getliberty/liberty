//! The hosted API, as the recorder calls it: one authenticated request at a
//! time over `ureq`, a 4xx or 5xx being an answer (not an error), and a
//! `429` waited out and retried. Never used by tests: they are offline.

use std::time::Duration;

use anyhow::Context as _;
use liberty_wire::hosts::SANITY_HOSTS;
use serde_json::Value;

use super::credentials::Credentials;
use super::image::ImageSummary;
use super::probe::{Host, Method};

/// Pause between two requests, to stay well inside the hosted rate limits.
pub(crate) const PACE: Duration = Duration::from_millis(300);

/// How often a `429` is retried, with a doubling wait from [`PACE`] × 8.
const RETRIES: u32 = 4;

/// A rendered request: real ids, ready to send.
pub(crate) struct Request<'a> {
    /// The fixture-form path, for messages: it names no secret.
    pub(crate) shown: &'a str,
    pub(crate) method: Method,
    pub(crate) host: Host,
    pub(crate) path: &'a str,
    pub(crate) query: &'a [(String, String)],
    pub(crate) body: Payload<'a>,
    pub(crate) anonymous: bool,
    pub(crate) accept: Option<&'a str>,
    /// Optional rendered trigger sent after an SSE `welcome` event.
    pub(crate) trigger: Option<RenderedTrigger<'a>>,
}

/// Trigger mutations sent after an SSE `welcome` event on `Host::Project`.
pub(crate) struct RenderedTrigger<'a> {
    pub(crate) shown: &'a str,
    pub(crate) path: &'a str,
    pub(crate) bodies: &'a [Value],
    pub(crate) until_doc: &'a str,
}

/// What a request sends as its body.
#[derive(Clone, Copy)]
pub(crate) enum Payload<'a> {
    None,
    Json(&'a Value),
    /// A file's bytes (an asset upload), with their content type.
    Bytes {
        bytes: &'a [u8],
        content_type: &'a str,
    },
}

/// What the hosted API answered.
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) content_type: Option<String>,
    pub(crate) body: Body,
}

/// An answer's body: text (JSON, NDJSON, an event stream's first event,
/// other text), or an image summarized.
pub(crate) enum Body {
    Text(String),
    Image(ImageSummary),
}

pub(crate) struct Api {
    agent: ureq::Agent,
    project_id: String,
    authorization: String,
}

impl Api {
    pub(crate) fn new(credentials: &Credentials) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .into();
        Self {
            agent,
            project_id: credentials.project_id.clone(),
            authorization: format!("Bearer {}", credentials.token),
        }
    }

    /// Sends `request`, retrying a `429`; an error only when no answer came.
    pub(crate) fn send(&self, request: &Request<'_>) -> anyhow::Result<Answer> {
        let mut wait = PACE * 8;
        for _ in 0..RETRIES {
            let answer = self.send_once(request)?;
            if answer.status != 429 {
                return Ok(answer);
            }
            std::thread::sleep(wait);
            wait *= 2;
        }
        anyhow::bail!(
            "{} answered 429 {RETRIES} times; wait a minute and re-run with --probe",
            request.shown
        )
    }

    fn send_once(&self, request: &Request<'_>) -> anyhow::Result<Answer> {
        let [_staging, production] = SANITY_HOSTS;
        let url = match request.host {
            Host::Project => format!(
                "https://{}.{}{}",
                self.project_id, production.api, request.path
            ),
            Host::Global => format!("https://{}{}", production.api, request.path),
            Host::Cdn => format!("https://{}{}", production.cdn, request.path),
        };
        let mut headers = Vec::new();
        if !request.anonymous {
            headers.push(("Authorization", self.authorization.as_str()));
        }
        if let Some(accept) = request.accept {
            headers.push(("Accept", accept));
        }
        let (query, headers) = (request.query, headers.as_slice());
        let response = match (request.method, request.body) {
            (Method::Get, _) => prepared(self.agent.get(&url), query, headers).call(),
            (Method::Delete, _) => prepared(self.agent.delete(&url), query, headers).call(),
            (Method::Post, body) => send(prepared(self.agent.post(&url), query, headers), body),
            (Method::Put, body) => send(prepared(self.agent.put(&url), query, headers), body),
            (Method::Patch, body) => send(prepared(self.agent.patch(&url), query, headers), body),
        }
        // The error may name the host, so the project id is masked in it.
        .map_err(|error| {
            let error = error.to_string().replace(&self.project_id, "<projectId>");
            anyhow::anyhow!("{:?} {}: no answer ({error})", request.method, request.shown)
        })?;
        self.read_answer(response, request.trigger.as_ref())
            .with_context(|| format!("{}: reading the answer", request.shown))
    }

    fn read_answer(
        &self,
        response: ureq::http::Response<ureq::Body>,
        trigger: Option<&RenderedTrigger<'_>>,
    ) -> anyhow::Result<Answer> {
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get("content-type")
            .map(|value| value.to_str().map(str::to_owned))
            .transpose()
            .context("a content type that is not text")?;
        let is = |prefix: &str| {
            content_type
                .as_deref()
                .is_some_and(|kind| kind.starts_with(prefix))
        };
        let mut body = response.into_body();
        let body = if is(EVENT_STREAM) {
            Body::Text(match trigger {
                Some(trigger) if (200..300).contains(&status) => {
                    self.triggered_events(body.as_reader(), trigger)?
                }
                _ => first_event(body.as_reader())?,
            })
        } else if is(IMAGE) {
            Body::Image(ImageSummary::of(&body.read_to_vec()?)?)
        } else {
            Body::Text(body.read_to_string()?)
        };
        Ok(Answer {
            status,
            content_type,
            body,
        })
    }

    /// Reads the `welcome` event, sends `trigger`'s mutations, then reads SSE
    /// events until `trigger.until_doc` arrives.
    fn triggered_events(
        &self,
        reader: impl std::io::Read,
        trigger: &RenderedTrigger<'_>,
    ) -> anyhow::Result<String> {
        let mut reader = std::io::BufReader::new(reader);
        let mut out = next_event(&mut reader)?;
        let query = vec![("visibility".to_owned(), "sync".to_owned())];
        for body in trigger.bodies {
            let answer = self.send(&Request {
                shown: trigger.shown,
                method: Method::Post,
                host: Host::Project,
                path: trigger.path,
                query: &query,
                body: Payload::Json(body),
                anonymous: false,
                accept: None,
                trigger: None,
            })?;
            anyhow::ensure!(
                (200..300).contains(&answer.status),
                "listen trigger {} answered {}",
                trigger.shown,
                answer.status
            );
            std::thread::sleep(PACE);
        }
        read_until_doc(&mut reader, trigger.until_doc, &mut out)?;
        Ok(out)
    }
}

/// `builder` sent with `body`.
fn send(
    builder: ureq::RequestBuilder<ureq::typestate::WithBody>,
    body: Payload<'_>,
) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    match body {
        Payload::None => builder.send_empty(),
        Payload::Json(value) => builder.send_json(value),
        Payload::Bytes {
            bytes,
            content_type,
        } => builder.content_type(content_type).send(bytes),
    }
}

/// The content type prefix of an image (the image CDN's output).
const IMAGE: &str = "image/";

/// The content type of a server-sent event stream, which never ends.
const EVENT_STREAM: &str = "text/event-stream";

/// `builder` with the query and headers of a request.
fn prepared<B>(
    builder: ureq::RequestBuilder<B>,
    query: &[(String, String)],
    headers: &[(&str, &str)],
) -> ureq::RequestBuilder<B> {
    let builder = builder.query_pairs(query.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    headers.iter().fold(builder, |builder, (name, value)| {
        builder.header(*name, *value)
    })
}

/// An event stream up to the end of its first event (its first blank line
/// after a field), or its end: a stream has no last byte to wait for.
fn first_event(reader: impl std::io::Read) -> std::io::Result<String> {
    next_event(&mut std::io::BufReader::new(reader))
}

/// Reads one SSE event block (lines up to the first blank line after content).
fn next_event(reader: &mut impl std::io::BufRead) -> std::io::Result<String> {
    let mut text = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let end = trimmed.is_empty() && !text.is_empty();
        text.push_str(trimmed);
        text.push('\n');
        if end {
            break;
        }
    }
    Ok(text)
}

/// Appends SSE events to `out` until an event's JSON `data:` carries
/// `"documentId": doc_id`, or the stream ends (bounded at 64 events).
fn read_until_doc(
    reader: &mut impl std::io::BufRead,
    doc_id: &str,
    out: &mut String,
) -> std::io::Result<()> {
    for _ in 0..64 {
        let block = next_event(reader)?;
        if block.is_empty() {
            break;
        }
        let hit = event_matches_doc(&block, doc_id);
        out.push_str(&block);
        if hit {
            break;
        }
    }
    Ok(())
}

fn event_matches_doc(block: &str, doc_id: &str) -> bool {
    block.lines().any(|line| {
        line.strip_prefix("data:")
            .and_then(|rest| serde_json::from_str::<Value>(rest.trim()).ok())
            .is_some_and(|val| val.get("documentId").and_then(Value::as_str) == Some(doc_id))
    })
}

#[cfg(test)]
mod tests {
    use super::{first_event, read_until_doc};

    #[test]
    fn an_event_stream_is_read_up_to_its_first_event() {
        let stream = ": comment\nevent: welcome\ndata: {}\n\nevent: message\ndata: 1\n\n";
        assert_eq!(
            first_event(stream.as_bytes()).expect("reads"),
            ": comment\nevent: welcome\ndata: {}\n\n"
        );
        assert_eq!(first_event(&b"data: 1\n"[..]).expect("reads"), "data: 1\n");
    }

    #[test]
    fn read_until_doc_stops_at_the_sentinel_event() {
        let stream = concat!(
            "event: mutation\ndata: {\"documentId\":\"probe-1\"}\n\n",
            "event: mutation\ndata: {\"documentId\":\"sentinel\"}\n\n",
            "event: mutation\ndata: {\"documentId\":\"after\"}\n\n",
        );
        let mut out = String::new();
        read_until_doc(&mut stream.as_bytes(), "sentinel", &mut out).expect("reads");
        assert!(out.contains("probe-1"), "{out}");
        assert!(out.contains("sentinel"), "{out}");
        assert!(!out.contains("after"), "{out}");
    }
}
