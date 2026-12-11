//! [`ApiError`], the kinds clients tell apart, and their rows of the wire
//! error table.
//!
//! - [`api`]: the [`ApiError`] enum.
//! - `table`: its wire-table mapping and constructors.
//! - [`subkinds`]: [`NotFoundKind`] and [`BadRequestKind`].

mod api;
mod subkinds;
mod table;

pub use api::ApiError;
pub use subkinds::{BadRequestKind, NotFoundKind};
