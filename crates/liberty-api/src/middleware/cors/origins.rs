//! [`ProjectOrigins`]: each project's stored CORS origins, compiled once
//! into an [`OriginSet`] and cached per node (compile-once / run-many).
//!
//! - **Hot path:** a hit is one sharded hash lookup and the set's decision;
//!   no database. A miss loads the project once (single-flight: concurrent
//!   misses share one load), absent projects included, so a host naming
//!   no project cannot make every request read the database.
//! - **Invalidation:** every origin add and delete bumps
//!   `projects.cors_generation` in its own statement. A revalidation pass
//!   ([`CorsRevalidation::pass`], run by the server's periodic worker each
//!   [`REVALIDATE`]) reads the generations of every cached project in one
//!   statement and drops each entry whose generation moved, so a change
//!   made on any node (or by the `liberty` CLI) applies on every node
//!   within two periods. A failed pass drops every entry, and entries are
//!   served only within two periods of the start of the last pass that
//!   succeeded ([`Trust`]): when passes fail or stop (no worker runs), every
//!   request reads the database (fail closed).
//! - **Memory:** bounded by [`CACHED_RULES`] origins across all projects
//!   (S3-FIFO eviction, `quick_cache`).
//! - **Counts:** a decision answered from the cache is a hit, one that
//!   waited for or ran a load a miss, an entry the bound dropped an
//!   eviction ([`ProjectOrigins::stats`], `liberty.cache.name` =
//!   `cors_origins`); a pass's drops are invalidations, not evictions.
//!
//! **Security (human review):** a stored origin that does not parse allows
//! nothing and is logged; a failed load allows nothing for that request.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use http::HeaderValue;
use liberty_auth::Trust;
use liberty_core::ProjectId;
use liberty_core::telemetry::{CacheStats, CacheTally, CountEvictions};
use liberty_manage::cors::{CorsDecision, CorsOrigin, CorsRule, OriginSet};
use liberty_store::{CorsGeneration, ProjectCors, StoreError};
use quick_cache::sync::Cache;
use quick_cache::{DefaultHashBuilder, Weighter};

use super::OriginSource;

/// How often the cached generations are compared with the database: the
/// bound on how long a deleted origin stays allowed is twice this.
pub(crate) const REVALIDATE: Duration = Duration::from_secs(1);

/// Origins cached across all projects (each project also counts one).
pub(crate) const CACHED_RULES: u64 = 1 << 16;

/// Projects expected in the cache, for its sizing only.
const EXPECTED_PROJECTS: usize = 4096;

/// The per-node cache of stored project origins. Cheap to clone.
#[derive(Clone)]
pub(crate) struct ProjectOrigins {
    inner: Arc<Inner>,
}

struct Inner {
    source: Arc<dyn OriginSource>,
    entries: Cache<ProjectId, Arc<Compiled>, RuleWeight, DefaultHashBuilder, CountEvictions>,
    stats: Arc<CacheStats>,
    revalidate: Duration,
    /// Until two periods after the start of the last pass that succeeded.
    trust: Trust,
}

/// A project's origins as of `generation` (`None`: no such project).
struct Compiled {
    generation: Option<CorsGeneration>,
    set: OriginSet,
    rules: u64,
}

/// An entry weighs its origins, plus one for itself.
#[derive(Clone)]
struct RuleWeight;

impl Weighter<ProjectId, Arc<Compiled>> for RuleWeight {
    fn weight(&self, _: &ProjectId, compiled: &Arc<Compiled>) -> u64 {
        compiled.rules.saturating_add(1)
    }
}

impl ProjectOrigins {
    /// A cache over `source`, with the default bounds.
    pub(crate) fn new(source: impl OriginSource) -> Self {
        Self::with_bounds(Arc::new(source), CACHED_RULES, REVALIDATE)
    }

    /// A cache over `source` holding at most `rules` origins, revalidated
    /// every `revalidate`.
    pub(crate) fn with_bounds(
        source: Arc<dyn OriginSource>,
        rules: u64,
        revalidate: Duration,
    ) -> Self {
        let stats = Arc::new(CacheStats::new());
        let evictions = CountEvictions(Arc::clone(&stats));
        let hasher = DefaultHashBuilder::default();
        Self {
            inner: Arc::new(Inner {
                source,
                entries: Cache::with(EXPECTED_PROJECTS, rules, RuleWeight, hasher, evictions),
                stats,
                revalidate,
                trust: Trust::new(revalidate.saturating_mul(2)),
            }),
        }
    }

