//! The tracker behind [`AccessGenerations`]: followed projects and
//! sessions, their stamps, revalidation, pruning and listener
//! subscriptions (the module header of `generations` states the rules).
//! Human review: auth (revocation latency), concurrency.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use liberty_core::{AuthLimits, ProjectId};
use liberty_store::{AccessGeneration, StoreError};
use tokio::sync::watch;

use super::changes::AccessChanges;
use super::projects::{Known, Projects};
use super::sessions::{Liveness, SessionOf, Sessions};
use super::source::GenerationSource;
use super::trust::{RevalidationError, Trust};
use crate::identity::Identity;

/// This node's followed project access generations and sessions. Cheap to
/// clone; every clone is the same view.
#[derive(Clone)]
pub struct AccessGenerations {
    inner: Arc<Inner>,
}

struct Inner {
    source: Box<dyn GenerationSource>,
    projects: Projects,
    sessions: Sessions,
    /// Whether the followed values may be served: a pass succeeded lately
    /// and none failed since.
    trust: Trust,
    /// How long one pass may take.
    budget: Duration,
    /// Revalidations started, the clock of a followed project's or
    /// session's last use.
    sweeps: AtomicU64,
    /// Revalidations a project or session may go unused before it is
    /// dropped.
    idle_sweeps: u128,
    period: Duration,
}

/// What one [`AccessGenerations::revalidate`] found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Revalidation {
    /// Projects read.
    pub followed: usize,
    /// Projects whose generation moved: their cached credentials are read
    /// again and their listeners re-authorized.
    pub moved: usize,
    /// Projects no longer followed: unused, or deleted.
    pub dropped: usize,
    /// Followed sessions that stopped authenticating (revoked, deleted, or
    /// their user disabled or deleted): their cached credentials are never
    /// served again and their users' listeners re-authorized.
    pub ended: usize,
}

impl AccessGenerations {
    /// A view over `source`, revalidated every `limits.access_revalidate`
    /// (by the caller), following at most `limits.access_projects` projects
    /// and `limits.token_cache_entries` sessions for cached credentials. Its
    /// values are served only while a pass of at most
    /// `limits.access_pass_budget` succeeded within two periods plus that
    /// budget.
    pub fn new(source: impl GenerationSource, limits: &AuthLimits) -> Self {
        let period = limits.access_revalidate.max(Duration::from_millis(1));
        let budget = limits.access_pass_budget.max(Duration::from_millis(1));
        let idle = limits.token_cache_ttl.as_nanos() / period.as_nanos() + 1;
        Self {
            inner: Arc::new(Inner {
                source: Box::new(source),
                projects: Projects::new(limits.access_projects),
                sessions: Sessions::new(limits.token_cache_entries),
                trust: Trust::new(period.saturating_mul(2).saturating_add(budget)),
                budget,
                sweeps: AtomicU64::new(0),
                idle_sweeps: idle,
                period,
            }),
        }
    }

    /// How often [`Self::revalidate`] should run.
    pub fn period(&self) -> Duration {
        self.inner.period
    }

    /// Reads the generation of every followed project and which followed
    /// sessions still authenticate (one statement each, within
    /// `AuthLimits::access_pass_budget`) and records the changes, telling
    /// their listeners. On failure no cached credential is current until a
    /// revalidation succeeds, and every listener is told
    /// ([`Self::lapse`]).
    pub async fn revalidate(&self) -> Result<Revalidation, RevalidationError> {
        let started = self.inner.trust.now();
        let sweep = self.inner.sweeps.fetch_add(1, Ordering::AcqRel) + 1;
        let (projects, idle) = self.inner.projects.prune(sweep, self.inner.idle_sweeps);
        let sessions = self.inner.sessions.prune(sweep, self.inner.idle_sweeps);
        let ids: Vec<_> = sessions.iter().map(|(id, _, _)| *id).collect();
        let read = async {
            let stored = self.inner.source.generations(&projects).await?;
            let live = if ids.is_empty() {
                Vec::new()
            } else {
                self.inner.source.live_sessions(&ids).await?
            };
            Ok::<_, StoreError>((stored, live))
        };
        let budget = self.inner.budget;
        let failed = match tokio::time::timeout(budget, read).await {
            Ok(Ok((stored, live))) => {
                let stored = stored.into_iter().collect::<HashMap<_, _>>();
                let live = live.into_iter().collect::<HashSet<_>>();
                let followed = projects.len();
                let (moved, gone) = self.inner.projects.apply(projects, &stored, sweep);
                let ended = self.inner.sessions.apply(sessions, &live, sweep);
                self.inner.trust.renew(started);
                return Ok(Revalidation {
                    followed,
                    moved,
                    dropped: idle + gone,
                    ended,
                });
            }
            Ok(Err(error)) => RevalidationError::Store(error),
            Err(source) => RevalidationError::TimedOut { budget, source },
        };
        self.lapse();
        Err(failed)
    }

