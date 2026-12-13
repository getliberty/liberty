//! End-to-end HTTP write-grant enforcement tests (M5 Task G2b; human review:
//! auth). Covers per-document `create`/`update`/`editHistory` checks on
//! `/data/mutate` and `/data/actions`, query selection read grants,
//! `contributor` draft-vs-publish rules, `system.group` write refusal,
//! comments addon write grants, project infrastructure grants, and the
//! per-kind matrix (`kinds`) of audit `api/mutate-grant-gate`.

mod actions;
mod control;
pub(crate) mod fixture;
mod kinds;
mod mutations;
mod scheduler;
mod security;
mod security_batch;
mod security_probes;
