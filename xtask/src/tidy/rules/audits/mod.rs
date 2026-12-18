//! `audit-row-id`: the audit docs' one row schema and id scheme
//! (agentic/audit-row-id-unenforced, agentic/audit-format-lifecycle;
//! structure audit §4). [`table`] is the schema and its parser, shared with
//! `cargo xtask new audit-row`; [`legacy`] the frozen numbered ids; [`rule`]
//! the checks.
//!
//! - `legacy`: the frozen legacy row ids: numbered rows of the audits before the `<area>/<slug>`
//!   scheme (structure audit §4).
//! - `rule`: every audit document uses one row schema (`COLUMNS`) with a
//!   typed severity and status, ids of the `<area>/<slug>` scheme (or a frozen legacy id) unique
//!   across all audit docs, and no hand-typed counts.
//! - `table`: the audit row schema and the parser of audit tables.

mod legacy;
mod rule;
mod table;

pub(crate) use rule::AuditRows;
pub(crate) use table::{AUDIT_DIR, COLUMNS, Severity, is_audit_doc, is_slug_id, tables};