    /// Stops serving cached credentials until a revalidation succeeds, and
    /// tells every listener to check its access again (with the store,
    /// since nothing cached is current): what a failed pass does, and what
    /// a supervisor does when a pass could not finish (it panicked).
    pub fn lapse(&self) {
        self.inner.trust.lapse();
        self.inner.projects.tell_all();
    }

    /// Follows `project` for a listener that `identity` opened, whatever
    /// the bound on followed projects (listeners have their own), and, for
    /// a session's listener, its user's sessions: they stay followed while
    /// it listens, and it is told when one ends. A project that does not
    /// exist answers a subscription that is already
    /// [`AccessChange::Unfollowed`].
    ///
    /// [`AccessChange::Unfollowed`]: super::AccessChange::Unfollowed
    pub async fn follow(
        &self,
        project: &ProjectId,
        identity: &Identity,
    ) -> Result<AccessChanges, StoreError> {
        let sessions = identity
            .session_user_id()
            .map(|user| self.inner.sessions.listen(user));
        if let Some(changes) = self.inner.projects.subscribe(project) {
            return Ok(AccessChanges::new(changes, sessions));
        }
        let read_sweep = self.inner.sweeps.load(Ordering::Acquire);
        let changes = match self.inner.read_one(project).await? {
            Some(generation) => self.inner.insert(project, generation, read_sweep).1,
            None => watch::channel(AccessGeneration::new(0)).1,
        };
        Ok(AccessChanges::new(changes, sessions))
    }

    /// The generation to stamp a credential of `project` with, read before
    /// the credential is: `None` when the node cannot follow the project
    /// (no such project, or the bound is reached), and the credential is
    /// then never current.
    pub(crate) async fn stamp(
        &self,
        project: &ProjectId,
    ) -> Result<Option<AccessGeneration>, StoreError> {
        let sweep = self.inner.sweeps.load(Ordering::Acquire);
        match self.inner.projects.stamp(project, sweep) {
            Known::At(generation) => return Ok(Some(generation)),
            Known::Full => return Ok(None),
            Known::Unknown => {}
        }
        let Some(generation) = self.inner.read_one(project).await? else {
            return Ok(None);
        };
        Ok(Some(self.inner.insert(project, generation, sweep).0))
    }

    /// The revalidation under way when a credential read begins: taken
    /// before the read, and given to [`Self::follow_session`] after it.
    pub(crate) fn sweep(&self) -> u64 {
        self.inner.sweeps.load(Ordering::Acquire)
    }

    /// Follows the session a credential was read for by a lookup that
    /// began during `read_sweep` ([`Self::sweep`]): the standing every
    /// entry read for it shares.
    pub(crate) fn follow_session(&self, session: &SessionOf, read_sweep: u64) -> Arc<Liveness> {
        self.inner
            .sessions
            .follow(session, read_sweep, &self.inner.sweeps)
    }

    /// Whether a credential of a session with standing `live` may still be
    /// served: a revalidation succeeded lately, none failed since, and the
    /// session was not found ended. O(1): a clock read and atomic loads,
    /// no lock.
    pub(crate) fn is_live(&self, live: &Liveness) -> bool {
        self.inner.trust.holds() && live.is_live(self.inner.sweeps.load(Ordering::Acquire))
    }

    /// Whether a credential of `project` stamped `stamp` may still be
    /// served: a revalidation succeeded lately, none failed since, and the
    /// project's generation has not moved past the stamp. O(1): a clock
    /// read, a read lock and one hash lookup.
    pub(crate) fn is_current(&self, project: &ProjectId, stamp: Option<AccessGeneration>) -> bool {
        let Some(stamp) = stamp else {
            return false;
        };
        if !self.inner.trust.holds() {
            return false;
        }
        let sweep = self.inner.sweeps.load(Ordering::Acquire);
        self.inner.projects.is_current(project, stamp, sweep)
    }
}

impl Inner {
    /// Follows `project` at `generation`, read by a lookup that began
    /// during `read_sweep`, used now.
    fn insert(
        &self,
        project: &ProjectId,
        generation: AccessGeneration,
        read_sweep: u64,
    ) -> (AccessGeneration, watch::Receiver<AccessGeneration>) {
        self.projects
            .insert(project, generation, read_sweep, &self.sweeps)
    }

    /// `project`'s stored generation; `None` when it does not exist.
    async fn read_one(&self, project: &ProjectId) -> Result<Option<AccessGeneration>, StoreError> {
        let stored = self
            .source
            .generations(std::slice::from_ref(project))
            .await?;
        Ok(stored
            .into_iter()
            .find_map(|(id, generation)| (&id == project).then_some(generation)))
    }
}

impl std::fmt::Debug for AccessGenerations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessGenerations")
            .field("projects", &self.inner.projects.len())
            .field("sessions", &self.inner.sessions.len())
            .field("period", &self.inner.period)
            .finish_non_exhaustive()
    }
}
