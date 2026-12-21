//! The `liberty` commands, one file each: what `liberty <command>` does.
//! Their flags live in `config/` (serve) and `database` (shared database
//! flags); `seed` keeps its own small `SeedConfig`.
//!
//! # Modules
//!
//! - `serve`: `liberty serve`: checks, dev project, login URL, serving.
//! - `schema`: `liberty migrate` applies pending schema migrations,
//!   `liberty index create|list|drop` manages optional document indexes.
//! - `seed`: `liberty seed`: a project, a dataset and an NDJSON import.
//! - `import`: `liberty import`: a `sanity dataset export` archive into a
//!   dataset, or `liberty import-check` for offline inspection (`liberty-import`).
//! - `token`: `liberty token create|list|revoke`: project tokens
//!   (`token.*` catalog commands).
//! - `user`: local accounts, identity links and human instance administration.
//! - `member`: `liberty member add|remove`: project memberships.
//! - `org`, `instance`, `keys`, `hooks` (in `management`): `liberty org`,
//!   `liberty admin bootstrap`, `liberty audit prune`, `liberty key`
//!   and `liberty hook allow-network`.
//! - `role`: `liberty role set`: custom project roles.
//! - `sanity`: `liberty sanity` and `liberty env`: Sanity CLI wrapper.
//! - `assets`: `liberty assets access`: read or set the download policy.
//! - `shadow`: local snapshot and event replay verification.
//! - `management`: dedicated management transports and the local operator's calls.
//! - `import_compare`: offline content comparison after import.

pub(crate) mod assets;
pub(crate) mod import;
pub(crate) mod import_compare;
mod management;
pub(crate) mod member;
pub(crate) mod role;
pub(crate) mod sanity;
mod schema;
pub(crate) mod seed;
pub(crate) mod serve;
pub(crate) mod shadow;
pub(crate) mod token;
pub(crate) mod user;

pub(crate) use management::{console, dataset, hooks, instance, keys, mcp, operator, org, project};
pub(crate) use schema::{index, migrate};
