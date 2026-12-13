//! The data endpoints over a real database: query, doc, listen, live and
//! ping, with their shared fixture.
//!
//! # Modules
//!
//! - `lake`: the shared fixture (a server over a fresh database with `p1`
//!   and `d1`); the connection tests use it too.
//! - `query`, `doc`, `listen`, `mutate`, `actions`: one endpoint each
//!   (`query` with its overload, project-path, pushdown and slow-reader
//!   cases).
//! - `live`: live events, by host and by path.
//! - `listen_events`: commits reaching listeners, resume, read access.
//! - `listen_access`: a robot token's listener ends when the token is
//!   rotated or expires.
//! - `compression`: which `/data` answers are gzipped.
//! - `store_slots`: the pool's reserve under doc and body-endpoint bursts.
//! - `export_slots`: export admission and the export snapshot's lifetime.
//! - `references`: cross-dataset and internal incoming references, grants and ACLs.

mod actions;
mod compression;
mod doc;
mod export_slots;
pub(crate) mod lake;
mod listen;
mod listen_access;
mod listen_events;
mod live;
mod mutate;
mod query;
mod references;
mod store_slots;
