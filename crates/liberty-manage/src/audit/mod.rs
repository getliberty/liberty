//! The management audit log: one row per change or denial (`event`), its
//! write through the store (`record`), what it acts on (`subject`), and the type allowlist of what a row may contain
//! (`redact`).

mod event;
mod record;
mod redact;
mod subject;

pub use event::{AuditEvent, AuditOutcome};
pub(crate) use record::{record, record_job};
pub use redact::{Auditable, Change, Fields};
pub use subject::Subject;
