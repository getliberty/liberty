//! The fixture file of one probe: `conformance/fixtures/oracle/<probe>.json`,
//! its ordered exchanges, each the request in placeholder form and the
//! normalized answer.

use serde::Serialize;
use serde_json::{Value, json};

use super::http::{Answer, Body};
use super::image::ImageSummary;
use super::normalize::Normalizer;
use super::probe::{Gate, Step};

/// Where the fixtures live, relative to the workspace root.
pub(crate) const DIR: &str = "conformance/fixtures/oracle";

/// The files a probe uploads, relative to [`DIR`].
pub(crate) const INPUTS: &str = "inputs";

#[derive(Serialize)]
pub(crate) struct Fixture<'a> {
    pub(crate) probe: &'a str,
    pub(crate) settles: &'a str,
    pub(crate) exchanges: &'a [Exchange<'a>],
}

#[derive(Serialize)]
pub(crate) struct Exchange<'a> {
    pub(crate) request: &'a Step,
    pub(crate) response: Outcome,
}

/// What a step got: an HTTP answer, or what a CLI run printed and kept.
/// Untagged: an HTTP outcome keeps the fixture form it always had.
#[derive(Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub(crate) enum Outcome {
    Http(Response),
    Cli(CliRun),
    NotRun(NotRun),
}

impl Outcome {
    /// A 2xx answer, or a CLI run that exited 0.
    pub(crate) fn succeeded(&self) -> bool {
        match self {
            Self::Http(response) => response.succeeded(),
            Self::Cli(run) => run.exit == Some(0),
            Self::NotRun(_) => false,
        }
    }
}

/// A step not run because the step that gates what it needs failed: never
/// sent or invoked, and the archive it keeps, if any, not kept.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NotRun {
    /// The gate whose step failed (`import`: "not run, the import failed").
    pub(crate) not_run: Gate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) archive: Option<ArchiveOutcome>,
}

/// A CLI run in fixture form: its exit code (none when a signal ended it),
/// what it printed when it failed, and what became of the archive it was
/// to keep.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliRun {
    pub(crate) exit: Option<i32>,
    /// None for a run that exited 0: its progress text names durations and
    /// counters, so recording it would change the fixture on every run; the
    /// whole output stays in the run directory's `sanity.*.log`.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub(crate) printed: Option<Printed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) archive: Option<ArchiveOutcome>,
}

/// A failed run's output, its secrets and this machine's paths replaced.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Printed {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) stdout: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) stderr: String,
}

/// What became of the archive a CLI step keeps (`Cli::keeps`).
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ArchiveOutcome {
    /// The run exited 0 and its archive is kept.
    Kept(Kept),
    /// The run failed: no archive, and `dir` keeps none from this recording.
    Missing { dir: String },
    /// The step was not run ([`NotRun`]): `dir` keeps none from this recording.
    NotRun { dir: String },
}

/// The archive a CLI run kept: the directory below [`DIR`] and each file's
/// path within it and size, in path order.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Kept {
    pub(crate) dir: String,
    /// The archive's one top directory, which the kept files are below.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) root: Option<String>,
    pub(crate) files: Vec<KeptFile>,
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct KeptFile {
    pub(crate) path: String,
    pub(crate) bytes: usize,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Response {
    pub(super) status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_type: Option<String>,
    format: Format,
    body: Value,
}

/// How the body was read: JSON, newline-delimited JSON (an array of its
/// lines in the fixture), server-sent events (an array of `{event, data}`),
/// other text (a string), an image (its [`ImageSummary`]), or nothing.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Format {
    Json,
    Ndjson,
    Sse,
    Text,
    Image,
    Empty,
}

