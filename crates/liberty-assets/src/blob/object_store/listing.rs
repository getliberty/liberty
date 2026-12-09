//! Listing the derivative sources ([`derived_sources`]) in key order, on
//! every backend, at a bounded cost per page.
//!
//! S3 and the in-memory store list objects in key order and resume after
//! any key (`start-after`, a B-tree range): a page is at most `limit`
//! objects, O(limit). The local filesystem walks its tree in directory
//! order and its offset listing walks the whole tree each time, so there
//! the page is taken from one `readdir` of `derived/` (the source
//! directories, sorted): O(sources) per page, no object read.
//!
//! The cursor is the last location a page listed, foreign or not, so a
//! page of objects we did not write still moves the listing on; only the
//! end of the listing answers `next: None`.

use ::object_store::ObjectStore;
use ::object_store::path::Path;
use futures_util::StreamExt as _;
use liberty_core::Sha256Hex;

use super::errors;
use crate::blob::key::{derived_dir_source, derived_source};
use crate::blob::{BlobError, BlobPrefix, DerivedCursor, DerivedSources};

/// How a backend lists `derived/` in key order, bounded per page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::blob) enum DerivedListing {
    /// Objects in key order, resumed after the cursor (S3, in-memory).
    Objects,
    /// The source directories of one sorted `readdir` (local filesystem).
    Directories,
}

/// [`crate::BlobStore::derived_sources`] over `store`, listed as `how`.
pub(super) async fn derived_sources(
    store: &dyn ObjectStore,
    how: DerivedListing,
    after: Option<&DerivedCursor>,
    limit: usize,
) -> Result<DerivedSources, BlobError> {
    let prefix = Path::from(BlobPrefix::derived().as_str());
    match how {
        DerivedListing::Objects => objects(store, &prefix, after, limit).await,
        DerivedListing::Directories => directories(store, &prefix, after, limit).await,
    }
}

/// At most `limit` objects after `after`. O(limit).
async fn objects(
    store: &dyn ObjectStore,
    prefix: &Path,
    after: Option<&DerivedCursor>,
    limit: usize,
) -> Result<DerivedSources, BlobError> {
    let mut listed = match after {
        Some(cursor) => store.list_with_offset(Some(prefix), &Path::from(cursor.0.as_str())),
        None => store.list(Some(prefix)),
    };
    let mut page = Page::default();
    for _ in 0..limit {
        let Some(meta) = listed.next().await else {
            return Ok(page.ended());
        };
        let meta = meta.map_err(errors::backend)?;
        let location = meta.location.as_ref();
        page.push(location, derived_source(location));
    }
    Ok(page.more())
}

/// At most `limit` source directories after `after`, from one listing of
/// `derived/`'s children. O(sources · log sources).
async fn directories(
    store: &dyn ObjectStore,
    prefix: &Path,
    after: Option<&DerivedCursor>,
    limit: usize,
) -> Result<DerivedSources, BlobError> {
    let listed = store
        .list_with_delimiter(Some(prefix))
        .await
        .map_err(errors::backend)?;
    for object in &listed.objects {
        foreign(object.location.as_ref());
    }
    let mut dirs: Vec<&str> = listed
        .common_prefixes
        .iter()
        .map(AsRef::as_ref)
        .filter(|dir| after.is_none_or(|cursor| *dir > cursor.0.as_str()))
        .collect();
    dirs.sort_unstable();
    let more = dirs.len() > limit;
    let mut page = Page::default();
    for dir in dirs.into_iter().take(limit) {
        page.push(dir, derived_dir_source(dir));
    }
    Ok(if more { page.more() } else { page.ended() })
}

/// The sources of one page, and the last location it listed.
#[derive(Default)]
struct Page {
    sources: Vec<Sha256Hex>,
    last: Option<String>,
}

impl Page {
    /// Records `location`, whose source is `source` (`None`: not ours).
    /// Locations come in key order, so a source's run is contiguous.
    fn push(&mut self, location: &str, source: Option<Sha256Hex>) {
        self.last = Some(location.to_owned());
        match source {
            None => foreign(location),
            Some(source) if self.sources.last() != Some(&source) => self.sources.push(source),
            Some(_) => {}
        }
    }

    /// The listing ended in this page.
    fn ended(self) -> DerivedSources {
        DerivedSources {
            sources: self.sources,
            next: None,
        }
    }

    /// The listing may go on after this page's last location.
    fn more(self) -> DerivedSources {
        DerivedSources {
            sources: self.sources,
            next: self.last.map(DerivedCursor),
        }
    }
}

/// Not written by us: never deleted by us.
fn foreign(location: &str) {
    tracing::warn!(
        location,
        "a foreign object under the derived prefix is left alone"
    );
}

#[cfg(test)]
mod tests;
