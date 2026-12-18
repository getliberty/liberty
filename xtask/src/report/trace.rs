//! A failing case's trace: what the report keeps of the spans the
//! in-process server recorded for it. The summary goes into the stage
//! report and the failure line; the spans themselves, as OTLP JSON, are
//! written beside the reports as `<case>.otlp.json` (see `write`) and
//! never into the stage report.

use std::fmt;

use camino::Utf8Path;
use serde::{Deserialize, Serialize};

use super::CaseId;

/// How many of a trace's slowest spans the failure line names.
pub const SLOWEST_SPANS: usize = 3;

/// A trace id: 32 lowercase hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TraceId(String);

impl TraceId {
    pub fn new(hex: impl Into<String>) -> Self {
        Self(hex.into())
    }
}

impl fmt::Display for TraceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What the capture holds for a failed case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TraceOutcome {
    Captured(CaseTrace),
    /// The server recorded no span for the request: it never reached the
    /// server, or the capture is not wired (the harness's own tests fail
    /// on the latter).
    NoSpans {
        trace_id: TraceId,
    },
}

impl TraceOutcome {
    /// The failure line's trace part.
    pub fn line(&self, reports: &Utf8Path) -> String {
        match self {
            Self::Captured(trace) => trace.line(reports),
            Self::NoSpans { trace_id } => {
                format!("no trace: the server recorded no span for {trace_id}")
            }
        }
    }
}

/// One span, as the failure line names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpanBrief {
    pub name: String,
    /// How long the span ran.
    pub micros: u64,
}

/// The trace of one failed case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseTrace {
    pub trace_id: TraceId,
    /// The file name of the OTLP JSON, in the reports directory.
    pub file: String,
    /// The slowest spans, slowest first, at most [`SLOWEST_SPANS`].
    pub slowest: Vec<SpanBrief>,
    /// The first span that ended with an error status, with its
    /// description when it has one.
    pub errored: Option<SpanBrief>,
    /// The spans as an OTLP JSON `ExportTraceServiceRequest`; written to
    /// `file`, never serialized into a stage report.
    #[serde(skip)]
    pub otlp: serde_json::Value,
}

impl CaseTrace {
    /// The file `case`'s trace is written to: its id with every character
    /// outside `[A-Za-z0-9._-]` replaced by `-`, then `.otlp.json`.
    pub fn file_name(case: &CaseId) -> String {
        let id: String = case
            .to_string()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        format!("{id}.otlp.json")
    }

    /// The failure line's trace part: the trace id, where its file is
    /// under `reports`, the slowest spans and the span that errored.
    pub fn line(&self, reports: &Utf8Path) -> String {
        let slowest: Vec<String> = self
            .slowest
            .iter()
            .map(|span| format!("{} ({} us)", span.name, span.micros))
            .collect();
        let mut line = format!(
            "trace {} in {}; slowest: {}",
            self.trace_id,
            reports.join(&self.file),
            slowest.join(", ")
        );
        if let Some(span) = &self.errored {
            line.push_str("; errored: ");
            line.push_str(&span.name);
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::{CaseId, CaseTrace, SpanBrief, TraceId, TraceOutcome};
    use crate::report::SuiteId;

    fn trace(errored: Option<SpanBrief>) -> CaseTrace {
        CaseTrace {
            trace_id: TraceId::new("ab".repeat(16)),
            file: "x.otlp.json".into(),
            slowest: vec![SpanBrief {
                name: "GET /v1/ping".into(),
                micros: 42,
            }],
            errored,
            otlp: serde_json::Value::Null,
        }
    }

    #[test]
    fn the_file_name_has_no_path_or_separator_characters() {
        let id = CaseId::new(SuiteId::new("client-unit"), "a/b c:d");
        assert_eq!(CaseTrace::file_name(&id), "client-unit-a-b-c-d.otlp.json");
    }

    #[test]
    fn the_line_names_the_trace_file_slowest_and_errored_spans() {
        let dir = Utf8Path::new("target/verify/reports");
        let ok = trace(None).line(dir);
        assert_eq!(
            ok,
            format!(
                "trace {} in target/verify/reports/x.otlp.json; slowest: GET /v1/ping (42 us)",
                "ab".repeat(16)
            )
        );
        let bad = trace(Some(SpanBrief {
            name: "GET /v1/ping".into(),
            micros: 42,
        }))
        .line(dir);
        assert!(bad.ends_with("; errored: GET /v1/ping"), "{bad}");
    }

    #[test]
    fn a_failure_without_spans_says_so() {
        let lost = TraceOutcome::NoSpans {
            trace_id: TraceId::new("cd".repeat(16)),
        };
        assert_eq!(
            lost.line(Utf8Path::new("r")),
            format!(
                "no trace: the server recorded no span for {}",
                "cd".repeat(16)
            )
        );
    }
}
