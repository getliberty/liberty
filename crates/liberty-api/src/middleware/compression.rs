//! Response compression, from `tower-http` (`CompressionLayer`, gzip: the
//! encoding the workspace builds; brotli and zstd would be new
//! dependencies).
//!
//! Chosen per route, never by content type (`framework::Compression`):
//! the `/data` JSON answers (query results, documents: repetitive keys
//! that shrink several-fold), so an uploaded `application/json` asset is
//! always served as stored, and a listener stream (each event must reach
//! the client when it is written) never. Only bodies over [`MIN_BYTES`]
//! (smaller ones fit a packet or two either way), only when the client's
//! `Accept-Encoding` allows it, at [`CompressionLevel::Fastest`]: a
//! Studio-like list still shrinks 11-13× there, at a sixth of the default
//! level's CPU.
//!
//! The layer sits inside the router, so the connection's body wrapper
//! (`serve::body::Tracked`: the minimum response rate, write-stall
//! detection) sees the bytes that actually go on the wire.

use std::sync::Arc;

use axum::routing::MethodRouter;
use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::SizeAbove;

use crate::framework::Compression;
use crate::state::AppState;

/// Bodies of this many bytes or fewer are never compressed.
pub(crate) const MIN_BYTES: u16 = 1024;

/// `route` with the `compression` its endpoint chose.
pub(crate) fn apply(
    route: MethodRouter<Arc<AppState>>,
    compression: Compression,
) -> MethodRouter<Arc<AppState>> {
    match compression {
        Compression::Off => route,
        Compression::Gzip => route.layer(
            CompressionLayer::new()
                .quality(CompressionLevel::Fastest)
                .compress_when(SizeAbove::new(MIN_BYTES)),
        ),
    }
}
