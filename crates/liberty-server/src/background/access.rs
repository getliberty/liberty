//! Periodic background worker that revalidates this node's project access
//! generations and followed sessions ([`AccessGenerations::revalidate`]):
//! one pass (a statement each) every `AuthLimits::access_revalidate`, so a
//! membership change, a rotated robot token, a revoked session or a
//! disabled user committed on any node reaches this node's cached
//! credentials and open listeners within that period plus one pass
//! (decisions 2026-12-17-membership-revocation,
//! 2026-12-17-session-revocation, 2026-12-18-revocation-gaps). While a pass
//! fails, outlives `AuthLimits::access_pass_budget` or panics, cached
//! credentials are not served (fail closed), every listener checks its
//! access again, and the runner backs off and runs the next pass: a
//! panicked pass runs on its own task, so it never takes the worker down.
//! Human review: auth (revocation).

use std::time::Duration;

use liberty_auth::{AccessGenerations, RevalidationError};
use tokio::task::JoinError;

use super::{PeriodicTask, TickOutcome, WorkerKind};

/// Supervised periodic worker revalidating access generations.
pub(super) struct AccessRevalidationWorker {
    generations: AccessGenerations,
}

/// Why one pass failed.
#[derive(Debug, thiserror::Error)]
pub(super) enum PassFailed {
    /// The pass failed or outlived its budget.
    #[error(transparent)]
    Revalidation(#[from] RevalidationError),
    /// The pass panicked (or was cancelled): its task's answer.
    #[error("the access revalidation pass did not finish")]
    Unfinished(#[source] JoinError),
}

impl AccessRevalidationWorker {
    pub(super) fn new(generations: AccessGenerations) -> Self {
        Self { generations }
    }
}

impl PeriodicTask for AccessRevalidationWorker {
    type Error = PassFailed;

    fn kind(&self) -> WorkerKind {
        WorkerKind::ACCESS_REVALIDATION
    }

    fn period(&self) -> Duration {
        self.generations.period()
    }

    async fn tick(&mut self) -> Result<TickOutcome, Self::Error> {
        let generations = self.generations.clone();
        let pass = match tokio::spawn(async move { generations.revalidate().await }).await {
            Ok(pass) => pass?,
            Err(unfinished) => {
                self.generations.lapse();
                return Err(PassFailed::Unfinished(unfinished));
            }
        };
        if pass.moved > 0 || pass.dropped > 0 || pass.ended > 0 {
            tracing::info!(
                liberty.worker = %WorkerKind::ACCESS_REVALIDATION,
                followed = pass.followed,
                moved = pass.moved,
                dropped = pass.dropped,
                ended = pass.ended,
                "access changed: cached credentials and listeners re-checked"
            );
        }
        Ok(TickOutcome::Idle)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use liberty_auth::{
        AccessChange, GenerationSource, GenerationsFuture, Identity, LiveSessionsFuture,
    };
    use liberty_core::{AuthLimits, ProjectId};
    use liberty_store::AccessGeneration;
    use uuid::Uuid;

    use super::*;

    /// One project `p1` at generation 0; every read panics once `broken`.
    #[derive(Clone, Default)]
    struct Breaks {
        broken: Arc<AtomicBool>,
    }

    impl GenerationSource for Breaks {
        fn generations<'a>(&'a self, projects: &'a [ProjectId]) -> GenerationsFuture<'a> {
            let broken = self.broken.load(Ordering::SeqCst);
            let rows = projects
                .iter()
                .map(|project| (project.clone(), AccessGeneration::new(0)))
                .collect();
            Box::pin(async move {
                assert!(!broken, "a pass that panics");
                Ok(rows)
            })
        }

        fn live_sessions<'a>(&'a self, sessions: &'a [Uuid]) -> LiveSessionsFuture<'a> {
            Box::pin(std::future::ready(Ok(sessions.to_vec())))
        }
    }

    #[tokio::test]
    async fn a_pass_that_panics_fails_closed_and_the_worker_lives_on() {
        let source = Breaks::default();
        let generations = AccessGenerations::new(source.clone(), &AuthLimits::DEFAULT);
        let p1: ProjectId = "p1".parse().unwrap();
        let mut changes = generations
            .follow(&p1, &Identity::anonymous())
            .await
            .unwrap();
        let mut worker = AccessRevalidationWorker::new(generations);
        assert_eq!(worker.tick().await.unwrap(), TickOutcome::Idle);

        source.broken.store(true, Ordering::SeqCst);
        let failed = worker.tick().await.unwrap_err();
        assert!(matches!(failed, PassFailed::Unfinished(_)), "{failed}");
        let told = tokio::time::timeout(Duration::from_secs(1), changes.changed()).await;
        assert_eq!(told.ok(), Some(AccessChange::Moved), "listeners re-check");

        source.broken.store(false, Ordering::SeqCst);
        assert_eq!(worker.tick().await.unwrap(), TickOutcome::Idle, "next pass");
    }
}
