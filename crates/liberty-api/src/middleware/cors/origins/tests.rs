//! The cache over a fake source that counts its reads: work per request
//! (one load per project and node), invalidation by generation, failures
//! that fail closed, and the memory bound.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::{BoxFuture, join_all, ready};
use http::HeaderValue;
use liberty_core::{ProjectId, Timestamp};
use liberty_manage::cors::CorsDecision;
use liberty_store::{CorsGeneration, CorsOriginRow, ProjectCors, StoreError};

use super::{CACHED_RULES, ProjectOrigins, REVALIDATE};
use crate::middleware::cors::OriginSource;

/// A stored origin row.
pub(crate) fn stored(id: i64, origin: &str, allow_credentials: bool) -> CorsOriginRow {
    CorsOriginRow {
        id: id.try_into().unwrap(),
        origin: origin.to_owned(),
        allow_credentials,
        created_at: Timestamp::from_micros(0).unwrap(),
    }
}

/// Projects and their origins in memory, with read counters and a switch
/// that makes every read fail.
#[derive(Default)]
pub(crate) struct FakeSource {
    projects: Mutex<HashMap<ProjectId, ProjectCors>>,
    writes: AtomicI64,
    pub(crate) loads: AtomicUsize,
    pub(crate) sweeps: AtomicUsize,
    pub(crate) failing: AtomicBool,
}

impl FakeSource {
    pub(crate) fn new<const N: usize>(projects: [(&str, Vec<CorsOriginRow>); N]) -> Arc<Self> {
        let source = Self::default();
        for (project, origins) in projects {
            source.set(project, origins);
        }
        Arc::new(source)
    }

    /// Replaces `project`'s origins, bumping its generation as a store
    /// write does.
    pub(crate) fn set(&self, project: &str, origins: Vec<CorsOriginRow>) {
        let generation = CorsGeneration::new(self.writes.fetch_add(1, Ordering::SeqCst));
        let cors = ProjectCors {
            generation,
            origins,
        };
        self.projects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(project.parse().unwrap(), cors);
    }

    fn failure(&self) -> Option<StoreError> {
        self.failing
            .load(Ordering::SeqCst)
            .then_some(StoreError::Invariant("the fake store is down"))
    }
}

impl OriginSource for Arc<FakeSource> {
    fn load<'a>(
        &'a self,
        project: &'a ProjectId,
    ) -> BoxFuture<'a, Result<Option<ProjectCors>, StoreError>> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        let projects = self.projects.lock().unwrap_or_else(PoisonError::into_inner);
        Box::pin(ready(match self.failure() {
            Some(error) => Err(error),
            None => Ok(projects.get(project).cloned()),
        }))
    }

    fn generations<'a>(
        &'a self,
        projects: &'a [ProjectId],
    ) -> BoxFuture<'a, Result<Vec<(ProjectId, CorsGeneration)>, StoreError>> {
        self.sweeps.fetch_add(1, Ordering::SeqCst);
        let stored = self.projects.lock().unwrap_or_else(PoisonError::into_inner);
        Box::pin(ready(match self.failure() {
            Some(error) => Err(error),
            None => Ok(projects
                .iter()
                .filter_map(|id| stored.get(id).map(|cors| (id.clone(), cors.generation)))
                .collect()),
        }))
    }
}

fn project(id: &str) -> ProjectId {
    id.parse().unwrap()
}

const STUDIO: HeaderValue = HeaderValue::from_static("https://studio.example");
const SITE: HeaderValue = HeaderValue::from_static("https://site.example");
const ALLOWED: CorsDecision = CorsDecision::Allow { credentials: true };

fn studio_only(source: &Arc<FakeSource>) -> ProjectOrigins {
    source.set("p1", vec![stored(1, "https://studio.example", true)]);
    ProjectOrigins::with_bounds(Arc::new(Arc::clone(source)), CACHED_RULES, REVALIDATE)
}

