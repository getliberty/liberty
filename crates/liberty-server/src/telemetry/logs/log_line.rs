//! [`WithTraceIds`]: a log line names the trace and span it was written
//! in, so an error line leads to its trace (plan §4; there are no
//! exemplars, spike §2). Every event inside a span carries both ids,
//! sampled or not: the ids exist either way, only the export differs.
//!
//! `tracing-subscriber`'s formatters take no extra fields, so the line is
//! formatted into a buffer and the ids are written before its end: inside
//! the JSON object (`…,"trace_id":"…","span_id":"…"}`), or at the end of a
//! text line (`… trace_id=… span_id=…`); the buffer is per thread and
//! reused, so no line allocates. An event outside any span is written
//! unchanged, without the buffer.
//!
//! The ids come from the OpenTelemetry context, which only the span layer
//! keeps: with traces exported, every line inside a request carries them;
//! with logs exported but not traces, no line or record does. Including IDs
//! without span export would cost the span layer on every request.

use std::cell::Cell;
use std::fmt;

use opentelemetry::Context;
use opentelemetry::trace::{SpanId, TraceContextExt as _, TraceId};
use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;

use super::LogFormat;

thread_local! {
    /// The line being formatted, reused: its capacity stays, so a line
    /// costs no allocation once the thread has written a long one.
    static LINE: Cell<String> = const { Cell::new(String::new()) };
}

/// Formats events with `inner`, then adds the current span's ids.
#[derive(Debug)]
pub(super) struct WithTraceIds<F> {
    inner: F,
    format: LogFormat,
}

impl<F> WithTraceIds<F> {
    /// `inner`, a formatter of `format`, with ids.
    pub(super) const fn new(inner: F, format: LogFormat) -> Self {
        Self { inner, format }
    }
}

impl<S, N, F> FormatEvent<S, N> for WithTraceIds<F>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
    N: for<'writer> FormatFields<'writer> + 'static,
    F: FormatEvent<S, N>,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let Some((trace_id, span_id)) = current_ids() else {
            return self.inner.format_event(ctx, writer, event);
        };
        let ids = (trace_id, span_id);
        // Taken, not borrowed: an event logged while this thread formats
        // one (from a field's Debug, say) finds an empty buffer of its own.
        let mut line = LINE.take();
        let written = self.write_with_ids(&mut line, ids, ctx, writer, event);
        LINE.set(line);
        written
    }
}

impl<F> WithTraceIds<F> {
    /// Formats `event` into `line` (cleared first), then writes it with
    /// `ids` before its end.
    fn write_with_ids<S, N>(
        &self,
        line: &mut String,
        (trace_id, span_id): (TraceId, SpanId),
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result
    where
        S: Subscriber + for<'span> LookupSpan<'span>,
        N: for<'writer> FormatFields<'writer> + 'static,
        F: FormatEvent<S, N>,
    {
        line.clear();
        self.inner.format_event(ctx, Writer::new(line), event)?;
        let (head, tail) = line.split_at(self.format.end_of_fields(line));
        writer.write_str(head)?;
        match self.format {
            LogFormat::Json => write!(writer, r#","trace_id":"{trace_id}","span_id":"{span_id}""#)?,
            LogFormat::Text => write!(writer, " trace_id={trace_id} span_id={span_id}")?,
        }
        writer.write_str(tail)
    }
}

impl LogFormat {
    /// Where the ids go in a formatted `line`: before the closing `}` of
    /// the JSON object, or before the text line's newline.
    fn end_of_fields(self, line: &str) -> usize {
        let end = match self {
            Self::Json => line.rfind('}'),
            Self::Text => line.rfind('\n'),
        };
        end.unwrap_or(line.len())
    }
}

/// The ids of the span the current OpenTelemetry context holds (the
/// entered `tracing` span, through the layer's context activation).
fn current_ids() -> Option<(TraceId, SpanId)> {
    Context::map_current(|context| {
        let span = context.span();
        let span = span.span_context();
        span.is_valid().then(|| (span.trace_id(), span.span_id()))
    })
}
