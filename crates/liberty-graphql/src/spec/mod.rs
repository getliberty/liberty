//! The deploy specification (`sanity graphql deploy`'s `schema`):
//! [`ApiSpec`] parses it once and keeps it exactly as sent
//! (`api_spec.rs`), [`SchemaRevision`] identifies the text
//! (`revision.rs`), `model.rs` is its serde model, and `filter_string.rs`
//! turns each query's GROQ filter into data.

mod api_spec;
pub(crate) mod filter_string;
pub(crate) mod model;
mod revision;

pub use api_spec::ApiSpec;
pub use revision::SchemaRevision;
