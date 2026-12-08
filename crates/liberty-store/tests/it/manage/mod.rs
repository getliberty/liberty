//! The management plane: its schema (`0020_tenancy.sql`, `0021_webhooks.sql`,
//! `0022_project_organization.sql`, `0118_key_registry.sql`) and the
//! tenant-scoped catalog.

mod access_requests;
mod audit_log;
mod constraints;
mod fork;
mod overview;
mod overview_plans;
mod purge;
mod schema;
mod sealing_keys;
pub(crate) mod tenancy;
mod visibility;
mod writes;
