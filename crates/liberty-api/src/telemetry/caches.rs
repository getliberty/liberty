//! [`NodeCaches`]: the per-node caches of the request path, read at
//! collection time for `liberty.cache.{hits,misses,evictions}` by
//! `liberty.cache.name`. Each cache counts into its own
//! [`CacheStats`](liberty_core::telemetry::CacheStats) on its lookup path;
//! this only reads them, so nothing is counted twice and the request path
//! records nothing.

use std::fmt;
use std::sync::Arc;

use liberty_auth::{Authenticator, GrantCompiler};
use liberty_core::telemetry::{AttributeKey, CacheTally, ObservableCounter};
use liberty_groq::QueryCache;

use super::{Attribute, AttributeValue};
use crate::middleware::cors::ProjectOrigins;

/// The value of `liberty.cache.name`: a closed set, one per cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CacheName {
    /// Bearer tokens and sessions the authenticators read
    /// (`liberty_auth`'s credential cache, both readers summed).
    Credential,
    /// Parsed role-grant filters (`GrantCompiler`).
    GrantFilter,
    /// Each project's stored CORS origins (`ProjectOrigins`).
    CorsOrigins,
    /// Compiled GROQ queries (`QueryCache`).
    GroqCompile,
}

impl CacheName {
    const fn attribute(self) -> Attribute {
        Attribute {
            key: AttributeKey::LibertyCacheName,
            value: AttributeValue::Static(match self {
                Self::Credential => "credential",
                Self::GrantFilter => "grant_filter",
                Self::CorsOrigins => "cors_origins",
                Self::GroqCompile => "groq_compile",
            }),
        }
    }
}

/// Handles on the node's caches, shared with the server's collection
/// callbacks. Cheap to clone (four reference counts).
#[derive(Clone)]
pub struct NodeCaches {
    pub(crate) credentials: Arc<dyn Authenticator>,
    pub(crate) grant_filters: Arc<GrantCompiler>,
    pub(crate) cors_origins: ProjectOrigins,
    pub(crate) compiled_queries: Arc<QueryCache>,
}

impl NodeCaches {
    /// Emits the points of `instrument`, one per cache, from each cache's
    /// own counts; any other instrument emits none. Four tallies of three
    /// relaxed loads each, zero heap allocations.
    pub fn points(&self, instrument: ObservableCounter, emit: &mut dyn FnMut(u64, &[Attribute])) {
        let pick: fn(CacheTally) -> u64 = match instrument {
            ObservableCounter::CacheHits => |tally| tally.hits,
            ObservableCounter::CacheMisses => |tally| tally.misses,
            ObservableCounter::CacheEvictions => |tally| tally.evictions,
            ObservableCounter::OtlpRequestFailures
            | ObservableCounter::TransformCacheHits
            | ObservableCounter::TransformCacheRenders
            | ObservableCounter::TransformCacheWrites => return,
        };
        for (name, tally) in self.tallies() {
            emit(pick(tally), &[name.attribute()]);
        }
    }

    fn tallies(&self) -> [(CacheName, CacheTally); 4] {
        [
            (CacheName::Credential, self.credentials.credential_cache()),
            (CacheName::GrantFilter, self.grant_filters.stats()),
            (CacheName::CorsOrigins, self.cors_origins.stats()),
            (CacheName::GroqCompile, self.compiled_queries.stats()),
        ]
    }
}

impl fmt::Debug for NodeCaches {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeCaches").finish_non_exhaustive()
    }
}
