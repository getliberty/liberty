//! `cargo xtask tidy`: repository hygiene and structure rules.
//!
//! One run builds one [`model::Model`] of the workspace (each source file
//! read once, each `.rs` file lexed and parsed once with `syn`), then runs every rule
//! of the registry `rules::ALL` over it ([`check`]); the baseline is applied
//! last. A rule lives under `rules/` (one file, or one directory for a rule
//! with several parts) implementing `rules::TidyRule`; `tidy/` itself keeps
//! only the shared machinery: the model, findings, the baseline, the run
//! (`check`, `command`) and the git bases (`merge_base`).
//!
//! - `baseline`: the baseline: findings that predate their rule, listed in
//!   `.config/tidy-baseline.toml` as `(rule, path, count)`.
//! - `check`: runs every rule of the registry over one model of the workspace, then applies the
//!   baseline.
//! - `command`: one line per error (`path:line: rule: fix`), silent when clean; fails on any error.
//! - `decisions`: where decision records live.
//! - `finding`: what tidy reports: a `Finding` names the `Rule` it breaks and how badly.
//! - `ratchet`: the count ratchet behind every shrink-only baseline: allowed counts per key, judged
//!   against a run and against the base revision.
//! - `rule`: every rule tidy enforces, by the id a finding reports.
//! - `git_fixture`: throwaway git repositories for the base-revision tests.
//! - `integration_branch`: the integration branch a branch merges into, as git records it: the
//!   branch's upstream (`git branch --set-upstream-to=<integration branch>`).
//! - `merge_base`: the base revision the monotonic rule compares against, and running `git`.
//! - `model`: the workspace model every tidy rule reads.
//! - `rules`: the tidy rules: one `TidyRule` per file, grouped by topic, all listed
//!   in `registry::ALL`.

mod baseline;
mod check;
mod command;
mod decisions;
mod finding;
#[cfg(test)]
pub(crate) mod git_fixture;
mod integration_branch;
mod merge_base;
mod model;
pub(crate) mod ratchet;
mod rule;
mod rules;

pub use baseline::{BASELINE_PATH, apply_baseline};
pub use check::{Scope, check, check_changed, check_scoped};
pub(crate) use command::regenerate;
pub use command::{Args, run};
use decisions::DECISIONS;
pub use finding::{Finding, Severity};
pub(crate) use merge_base::selection_base_warned;
pub use merge_base::{Base, BaseSource, GitRev, changed_files, integrity_base, selection_base};
pub use rule::Rule;
pub(crate) use rules::{
    AUDIT_DIR, COLUMNS as AUDIT_COLUMNS, Severity as AuditSeverity, is_audit_doc, is_slug_id,
    tables as audit_tables,
};
