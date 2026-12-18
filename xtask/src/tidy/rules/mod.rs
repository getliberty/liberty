//! The tidy rules: one [`TidyRule`] per file, grouped by
//! topic, all listed in [`registry::ALL`]. Every rule reads the shared
//! [`crate::tidy::model::Model`].
//!
//! - `audits`: the audit docs' one row schema and id scheme (agentic/audit-row-id-unenforced,
//!   agentic/audit-format-lifecycle; structure audit §4).
//! - `capability`: a capability (`ScopeIssuer`, `is_authenticated`) is named
//!   only in the crates that hold it.
//! - `dependencies`: the crate DAG, I/O-free crates, gated features and
//!   workspace inheritance of dependencies and lints.
//! - `docs`: rules over the workspace's Markdown docs.
//! - `errors`: errors are never silent.
//! - `expectations`: the expectations lists: which suites have one, stale
//!   entries, lists only shrink.
//! - `facts`: every registered fact has one home.
//! - `fixture`: test fixture: runs one rule over a throwaway workspace of given files.
//! - `gaming`: anti-gaming rules (design spec §7.5) over non-test code.
//! - `js_catch`: `error-swallow` in the JavaScript glue below `xtask/` (the model's `Model::js`).
//! - `layout`: the source-layout rules.
//! - `near_duplicate`: one implementation per behaviour: no copied code and no near-copy of a
//!   function in product, xtask or console code.
//! - `parse`: every `.rs` file of the workspace parses.
//! - `public_api`: each library crate's committed `public-api.txt` snapshot.
//! - `registry`: the rule registry: the `TidyRule` trait and `ALL`, the one table of rules a run
//!   checks.
//! - `telemetry_allowlist`: every tracing span field and event field literal in product code is
//!   a key of the telemetry catalog (`AttributeKey`).
//! - `workspace`: rules over the workspace's configuration files (clippy
//!   configs, the root allow-list).

mod audits;
mod capability;
mod dependencies;
mod docs;
mod errors;
mod expectations;
mod facts;
#[cfg(test)]
pub(crate) mod fixture;
mod gaming;
mod js_catch;
mod layout;
mod near_duplicate;
mod parse;
mod public_api;
mod registry;
mod telemetry_allowlist;
mod workspace;

pub(crate) use audits::{AUDIT_DIR, COLUMNS, Severity, is_audit_doc, is_slug_id, tables};
pub(crate) use public_api::write as write_public_api;
pub(crate) use registry::{ALL, Reach, Requires, TidyRule};
