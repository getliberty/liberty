//! CORS for browser clients (the Studio, apps) calling `<projectId>.<apiHost>`:
//! who may call, decided once per request that carries an `Origin`, and
//! answered through `tower-http`'s `CorsLayer`.
//! - `policy`: [`CorsPolicy`], the operator's settings, fixed at start.
//! - `origins`: [`ProjectOrigins`], each project's stored origins, compiled
//!   once and cached per node, revalidated against `cors_generation` by the
//!   server's periodic worker ([`CorsRevalidation`]).
//! - `source`: [`OriginSource`], the port the cache reads through, and its
//!   store adapter.
//! - `decision`: [`decide`], the one verdict for a request's `Origin`.
//! - `layer`: [`apply`], the middleware that asks [`decide`] and the layer
//!   that answers.
//!
//! **Security (human review):** these rules decide which websites a
//! browser lets read answers and send credentials.

mod decision;
mod layer;
mod origins;
mod policy;
mod source;

pub(crate) use decision::decide;
pub(crate) use layer::apply;
pub use origins::CorsRevalidation;
pub(crate) use origins::ProjectOrigins;
pub use policy::CorsPolicy;
pub(crate) use source::OriginSource;
