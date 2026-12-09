use ::object_store::memory::InMemory;
use ::object_store::path::Path;
use ::object_store::{ObjectStore, ObjectStoreExt as _, PutPayload};
use liberty_core::Sha256Hex;

use super::{DerivedListing, derived_sources};

async fn put(store: &InMemory, key: &str) {
    store
        .put(&Path::from(key), PutPayload::from_static(b"x"))
        .await
        .expect("put");
}

/// A page of only foreign objects moves the cursor on, not back to the
/// start: the sources after them are still reached, either way of listing.
#[tokio::test]
async fn a_page_of_foreign_objects_does_not_end_the_listing() {
    let store = InMemory::new();
    let source = Sha256Hex::from_bytes([1; 32]);
    put(&store, "derived/00a/x").await;
    put(&store, "derived/00b/x").await;
    put(&store, &format!("derived/{source}/{source}")).await;
    let store: &dyn ObjectStore = &store;
    for how in [DerivedListing::Objects, DerivedListing::Directories] {
        let first = derived_sources(store, how, None, 2).await.expect("first");
        assert!(first.sources.is_empty(), "{how:?}");
        let next = first.next.expect("the listing goes on");
        let second = derived_sources(store, how, Some(&next), 2)
            .await
            .expect("second");
        assert_eq!(second.sources, [source], "{how:?}");
    }
}
