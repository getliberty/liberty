//! The server a session runs against, with the listener's document body
//! cache warm (the default) or cold (no capacity: every update's bodies
//! are read through the store, `document_after`).

use liberty_core::ListenLimits;
use liberty_store::Store;
use liberty_testkit::TestServer;

use crate::data::lake::server_with;

/// The listener's document body cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cache {
    /// The default capacity: an update rolls forward from the cached body.
    Warm,
    /// No capacity (`quick_cache` keeps no item heavier than it): every
    /// update reads the store and rolls back with its `revert`.
    Cold,
}

/// A server over `store` whose listeners use a `cache` body cache.
pub(super) async fn server(store: Store, cache: Cache) -> TestServer {
    let limits = match cache {
        Cache::Warm => ListenLimits::DEFAULT,
        Cache::Cold => ListenLimits {
            document_cache_bytes: 0,
            ..ListenLimits::DEFAULT
        },
    };
    server_with(store, |state| state.listen_limits(limits)).await
}
