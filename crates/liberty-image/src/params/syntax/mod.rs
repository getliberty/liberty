//! How a transform query string is read and written.
//!
//! ## Modules
//!
//! - `parse`: query string → [`TransformParams`](crate::params::TransformParams)
//!   through the `image_params!` table, under a `CompatPolicy`.
//! - `query`: the canonical query of a parameter set, the inverse of `parse`.
//! - `number`: exact decimals ([`Decimal`]) and integers, with range handling
//!   per policy.
//! - `values`: enumerated values (`fit`, `crop`, `flip`, `or`, `fm`, `cs`).
//! - `error`: [`ParamError`].

mod error;
mod number;
mod parse;
mod query;
mod values;

pub use error::ParamError;
pub use number::Decimal;
pub use values::{ColorSpace, Crop, Fit, Flip, HorizontalEdge, Rotation, VerticalEdge};
