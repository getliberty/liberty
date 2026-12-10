//! Serving assets: the pure HTTP primitives (headers, ranges,
//! conditionals, disposition; M4 Task A5) and the service that resolves a
//! CDN request to a typed response (M4 Task A10).

mod asset_index;
mod cdn_query;
mod conditional;
mod disposition;
mod headers;
mod policy;
mod range;
mod resolve;
mod service;

pub use cdn_query::CdnQuery;
pub use conditional::Conditional;
pub use disposition::Naming;
pub use headers::{ResponseHeaders, ServeHeaderError, derived_etag, original_etag};
pub use policy::{
    ContentSource, Delivery, Negotiation, Representation, Revalidated, ServePolicy, Validators,
};
pub use resolve::{AssetLocation, AssetLocator, CdnTarget, StoredAsset};
pub use service::{AssetResponse, ServeCounters, ServeOutcome, ServeRequest, ServeService};
