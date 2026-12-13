//! Realtime collaboration: several Studio-like clients on one document
//! pair (published and draft) write as Studio does and apply each other's
//! listener events as Studio does; after every session each client's
//! copies equal the stored documents, every event arrived once, in commit
//! order, on an unbroken revision chain (BUG-TWO-TABS; human review:
//! listen ordering).
//!
//! # Modules
//!
//! - `client`: a Studio-like client, how it listens, and its checks.
//! - `copies`: its copies, kept as Studio keeps HEAD.
//! - `wire`: its listen request, events and snapshots over HTTP.
//! - `replay`: the mutation-replay reconstruction.
//! - `edits`: form edits and the patches Studio sends for them.
//! - `steps`: a session's steps and running them.
//! - `servers`: the server, with a warm or a cold body cache.
//! - `scripted`: fixed sessions.
//! - `random`: seeded random sessions, shrunk to a minimal failing one.

mod client;
mod copies;
mod edits;
mod random;
mod replay;
mod scripted;
mod servers;
mod steps;
mod wire;
