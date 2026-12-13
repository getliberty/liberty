//! The asset CDN routes over a real database and an in-memory blob store
//! (M4 Task A10).
//!
//! # Modules
//!
//! - `fixture`: the server and the seeding of assets.
//! - `images`: `/images/…`, originals and transforms, lookup and errors.
//! - `files`: `/files/…`, ranges, revalidation and the response headers.
//! - `hosts`: the API hosts and the CDN host.
//! - `load`: shedding before any read.
//!
//! Who may read an asset is the authz matrix (`assets_authz`); attacks on
//! the routes are the security suite (`assets_security`). Both use
//! `fixture`.

mod files;
pub(crate) mod fixture;
mod hosts;
mod images;
mod load;
