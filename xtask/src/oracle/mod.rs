//! `cargo xtask oracle record`: the reference oracle recorder. It sends a
//! typed table of probes to the owner's dev project on the hosted API
//! (credentials in `.secrets/sanity-oracle.env`, gitignored) and writes one
//! normalized, secret-free fixture per probe to `conformance/fixtures/oracle/`.
//! The one place Liberty talks to Sanity's live API; run only
//! when the owner asks. Tests are offline: they cover normalization and the
//! table's shape, never a live call.
//!
//! - `command`: the arguments and dispatch.
//! - `credentials`: reading the secrets file.
//! - `probe`: the types of one probe and its steps.
//! - `probes`: the table, one row per probe, grouped by API area.
//! - `http`: the authenticated, paced HTTP client.
//! - `image`: an image answer summarized (dimensions, size, hash).
//! - `placeholder`: the kinds of secret and volatile value, and their placeholders.
//! - `normalize`: secrets and volatile values to typed placeholders, and back.
//! - `digest`: a kept archive's long strings written as their digest.
//! - `corpus_assets`: the migration corpus's generated images and files (`oracle corpus`).
//! - `fixture`: the fixture file and the reading of an answer's body.
//! - `record`: the recording loop, its scratch datasets and teardown.

mod command;
mod corpus_assets;
mod credentials;
mod digest;
pub(crate) mod fixture;
mod http;
mod image;
mod normalize;
mod placeholder;
mod probe;
mod probes;
mod record;

#[cfg(test)]
mod tests;

pub use command::{Args, run};
