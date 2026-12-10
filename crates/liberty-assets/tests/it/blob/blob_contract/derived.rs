//! `contains` and the listing of derivative sources the GC pages through.

use bytes::Bytes;
use liberty_assets::{BlobKey, BlobStore as _};

use super::harness::{Harness, derived, sha};

pub(super) async fn contains_answers_whether_a_key_is_stored(h: Harness) {
    let key = BlobKey::blob(&sha(0));
    assert!(!h.blobs.contains(&key).await.expect("contains"));
    h.blobs
        .put(&key, Bytes::from_static(b"x"))
        .await
        .expect("put");
    assert!(h.blobs.contains(&key).await.expect("contains"));
    h.finish().await;
}

/// Pages of two cover every source, in key order, on every backend, and
/// the listing ends; a page may repeat the last source of the one before
/// (a source whose derivatives span both).
pub(super) async fn derived_sources_page_through_every_source(h: Harness) {
    for (source, variant) in [(1, 1), (1, 2), (2, 1), (3, 1), (3, 2), (3, 3)] {
        let bytes = Bytes::from_static(b"d");
        h.blobs
            .put(&derived(source, variant), bytes)
            .await
            .expect("put");
    }
    h.blobs
        .put(&BlobKey::blob(&sha(0)), Bytes::from_static(b"o"))
        .await
        .expect("an original is no derivative");
    let whole = h.blobs.derived_sources(None, 100).await.expect("one page");
    assert_eq!(
        (whole.sources, whole.next.is_some()),
        (vec![sha(1), sha(2), sha(3)], false)
    );
    let mut seen = Vec::new();
    let mut after = None;
    for _ in 0..10 {
        let page = h.blobs.derived_sources(after.as_ref(), 2).await;
        let page = page.expect("a page");
        assert!(page.sources.len() <= 2, "{:?}", page.sources);
        seen.extend(page.sources);
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    assert!(after.is_none(), "the listing ends");
    seen.dedup();
    assert_eq!(seen, [sha(1), sha(2), sha(3)]);
    h.finish().await;
}
