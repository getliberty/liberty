//! [`BlobKey`] and [`BlobPrefix`]: object-store keys, built only from
//! validated digests and our own staging ids, never from a client string
//! (no `From<&str>`, no `FromStr`, no public field).
//!
//! Layout: `blobs/<sha256>` (originals), `derived/<source sha256>/<cache
//! key>` (transforms, deleted with their source by prefix) and
//! `blobs/.staging/<uuid>` (uploads being hashed).

use liberty_core::Sha256Hex;

use super::staging::StagingId;

/// Where originals live, by SHA-256.
const BLOBS: &str = "blobs";
/// Where transforms live, under their source's SHA-256.
const DERIVED: &str = "derived";
/// Where streamed uploads wait until hashed (under [`BLOBS`], so no
/// derivative prefix can reach it).
const STAGING: &str = "blobs/.staging";

/// One object key: `blobs/<sha256>`, `derived/<sha256>/<cache key>` or
/// `blobs/.staging/<uuid>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlobKey(String);

impl BlobKey {
    /// `blobs/<sha256>`: the original bytes whose SHA-256 is `sha256`.
    pub fn blob(sha256: &Sha256Hex) -> Self {
        Self(format!("{BLOBS}/{sha256}"))
    }

    /// `derived/<source>/<cache key>`: a transform of `source`. The cache
    /// key is the SHA-256 the image engine computes for a prepared request.
    pub fn derived(source: &Sha256Hex, cache_key: &Sha256Hex) -> Self {
        Self(format!("{DERIVED}/{source}/{cache_key}"))
    }

    /// `blobs/.staging/<uuid>`: an upload not hashed yet.
    pub(super) fn staging(id: &StagingId) -> Self {
        Self(format!("{STAGING}/{id}"))
    }

    /// The staging key a store listing returned as `text`, rebuilt from its
    /// parsed id; `None` when `text` is not one of our staging keys.
    pub(super) fn staging_listed(text: &str) -> Option<Self> {
        let id = text.strip_prefix(STAGING)?.strip_prefix('/')?;
        StagingId::parse(id).map(|id| Self::staging(&id))
    }

    /// The key as the object store spells it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The source of a derived object a store listing returned as `text`;
/// `None` when `text` is not under `derived/<sha256>/`.
pub(super) fn derived_source(text: &str) -> Option<Sha256Hex> {
    let rest = text.strip_prefix(DERIVED)?.strip_prefix('/')?;
    let (source, _) = rest.split_once('/')?;
    source.parse().ok()
}

/// The source of a source directory a store listing returned as `text`
/// (`derived/<sha256>`); `None` for any other directory.
pub(super) fn derived_dir_source(text: &str) -> Option<Sha256Hex> {
    text.strip_prefix(DERIVED)?.strip_prefix('/')?.parse().ok()
}

/// A key prefix, always ending in `/`: `derived/<sha256>/` (a source's
/// derivatives) or `blobs/.staging/`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlobPrefix(String);

impl BlobPrefix {
    /// `derived/<source>/`: every transform of `source`.
    pub fn derived_of(source: &Sha256Hex) -> Self {
        Self(format!("{DERIVED}/{source}/"))
    }

    /// `blobs/.staging/`: every unfinished upload.
    pub fn staging() -> Self {
        Self(format!("{STAGING}/"))
    }

    /// `derived/`: every transform of every source.
    pub(super) fn derived() -> Self {
        Self(format!("{DERIVED}/"))
    }

    /// The prefix as the object store spells it (with the trailing `/`).
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
