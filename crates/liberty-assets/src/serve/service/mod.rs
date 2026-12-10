//! [`ServeService`]: one CDN request → a typed [`ServeOutcome`].
//!
//! The order decides before it reads: the asset index (no SQL when warm),
//! access, `prepare` from the stored header facts (no bytes), the
//! conditional headers against the validators (a 304 or 412 renders
//! nothing), then the bytes: the stored blob for an original or a file
//! (ranged reads go to the store), the transform cache for a render, the
//! prepared description for `fm=json`. A warm transform (index and L1
//! hits) runs no SQL, no object-store call and no decode.
//!
//! # Modules
//!
//! - `entry`: [`ServeService`], its construction and the request's first
//!   steps (lookup, access, parameters).
//! - `steps`: an image's plan, a derived response, the stored bytes.
//! - `outcome`: the request and outcome types, and the body step.

mod entry;
mod outcome;
mod steps;

pub use self::entry::ServeService;
pub use self::outcome::{AssetResponse, ServeCounters, ServeOutcome, ServeRequest};
