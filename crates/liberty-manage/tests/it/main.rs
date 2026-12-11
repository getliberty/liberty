//! Integration tests of `liberty-manage`: this is the only test binary; add
//! one `mod <topic>;` per file in `tests/it/`.

mod access;
mod catalog;
mod cors;
mod datasets;
mod fake;
mod graphql;
#[cfg(unix)]
mod hooks;
mod instance;
#[cfg(unix)]
mod keys;
mod organizations;
mod permission;
mod policy;
mod principal;
mod projects;
#[cfg(unix)]
mod secrets;
mod service;
mod tenancy;
mod tokens;
mod webhook;
