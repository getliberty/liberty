//! `telemetry-allowlist`: a field literal of a `tracing` span or event in
//! product code is a key of the telemetry allowlist, the core
//! `AttributeKey` catalog (`liberty-core/src/telemetry/attribute.rs`), or,
//! on a span, one of the exporter's control fields (`SPAN_CONTROL_FIELDS`).
//! The span layer sends Liberty's span fields as they are (decision
//! `2026-12-04-observability-dependencies`, "Redaction"), so a span field
//! name is an exported attribute key: it is an `AttributeKey`
//! (`AttributeKey::allows_field`, the catalog's own check) or it is an
//! error. An unlisted event key would be dropped by the log export, so it
//! is an error too: the author meant it exported. The values a key may hold
//! are the catalog's to state; the redaction canary tests prove them.
//!
//! Judged: every field of a span (`#[instrument]`'s `fields(...)`
//! included), and every event field written as an attribute key (dotted,
//! `a.b`, or a string literal, `"a.b"`). An event's bare Rust names
//! (`%error`, `dataset = …`) are local line fields: the log export keeps
//! only listed keys (`liberty-server/src/telemetry/logs/allowlist.rs`), and each key is namespaced,
//! so a bare name never leaves the process. Never judged here:
//! format-string arguments (the log body) and values; the redaction
//! canaries prove those on the request paths.
//!
//! `#[instrument]` (`tracing::`, `::tracing::`, or inside `cfg_attr`)
//! records every argument of its function as a field unless told
//! otherwise, so it must say `skip_all` and name its fields explicitly; its
//! `ret` and `err` record a return value's or an error's text, so they are
//! refused.
//!
//! Read from the tokens of every `tracing::<macro>!` (or bare `<macro>!`)
//! call outside test code, `macro_rules!` bodies included: the event macros
//! (`trace!` … `error!`, `event!`) up to their format string, and the span
//! macros (`trace_span!` … `error_span!`, `span!`) after their name. Field
//! forms: `a.b = v`, `"a.b" = v`, `%a.b`, `?a.b`, `a.b`, and a `{ … }`
//! group of them. `target:`, `parent:` and `name:` are not fields.
//!
//! Reach: the files in scope (`Reach::Files`). A narrowed run (`tidy
//! --changed`, `verify --affected`) judges only the changed files, yet
//! renaming or removing an `AttributeKey` breaks no compilation (a field
//! name is free text): the call sites that still name the old key are
//! found by the full `tidy` (`verify`, `ready`), not by the narrowed one.
//!
//! # Modules
//!
//! - `rule`: [`TelemetryAllowlist`], the rule and its messages.
//! - `fields`: the fields each tracing macro call names.
//! - `instrument`: `#[instrument]` attributes and what they record.

mod fields;
mod instrument;
mod rule;

pub(crate) use rule::TelemetryAllowlist;