impl Response {
    pub(super) fn succeeded(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// `answer` in fixture form.
    pub(crate) fn normalized(answer: Answer, normalizer: &mut Normalizer) -> Self {
        let is_sse = answer
            .content_type
            .as_deref()
            .is_some_and(|kind| kind.starts_with("text/event-stream"));
        let (format, body) = match &answer.body {
            Body::Text(text) if is_sse => (Format::Sse, normalizer.normalize(read_sse(text))),
            Body::Text(text) => match read_body(text) {
                (Format::Text, _) => (Format::Text, Value::String(normalizer.normalize_text(text))),
                (format, body) => (format, normalizer.normalize(body)),
            },
            Body::Image(summary) => (Format::Image, image_value(summary)),
        };
        Self {
            status: answer.status,
            content_type: answer
                .content_type
                .map(|text| normalizer.normalize_text(&text)),
            format,
            body,
        }
    }
}

fn image_value(summary: &ImageSummary) -> Value {
    json!({
        "width": summary.width,
        "height": summary.height,
        "bytes": summary.bytes,
        "sha256": summary.sha256,
    })
}

fn read_body(text: &str) -> (Format, Value) {
    if text.trim().is_empty() {
        return (Format::Empty, Value::Null);
    }
    if let Ok(value) = serde_json::from_str(text) {
        return (Format::Json, value);
    }
    let lines: Result<Vec<Value>, _> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(serde_json::from_str)
        .collect();
    if let Ok(lines) = lines {
        return (Format::Ndjson, Value::Array(lines));
    }
    // Not JSON in either form: the caller keeps it as text, itself a finding.
    (Format::Text, Value::Null)
}

/// Parses an SSE stream into `[{"event": ..., "data": <json or text>}]` so
/// every field inside each event's JSON payload is normalized and key-sorted.
fn read_sse(text: &str) -> Value {
    let mut events = Vec::new();
    let mut event_name: Option<String> = None;
    let mut data_lines: Vec<&str> = Vec::new();
    let flush = |events: &mut Vec<Value>, name: &mut Option<String>, data: &mut Vec<&str>| {
        if name.is_none() && data.is_empty() {
            return;
        }
        let raw = data.join("\n");
        let payload = if let Ok(value) = serde_json::from_str::<Value>(&raw) {
            value
        } else {
            Value::String(raw)
        };
        let mut obj = serde_json::Map::new();
        if let Some(name) = name.take() {
            obj.insert("event".to_owned(), Value::String(name));
        }
        obj.insert("data".to_owned(), payload);
        events.push(Value::Object(obj));
        data.clear();
    };
    for line in text.lines() {
        if line.is_empty() {
            flush(&mut events, &mut event_name, &mut data_lines);
        } else if let Some(rest) = line.strip_prefix("event:") {
            event_name = Some(rest.trim().to_owned());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start());
        }
    }
    flush(&mut events, &mut event_name, &mut data_lines);
    Value::Array(events)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Answer, Body, Format, ImageSummary, Normalizer, Response, read_body};

    #[test]
    fn bodies_are_read_as_json_ndjson_text_or_empty() {
        assert_eq!(read_body("{\"a\":1}"), (Format::Json, json!({"a": 1})));
        assert_eq!(
            read_body("{\"a\":1}\n{\"b\":2}\n"),
            (Format::Ndjson, json!([{"a": 1}, {"b": 2}]))
        );
        assert_eq!(read_body("Bad Gateway").0, Format::Text);
        assert_eq!(read_body("").0, Format::Empty);
    }

    #[test]
    fn a_text_answer_is_normalized_too() {
        let mut normalizer = Normalizer::new(vec![(
            super::super::normalize::Secret::ProjectId,
            "p1a2b3c4".to_owned(),
        )]);
        let answer = Answer {
            status: 404,
            content_type: Some("text/plain".to_owned()),
            body: Body::Text("project p1a2b3c4 not found".to_owned()),
        };
        let response = Response::normalized(answer, &mut normalizer);
        assert_eq!(response.body, json!("project <projectId> not found"));
    }

    #[test]
    fn an_image_answer_keeps_its_summary() {
        let summary = ImageSummary {
            width: 100,
            height: 80,
            bytes: 1234,
            sha256: "ab".repeat(32),
        };
        let answer = Answer {
            status: 200,
            content_type: Some("image/jpeg".to_owned()),
            body: Body::Image(summary),
        };
        let response = Response::normalized(answer, &mut Normalizer::new(Vec::new()));
        assert_eq!(response.format, Format::Image);
        assert_eq!(
            response.body,
            json!({"width": 100, "height": 80, "bytes": 1234, "sha256": "ab".repeat(32)})
        );
    }

    #[test]
    fn an_sse_answer_normalizes_event_json_and_redacts_secrets() {
        let mut normalizer = Normalizer::new(vec![
            (
                super::super::normalize::Secret::ProjectId,
                "p1a2b3c4".to_owned(),
            ),
            (
                super::super::normalize::Secret::UserId,
                "pUser123".to_owned(),
            ),
        ]);
        let sse = concat!(
            "event: welcome\n",
            "data: {\"listenerName\":\"l-xyz\"}\n\n",
            "event: mutation\n",
            "data: {\"transactionId\":\"tx99\",\"eventId\":\"tx99#doc1\",\"documentId\":\"doc1\",\"author\":\"pUser123\",\"project\":\"p1a2b3c4\",\"timestamp\":\"2026-12-19T10:00:00Z\"}\n\n",
        );
        let answer = Answer {
            status: 200,
            content_type: Some("text/event-stream; charset=utf-8".to_owned()),
            body: Body::Text(sse.to_owned()),
        };
        let response = Response::normalized(answer, &mut normalizer);
        assert_eq!(response.format, Format::Sse);
        assert_eq!(
            response.body,
            json!([
                {"data": {"listenerName": "<listener:1>"}, "event": "welcome"},
                {"data": {
                    "author": "<userId>",
                    "documentId": "doc1",
                    "eventId": "<event:1>",
                    "project": "<projectId>",
                    "timestamp": "<time>",
                    "transactionId": "<txn:1>",
                }, "event": "mutation"},
            ])
        );
        assert!(normalizer.refuse_leaks(&response.body.to_string()).is_ok());
    }
}