    /// The verdict of `project`'s stored origins for `origin`. Without a
    /// pass that succeeded within two periods, the database's, uncached.
    pub(crate) async fn decide(&self, project: &ProjectId, origin: &HeaderValue) -> CorsDecision {
        let cached = if !self.inner.trust.holds() {
            self.inner.stats.miss();
            self.inner.load(project).await
        } else if let Some(compiled) = self.inner.entries.get(project) {
            self.inner.stats.hit();
            Ok(compiled)
        } else {
            self.inner.stats.miss();
            let load = self.inner.load(project);
            self.inner.entries.get_or_insert_async(project, load).await
        };
        match cached {
            Ok(compiled) => compiled.set.decide(origin),
            Err(error) => {
                tracing::error!(
                    %project,
                    %error,
                    "loading the project's CORS origins failed; the request gets no CORS headers"
                );
                CorsDecision::Deny
            }
        }
    }
}

impl ProjectOrigins {
    /// Its lookups and evictions so far (`liberty.cache.*`).
    pub(crate) fn stats(&self) -> CacheTally {
        self.inner.stats.tally()
    }

    /// The handle the server's periodic worker revalidates it through.
    pub(crate) fn revalidation(&self) -> CorsRevalidation {
        CorsRevalidation {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// This node's CORS origin cache, as the server's periodic worker sees it:
/// one revalidation pass per [`Self::period`]. Cheap to clone.
#[derive(Clone)]
pub struct CorsRevalidation {
    inner: Arc<Inner>,
}

impl CorsRevalidation {
    /// The time between two passes ([`REVALIDATE`]).
    pub fn period(&self) -> Duration {
        self.inner.revalidate
    }

    /// One pass: drops every entry whose generation moved (one statement).
    /// A failure drops every entry and nothing is served from the cache
    /// until a pass succeeds.
    pub async fn pass(&self) -> Result<(), StoreError> {
        self.inner.sweep().await
    }
}

impl Inner {
    async fn load(&self, project: &ProjectId) -> Result<Arc<Compiled>, StoreError> {
        Ok(Arc::new(match self.source.load(project).await? {
            Some(cors) => compile(project, cors),
            None => Compiled {
                generation: None,
                set: OriginSet::default(),
                rules: 0,
            },
        }))
    }

    /// Drops every entry whose generation is no longer the stored one;
    /// renews the trust from the pass's start, or on failure drops every
    /// entry and withdraws it.
    async fn sweep(&self) -> Result<(), StoreError> {
        let started = self.trust.now();
        let cached: Vec<(ProjectId, Option<CorsGeneration>)> = self
            .entries
            .iter()
            .map(|(project, compiled)| (project, compiled.generation))
            .collect();
        let projects: Vec<ProjectId> = cached.iter().map(|(project, _)| project.clone()).collect();
        let stored: HashMap<ProjectId, CorsGeneration> = if projects.is_empty() {
            HashMap::new()
        } else {
            match self.source.generations(&projects).await {
                Ok(stored) => stored.into_iter().collect(),
                Err(error) => {
                    self.entries.clear();
                    self.trust.lapse();
                    return Err(error);
                }
            }
        };
        for (project, generation) in cached {
            if stored.get(&project).copied() != generation {
                // Only the entry that was compared: a newer load stays.
                self.entries
                    .remove_if(&project, |compiled| compiled.generation == generation);
            }
        }
        self.trust.renew(started);
        Ok(())
    }
}

/// Compiles `cors`. A stored origin that no longer parses (written by
/// another version) allows nothing: it is logged and left out, the other
/// origins still apply. Deleting and adding it again repairs it.
fn compile(project: &ProjectId, cors: ProjectCors) -> Compiled {
    let mut rules = Vec::with_capacity(cors.origins.len());
    let mut weight = 0_u64;
    for row in cors.origins {
        let rule = CorsOrigin::parse(&row.origin)
            .and_then(|origin| CorsRule::new(origin, row.allow_credentials));
        match rule {
            Ok(rule) => {
                rules.push(rule);
                weight = weight.saturating_add(1);
            }
            Err(error) => tracing::error!(
                %project,
                cors_id = row.id.into_inner(),
                %error,
                "a stored CORS origin does not parse; it allows nothing until it is deleted \
                 and added again"
            ),
        }
    }
    Compiled {
        generation: Some(cors.generation),
        set: OriginSet::new(rules),
        rules: weight,
    }
}

impl fmt::Debug for ProjectOrigins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectOrigins")
            .field("projects", &self.inner.entries.len())
            .field("revalidate", &self.inner.revalidate)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
pub(super) mod tests;
