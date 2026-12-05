//! Liberty's GraphQL APIs: a specification deployed with `sanity graphql
//! deploy`, served as an executable schema whose queries run as GROQ.
//!
//! # Architecture
//! - `spec/`: [`ApiSpec`] parses the stored deploy specification (the CLI's
//!   gen3 `GeneratedApiSpecification`), kept exactly as sent and
//!   identified by its [`SchemaRevision`]; `spec/filter_string.rs` turns
//!   each query's GROQ `filter` into data, never text to splice.
//! - `schema/`: [`ExecutableSchema`] builds the GraphQL schema from the
//!   specification with apollo-compiler (`types.rs`, scalar names in the one
//!   table `scalars.rs`), validates it, and indexes the facts the compiler
//!   needs per field, type and root query (`index.rs`).
//! - `diff/`: [`diff`] finds the breaking and dangerous changes between
//!   two schemas with graphql-js's change names and descriptions (a port of
//!   `findBreakingChanges`/`findDangerousChanges`; the deploy validation
//!   answers them).
//! - `compile/`: [`OperationDocument`] parses and validates GraphQL
//!   operations against [`ExecutableSchema`]; [`compile`] compiles one
//!   operation (with introspection and cost checks) into a [`CompiledQuery`]
//!   carrying one parameterized GROQ query and a result shaper.
//!
//! Pure: no I/O, no clock. Storage and HTTP serving live in
//! `liberty-store` and `liberty-api`.
//!
//! ## Invariants
//! - The stored specification text is never changed: [`ApiSpec::text`] is
//!   the text as sent, and the revision is derived from it.
//! - No text from a specification or a request is written into GROQ: a
//!   query's filter is parsed into `_type` values, and all values and
//!   variables are bound as GROQ parameters.
//! - Every scalar name maps through the one table in `schema/scalars.rs`.
//!
//! ## API boundary
//! Public: `ApiSpec`, `SchemaRevision`, `ExecutableSchema`, `diff`,
//! `SchemaChanges`, `Change`, `BreakingChangeType`, `DangerousChangeType`,
//! `OperationDocument`, `Variables`, `CompiledQuery`, `compile`,
//! `SpecError`, `FilterShapeError`, `CompileError`, `Error`, `Result`.
//! Everything else is `pub(crate)`.
//! Consumers (planned): `api`, `server`.
//!
//! ## Testing
//! Narrowest loop: `cargo nextest run -p liberty-graphql -E 'test(<name>)'`.
//! Fixture: `tests/specs/blog.json`, a gen3 specification in the CLI's
//! shapes.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod compile;
mod diff;
mod error;
mod schema;
mod spec;

pub use compile::{CompiledQuery, OperationDocument, Variables, compile};
pub use diff::{BreakingChangeType, Change, DangerousChangeType, SchemaChanges, diff};
pub use error::{CompileError, Error, FilterShapeError, Result, SpecError};
pub use schema::ExecutableSchema;
pub use spec::{ApiSpec, SchemaRevision};
