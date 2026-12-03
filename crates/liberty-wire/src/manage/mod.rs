//! Management-plane shapes.
//!
//! - `cors`: project CORS origins (MGMT-R §2.5).
//! - `graphql`: GraphQL API deploy, validate, list and execution bodies (MGMT-R §2.8, §6).
//! - `hooks`: the webhooks API's bodies and answers (MGMT-R §2.9).
//! - `schemas`: workspace manifests deployed by the CLI.
//! - `access`: current-user permission checks.
//! - `access_requests`: Studio's access and role requests.
//! - `invitations`: project invitations (MGMT-R §2.7).
//! - `organizations`: the organization list (MGMT-R §2.2).
//! - `projects`: project creation (MGMT-R §2.3).
//! - `robots`: robots (API tokens) over the Access API (MGMT-R §2.6).

pub mod access;
pub mod access_requests;
pub mod cors;
pub mod graphql;
pub mod hooks;
pub mod invitations;
pub mod organizations;
pub mod projects;
pub mod robots;
pub mod schemas;
