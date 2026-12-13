//! [`Allowlisted`]: the log export's allowlist, enforced where a record is
//! built. The bridge (`opentelemetry-appender-tracing`) turns every field of
//! an event into an attribute; it builds its records through the logger
//! provider it is given, so this adapter hands it records that take an
//! attribute only when its key is an [`AttributeKey`] (`allows_field` at
//! [`FieldSite::Event`], the check tidy's `telemetry-allowlist` shares).
//!
//! An event's bare Rust names (`%error`, `dataset = …`, `worker`) and any
//! unlisted key, `exception.message` (the bridge's name for an error
//! value's `Display`) included, never leave the process: they stay on the
//! local stdout lines, which are not filtered here. Safe by construction,
//! so a field is exported only by naming a catalog key (decision
//! `2026-12-17-log-export-allowlist`).
//!
//! The bridge formats a value before it offers it, so a dropped field
//! still costs its formatting: once per exported event field, as before.

use std::borrow::Cow;
use std::time::SystemTime;

use liberty_core::telemetry::{AttributeKey, FieldSite};
use opentelemetry::logs::{AnyValue, LogRecord, Logger, LoggerProvider, Severity};
use opentelemetry::{InstrumentationScope, Key, SpanId, TraceFlags, TraceId};
use opentelemetry_sdk::logs::{SdkLogRecord, SdkLogger, SdkLoggerProvider};

/// A logger provider, or a logger or record of one, whose records carry
/// allowlisted attributes only.
#[derive(Debug, Clone)]
pub(super) struct Allowlisted<T>(pub(super) T);

impl LoggerProvider for Allowlisted<SdkLoggerProvider> {
    type Logger = Allowlisted<SdkLogger>;

    fn logger_with_scope(&self, scope: InstrumentationScope) -> Self::Logger {
        Allowlisted(self.0.logger_with_scope(scope))
    }
}

impl Logger for Allowlisted<SdkLogger> {
    type LogRecord = Allowlisted<SdkLogRecord>;

    fn create_log_record(&self) -> Self::LogRecord {
        Allowlisted(self.0.create_log_record())
    }

    fn emit(&self, record: Self::LogRecord) {
        self.0.emit(record.0);
    }

    fn event_enabled(&self, level: Severity, target: &str, name: Option<&str>) -> bool {
        self.0.event_enabled(level, target, name)
    }
}

impl LogRecord for Allowlisted<SdkLogRecord> {
    fn set_event_name(&mut self, name: &'static str) {
        self.0.set_event_name(name);
    }

    fn set_target<T>(&mut self, target: T)
    where
        T: Into<Cow<'static, str>>,
    {
        self.0.set_target(target);
    }

    fn set_timestamp(&mut self, timestamp: SystemTime) {
        self.0.set_timestamp(timestamp);
    }

    fn set_observed_timestamp(&mut self, timestamp: SystemTime) {
        self.0.set_observed_timestamp(timestamp);
    }

    fn set_severity_text(&mut self, text: &'static str) {
        self.0.set_severity_text(text);
    }

    fn set_severity_number(&mut self, number: Severity) {
        self.0.set_severity_number(number);
    }

    fn set_body(&mut self, body: AnyValue) {
        self.0.set_body(body);
    }

    fn add_attributes<I, K, V>(&mut self, attributes: I)
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<Key>,
        V: Into<AnyValue>,
    {
        for (key, value) in attributes {
            self.add_attribute(key, value);
        }
    }

    /// Keeps the attribute only when `key` is listed: the one gate every
    /// attribute of an exported log record passes.
    fn add_attribute<K, V>(&mut self, key: K, value: V)
    where
        K: Into<Key>,
        V: Into<AnyValue>,
    {
        let key = key.into();
        if AttributeKey::allows_field(key.as_str(), FieldSite::Event) {
            self.0.add_attribute(key, value);
        }
    }

    fn set_trace_context(
        &mut self,
        trace_id: TraceId,
        span_id: SpanId,
        trace_flags: Option<TraceFlags>,
    ) {
        self.0.set_trace_context(trace_id, span_id, trace_flags);
    }
}
