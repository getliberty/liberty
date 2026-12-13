//! The `liberty` commands, one file each: what `liberty <command>` does.
//! Their flags live in `config/` (serve) and `database` (shared database
//! flags); `seed` keeps its own small `SeedConfig`.
//!
//! # Modules
//!
//! - `serve`: `liberty serve`: checks, dev project, login URL, serving.
//! - `migrate`: `liberty migrate`: applies pending schema migrations.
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
pub(crate) mod migrate;
pub(crate) mod role;
pub(crate) mod sanity;
pub(crate) mod seed;
pub(crate) mod serve;
pub(crate) mod shadow;
pub(crate) mod token;
pub(crate) mod user;

pub(crate) use management::{console, dataset, hooks, instance, keys, mcp, operator, org, project};
