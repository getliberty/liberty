//! Asset ids (`image-<sha1>-<w>x<h>-<ext>`, `file-<sha1>-<ext>`), their CDN
//! paths (`/images/<project>/<dataset>/<sha1>-<w>x<h>.<ext>[/<name>]`,
//! `/files/<project>/<dataset>/<sha1>.<ext>[/<name>]`) and the content
//! digests they and the blob store are keyed by: the one home of this
//! syntax (M4 plan, "One source of truth"; code audit r2 row R2-33).
//!
//! Two spellings share one parser (`CdnAssetId: FromStr`, in `id.rs`) and
//! one writer per form (`text.rs`):
//!
//! - [`AssetId`], the strict id of an asset Liberty stores: its hash is a
//!   [`Sha1Hex`] (40 lowercase hex digits). Uploads, the catalog and the
//!   document builder use it.
//! - [`CdnAssetId`], what an `asset._ref` or a CDN URL may spell: any
//!   [`AssetHash`] of `A-Z a-z 0-9 _` (as `@sanity/image-url` accepts and
//!   its own tests use). [`CdnPath`] parses into it; `AssetId::try_from`
//!   narrows it, and an id that is not a SHA-1 names no stored asset.
//!
//! The wire keeps Sanity's SHA-1: clients compute it to deduplicate
//! uploads. Blob storage keys use SHA-256 ([`Sha256Hex`]), because SHA-1 is
//! collision-broken.

mod digest;
mod error;
mod id;
mod path;
mod text;

pub use digest::{Sha1Hex, Sha256Hex};
pub use error::{AssetIdError, CdnPathFault};
pub use id::{AssetId, CdnAssetId};
pub use path::CdnPath;
pub use text::{AssetFamily, AssetHash, AssetKind, Extension};
