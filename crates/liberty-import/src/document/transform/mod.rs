//! The pure document transform of an export line (no I/O): `_sanityAsset`
//! pointers restored, reference clean-up rules applied, literal CDN URLs
//! counted.
//!
//! - `options`: the typed options and summary of [`transform_document`].
//! - `pointer`: copy-on-write `MAX_DEPTH`-bounded traversal restoring
//!   `_sanityAsset` pointers in place.
//! - `references`: `@sanity/import` reference clean-up rules (one table).
//! - `urls`: `_sanityAsset` URI parsing (Q8 remote refusal) and Q7 literal CDN
//!   URL counting.

mod options;
mod pointer;
mod references;
mod urls;

pub use options::{TransformOptions, TransformReport};
pub use pointer::transform_document;
pub(crate) use pointer::transform_with;
pub use references::{REFERENCE_CLEANUP_RULES, ReferenceRule, ReferenceRuleKind};
pub(crate) use urls::RemoteAssets;