#[tokio::test]
async fn a_project_is_read_once_per_node_however_many_requests_ask() {
    let source = FakeSource::new([]);
    let origins = studio_only(&source);
    let p1 = project("p1");
    let studio = STUDIO;
    let concurrent = join_all((0..64).map(|_| origins.decide(&p1, &studio))).await;
    assert!(concurrent.iter().all(|decision| *decision == ALLOWED));
    for _ in 0..1000 {
        assert_eq!(origins.decide(&p1, &SITE).await, CorsDecision::Deny);
    }
    assert_eq!(
        source.loads.load(Ordering::SeqCst),
        1,
        "one load, single-flight"
    );
    let absent = project("nosuch");
    for _ in 0..100 {
        assert_eq!(origins.decide(&absent, &STUDIO).await, CorsDecision::Deny);
    }
    assert_eq!(
        source.loads.load(Ordering::SeqCst),
        2,
        "an absent project is cached too"
    );
}

#[tokio::test]
async fn a_moved_generation_is_read_again_and_an_unmoved_one_is_kept() {
    let source = FakeSource::new([]);
    let origins = studio_only(&source);
    let p1 = project("p1");
    assert_eq!(origins.decide(&p1, &STUDIO).await, ALLOWED);
    origins.inner.sweep().await.unwrap();
    assert_eq!(origins.decide(&p1, &STUDIO).await, ALLOWED);
    assert_eq!(source.loads.load(Ordering::SeqCst), 1, "unchanged: kept");

    source.set("p1", vec![stored(2, "https://site.example", false)]);
    assert_eq!(
        origins.decide(&p1, &STUDIO).await,
        ALLOWED,
        "stale until the sweep"
    );
    origins.inner.sweep().await.unwrap();
    assert_eq!(origins.decide(&p1, &STUDIO).await, CorsDecision::Deny);
    let open = CorsDecision::Allow { credentials: false };
    assert_eq!(origins.decide(&p1, &SITE).await, open);
    assert_eq!(source.loads.load(Ordering::SeqCst), 2);

    // A project created after it was cached as absent is read again.
    let p9 = project("p9");
    assert_eq!(origins.decide(&p9, &SITE).await, CorsDecision::Deny);
    source.set("p9", vec![stored(3, "https://site.example", true)]);
    origins.inner.sweep().await.unwrap();
    assert_eq!(origins.decide(&p9, &SITE).await, ALLOWED);
}

/// The cache starts no task of its own: the server's worker runs the
/// passes. Without one, a change still applies within two periods: the
/// cache stops serving (fail closed) and every request reads the database.
#[tokio::test]
async fn without_passes_a_change_applies_within_two_periods() {
    let source = FakeSource::new([]);
    source.set("p1", vec![stored(1, "https://studio.example", true)]);
    let period = Duration::from_millis(250);
    let origins = ProjectOrigins::with_bounds(Arc::new(Arc::clone(&source)), CACHED_RULES, period);
    let p1 = project("p1");
    assert_eq!(origins.decide(&p1, &STUDIO).await, ALLOWED);
    source.set("p1", Vec::new());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while origins.decide(&p1, &STUDIO).await != CorsDecision::Deny {
        assert!(tokio::time::Instant::now() < deadline, "never revalidated");
        tokio::time::sleep(period / 5).await;
    }
    assert_eq!(source.sweeps.load(Ordering::SeqCst), 0, "no pass ran");

    // A pass renews the trust: the cache serves again.
    origins.revalidation().pass().await.unwrap();
    assert_eq!(origins.revalidation().period(), period);
    let deny = CorsDecision::Deny;
    assert_eq!(origins.decide(&p1, &STUDIO).await, deny);
    let loads = source.loads.load(Ordering::SeqCst);
    assert_eq!(origins.decide(&p1, &STUDIO).await, deny);
    assert_eq!(source.loads.load(Ordering::SeqCst), loads, "served cached");
}

