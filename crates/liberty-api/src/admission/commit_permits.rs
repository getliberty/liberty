//! [`CommitPermits`]: how many commits one node runs at once
//! (`WriteLimits::commit_connections`, the size of its commit pool) and
//! one dataset of it (`WriteLimits::max_concurrent_commits_per_dataset`).
//! A request over either limit is shed at once with 429 `TooManyCommits`;
//! nothing queues (the client does not retry a mutate, Studio does), and
//! a commit never waits for a write connection. Human review: admission.
//!
//! One semaphore per dataset with a commit in flight, in a map of `Weak`
//! entries: the last permit of a dataset removes its entry, so the map
//! holds O(commits in flight) entries, however many dataset names (real or
//! not) requests name. The lock is held for O(1) per acquire and release.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use liberty_core::DatasetScope;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

use super::GateKind;
use crate::error::ApiError;

/// The commit limits of one server.
#[derive(Debug, Clone)]
pub(crate) struct CommitPermits(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    node: Arc<Semaphore>,
    per_dataset: usize,
    datasets: Mutex<HashMap<DatasetScope, Weak<Semaphore>>>,
}

/// One commit's place in the node's and its dataset's limits, held until
/// the commit returns (or the request is dropped).
#[derive(Debug)]
pub(crate) struct CommitPermit {
    permits: Arc<Inner>,
    scope: DatasetScope,
    permit: Option<OwnedSemaphorePermit>,
    _node: OwnedSemaphorePermit,
}

impl CommitPermits {
    /// At most `node` commits at once on this server, `per_dataset` of
    /// them in each dataset.
    pub(crate) fn new(node: u32, per_dataset: usize) -> Self {
        let node = (node as usize).min(Semaphore::MAX_PERMITS);
        Self(Arc::new(Inner {
            node: Arc::new(Semaphore::new(node)),
            per_dataset: per_dataset.min(Semaphore::MAX_PERMITS),
            datasets: Mutex::new(HashMap::new()),
        }))
    }

    /// A permit for `scope`, or 429 when the node's or its commits are at
    /// the limit.
    pub(crate) fn try_acquire(&self, scope: &DatasetScope) -> Result<CommitPermit, ApiError> {
        let node = Arc::clone(&self.0.node)
            .try_acquire_owned()
            .map_err(|error| shed(&error, GateKind::CommitNode))?;
        let mut datasets = self
            .0
            .datasets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // A disabled dataset has no permit whose Drop could clean the map.
        // Register a new scope only once its first permit is held.
        let existing = datasets.get(scope).and_then(Weak::upgrade);
        let fresh = existing.is_none();
        let semaphore = existing.unwrap_or_else(|| Arc::new(Semaphore::new(self.0.per_dataset)));
        let permit = semaphore
            .try_acquire_owned()
            .map_err(|error| shed(&error, GateKind::CommitDataset))?;
        if fresh {
            datasets.insert(scope.clone(), Arc::downgrade(permit.semaphore()));
        }
        Ok(CommitPermit {
            permits: Arc::clone(&self.0),
            scope: scope.clone(),
            permit: Some(permit),
            _node: node,
        })
    }

    /// How many datasets have a commit in flight.
    #[cfg(test)]
    fn tracked(&self) -> usize {
        self.0
            .datasets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// A full semaphore sheds the request; the commit semaphores are never
/// closed, so a closed one is a bug.
fn shed(error: &TryAcquireError, gate: GateKind) -> ApiError {
    match error {
        TryAcquireError::NoPermits => ApiError::TooManyCommits(gate),
        TryAcquireError::Closed => ApiError::internal("a commit semaphore was closed"),
    }
}

impl Drop for CommitPermit {
    fn drop(&mut self) {
        let mut datasets = self
            .permits
            .datasets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let last = self
            .permit
            .take()
            .is_some_and(|permit| Arc::strong_count(permit.semaphore()) == 1);
        if last {
            datasets.remove(&self.scope);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(dataset: &str) -> DatasetScope {
        DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: dataset.parse().unwrap(),
        }
    }

    #[test]
    fn concurrent_bursts_report_the_saturated_gate_and_release_all_slots() {
        use crate::telemetry::RefusedBy;
        use axum::response::IntoResponse as _;

        for (node, limit, admitted, gate) in [
            (8, 100, 8, GateKind::CommitNode),
            (16, 4, 4, GateKind::CommitDataset),
        ] {
            let permits = CommitPermits::new(node, limit);
            // Keep every result alive until the whole burst has arrived.
            let results = std::thread::scope(|threads| {
                let attempts: Vec<_> = (0..12)
                    .map(|_| threads.spawn(|| permits.try_acquire(&scope("a"))))
                    .collect();
                attempts
                    .into_iter()
                    .map(|t| t.join().unwrap())
                    .collect::<Vec<_>>()
            });
            assert_eq!(results.iter().filter(|r| r.is_ok()).count(), admitted);
            for error in results.into_iter().filter_map(Result::err) {
                let response = error.into_response();
                assert_eq!(response.status(), http::StatusCode::TOO_MANY_REQUESTS);
                assert_eq!(
                    response.extensions().get::<RefusedBy>(),
                    Some(&RefusedBy(gate))
                );
            }
            assert_eq!(permits.tracked(), 0);
            let held: Vec<_> = (0..node)
                .map(|i| permits.try_acquire(&scope(&format!("ds{i}"))).unwrap())
                .collect();
            drop(held);
        }
    }

    #[test]
    fn disabled_dataset_writes_never_register_rejected_scopes() {
        let permits = CommitPermits::new(8, 0);
        for id in 0..128 {
            assert!(matches!(
                permits.try_acquire(&scope(&format!("ds{id}"))),
                Err(ApiError::TooManyCommits(GateKind::CommitDataset))
            ));
        }
        assert_eq!(permits.tracked(), 0);
    }

    #[test]
    fn beyond_the_limit_a_dataset_sheds_with_429_and_others_do_not() {
        let permits = CommitPermits::new(8, 2);
        let held = [
            permits.try_acquire(&scope("a")).unwrap(),
            permits.try_acquire(&scope("a")).unwrap(),
        ];
        assert!(matches!(
            permits.try_acquire(&scope("a")),
            Err(ApiError::TooManyCommits(GateKind::CommitDataset))
        ));
        let other = permits.try_acquire(&scope("b")).unwrap();
        drop(held);
        permits.try_acquire(&scope("a")).unwrap();
        drop(other);
    }

    #[test]
    fn beyond_the_node_limit_every_dataset_sheds_with_429() {
        let permits = CommitPermits::new(2, 2);
        let held = [
            permits.try_acquire(&scope("a")).unwrap(),
            permits.try_acquire(&scope("b")).unwrap(),
        ];
        assert!(matches!(
            permits.try_acquire(&scope("c")),
            Err(ApiError::TooManyCommits(GateKind::CommitNode))
        ));
        drop(held);
        permits.try_acquire(&scope("c")).unwrap();
    }

    #[test]
    fn the_last_permit_of_a_dataset_forgets_it() {
        let permits = CommitPermits::new(8, 4);
        let first = permits.try_acquire(&scope("a")).unwrap();
        let second = permits.try_acquire(&scope("a")).unwrap();
        assert_eq!(permits.tracked(), 1);
        drop(first);
        assert_eq!(permits.tracked(), 1);
        drop(second);
        assert_eq!(permits.tracked(), 0);
    }
}
