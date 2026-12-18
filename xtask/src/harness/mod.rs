//! The in-process Liberty of the stages that drive a real client against
//! it: `client-unit`, `client-integration` and `studio-e2e`. One assembly
//! of the server (`server.rs`: router, store, selected authenticator,
//! production limits) over one kind of run database (`database.rs`), so a
//! stage only states what differs: its host suffixes, catalog, user, CORS
//! policy and database.
//!
//! The harness runs the API in process.
//!
//! - `database`: the database an in-process Liberty serves from, on the checkout's test Postgres
//!   (`testdb`).
//! - `seed`: seeds harness users, projects, memberships, datasets, and documents.
//! - `server`: a Liberty server in process.
//! - `trace`: capturing the server's spans, so a failing case carries its trace.
//! - `authentication`: the credential source and membership role of a run.
//! - `issuer`: the loopback authorization endpoint for Studio sign-in.

mod authentication;
mod database;
mod issuer;
mod seed;
mod server;
mod trace;

pub(crate) use authentication::Authentication;
pub(crate) use database::{Database, DatabaseChoice};
pub(crate) use issuer::BrowserLogin;
pub(crate) use server::{Catalog, Server, ServerSpec, identity_catalog, identity_user, start};
pub(crate) use trace::{Capture, Traceparent};