#[tokio::test]
async fn failures_fail_closed_and_are_not_cached() {
    let source = FakeSource::new([]);
    let origins = studio_only(&source);
    let p1 = project("p1");
    source.failing.store(true, Ordering::SeqCst);
    assert_eq!(origins.decide(&p1, &STUDIO).await, CorsDecision::Deny);
    source.failing.store(false, Ordering::SeqCst);
    assert_eq!(
        origins.decide(&p1, &STUDIO).await,
        ALLOWED,
        "a failed load is not kept"
    );

    source.failing.store(true, Ordering::SeqCst);
    origins.inner.sweep().await.unwrap_err();
    assert_eq!(
        origins.inner.entries.len(),
        0,
        "a failed sweep drops every entry"
    );
    assert_eq!(origins.decide(&p1, &STUDIO).await, CorsDecision::Deny);
    source.failing.store(false, Ordering::SeqCst);
    let loads = source.loads.load(Ordering::SeqCst);
    for _ in 0..3 {
        assert_eq!(origins.decide(&p1, &STUDIO).await, ALLOWED);
    }
    assert_eq!(
        source.loads.load(Ordering::SeqCst) - loads,
        3,
        "after a failed pass nothing is served from the cache"
    );
}

#[tokio::test]
async fn a_stored_origin_that_does_not_parse_allows_nothing_and_the_rest_apply() {
    let source = FakeSource::new([(
        "p1",
        vec![
            stored(1, "not an origin", true),
            stored(2, "*", true),
            stored(3, "https://studio.example", true),
        ],
    )]);
    let origins = ProjectOrigins::new(Arc::clone(&source));
    let p1 = project("p1");
    assert_eq!(origins.decide(&p1, &STUDIO).await, ALLOWED);
    let other = HeaderValue::from_static("https://other.example");
    assert_eq!(origins.decide(&p1, &other).await, CorsDecision::Deny);
}

#[tokio::test]
async fn memory_is_bounded_by_the_origins_cached() {
    let source = FakeSource::new([]);
    let ids: Vec<String> = (0..200).map(|n| format!("p{n}")).collect();
    for id in &ids {
        source.set(id, vec![stored(1, "https://studio.example", true)]);
    }
    let bound = 64;
    let origins = ProjectOrigins::with_bounds(Arc::new(Arc::clone(&source)), bound, REVALIDATE);
    for id in &ids {
        assert_eq!(origins.decide(&project(id), &STUDIO).await, ALLOWED);
    }
    assert!(origins.inner.entries.weight() <= bound);
}

#[tokio::test]
async fn lookups_and_evictions_are_counted_and_sweeps_are_not() {
    let source = FakeSource::new([]);
    let origins = studio_only(&source);
    let p1 = project("p1");
    for _ in 0..3 {
        assert_eq!(origins.decide(&p1, &STUDIO).await, ALLOWED);
    }
    let stats = origins.stats();
    assert_eq!((stats.hits, stats.misses, stats.evictions), (2, 1, 0));
    source.set("p1", Vec::new());
    origins.inner.sweep().await.unwrap();
    assert_eq!(
        origins.stats().evictions,
        0,
        "a sweep's drop is no eviction"
    );

    let ids: Vec<String> = (0..200).map(|n| format!("p{n}")).collect();
    for id in &ids {
        source.set(id, vec![stored(1, "https://studio.example", true)]);
    }
    let bounded = ProjectOrigins::with_bounds(Arc::new(Arc::clone(&source)), 64, REVALIDATE);
    let loads = source.loads.load(Ordering::SeqCst);
    for id in &ids {
        assert_eq!(bounded.decide(&project(id), &STUDIO).await, ALLOWED);
    }
    let stats = bounded.stats();
    let loaded = (source.loads.load(Ordering::SeqCst) - loads) as u64;
    assert_eq!(stats.misses, loaded, "a miss is a load");
    assert_eq!(stats.hits + stats.misses, 200);
    assert!(stats.evictions > 0, "nothing was evicted");
    assert_eq!(stats.evictions, loaded - bounded.inner.entries.len() as u64);
}
