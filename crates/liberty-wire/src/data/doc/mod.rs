//! The doc family: `GET /v{v}/data/doc/{dataset}/{ids}`.
//!
//! ## Modules
//!
//! - `params`: the URL parameters ([`DocParams`], [`AllVersionsParam`]).
//! - `body`: the response ([`DocResponse`], [`Omitted`], [`OmitReason`]).

mod body;
mod params;

pub use body::{DocResponse, OmitReason, Omitted};
pub use params::{AllVersionsParam, DocParams};
