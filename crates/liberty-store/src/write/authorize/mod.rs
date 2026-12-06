//! Per-document write-grant authorization invoked before planning (precheck)
//! and once per planned commit before `commit_txn` (M5 Task G2b; human review:
//! auth).
//!
//! - `grants`: [`WriteGrants`], [`WriteAuthorizer`], [`GrantAuthorizer`], and
//!   per-document transition checks.
//! - `precheck`: pre-plan `system.group`, mutation, and copy-from-base checks.
//! - `precheck_actions`: pre-plan document and version action checks.
//! - `precheck_variants`: pre-plan variant definition and document checks.
//! - `precheck_release`: pre-plan content release action checks.
//! - `purge`: [`PurgeScope`], resolving which deletes requested `purge: true`
//!   (`editHistory`).

mod grants;
mod precheck;
mod precheck_actions;
mod precheck_release;
mod precheck_variants;
mod purge;

pub use grants::WriteGrants;
pub(crate) use grants::{GrantAuthorizer, WriteAuthorizer, deny_dataset_write};
pub(crate) use precheck::precheck_commit;
pub(crate) use precheck_release::{precheck_release, precheck_unarchive_doc};
pub(crate) use purge::{PurgeScope, locate_denied_purge};
